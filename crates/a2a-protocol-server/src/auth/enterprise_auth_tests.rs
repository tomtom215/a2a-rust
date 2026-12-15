// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Enterprise authentication, AuthN-before-TenantResolver, `DPoP`, mTLS-bound JWT,
//! SPIFFE X.509/JWT-SVID, and extended JWS algorithm (`ES384`/`ES512`/`EdDSA`/`PS256`) tests.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use a2a_protocol_types::SignaturePolicy;
use a2a_protocol_types::agent_card::{AgentCard, AgentInterface, AgentSkill};
use a2a_protocol_types::message::{Message, MessageId, MessageRole, Part};
use a2a_protocol_types::params::{MessageSendParams, TaskQueryParams};
use a2a_protocol_types::security::{HttpAuthSecurityScheme, SecurityScheme};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};

use crate::agent_executor;
use crate::auth::dpop::{DpopVerifier, access_token_hash, jwk_thumbprint_sha256};
use crate::auth::jwt::{Jwks, JwtAuthInterceptor, JwtValidator};
use crate::auth::spiffe::{SpiffeId, extract_spiffe_id_from_x509_der};
use crate::builder::RequestHandlerBuilder;
use crate::call_context::{CallContext, PEER_CERTIFICATE_KEY};
use crate::crypto::digest::{SHA256, digest};
use crate::crypto::rand::SystemRandom;
use crate::crypto::signature::{self, KeyPair};
use crate::error::ServerError;
use crate::interceptor::ServerInterceptor;
use crate::store::TenantAwareInMemoryTaskStore;
use crate::tenant_resolver::{BearerTokenTenantResolver, ClaimsTenantResolver, TenantResolver};

struct EchoExecutor;
agent_executor!(EchoExecutor, |ctx, queue| async {
    let emitter = crate::EventEmitter::new(ctx, queue);
    emitter.complete_with_text("ok").await?;
    Ok(())
});

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn make_jwt_from_sig(header: &serde_json::Value, claims: &serde_json::Value, sig: &[u8]) -> String {
    let h = URL_SAFE_NO_PAD.encode(serde_json::to_vec(header).unwrap());
    let c = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).unwrap());
    format!("{h}.{c}.{}", URL_SAFE_NO_PAD.encode(sig))
}

fn signing_input(header: &serde_json::Value, claims: &serde_json::Value) -> String {
    let h = URL_SAFE_NO_PAD.encode(serde_json::to_vec(header).unwrap());
    let c = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).unwrap());
    format!("{h}.{c}")
}

fn gen_ec_key(
    alg: &'static signature::EcdsaSigningAlgorithm,
    coord_len: usize,
    crv: &str,
    kid: &str,
) -> (signature::EcdsaKeyPair, serde_json::Value) {
    let rng = SystemRandom::new();
    let pkcs8 = signature::EcdsaKeyPair::generate_pkcs8(alg, &rng).unwrap();
    let kp = crate::crypto::ecdsa_key_pair_from_pkcs8(alg, pkcs8.as_ref(), &rng).unwrap();
    let pub_bytes = kp.public_key().as_ref();
    assert_eq!(pub_bytes[0], 0x04);
    assert_eq!(pub_bytes.len(), 1 + coord_len * 2);
    let x = URL_SAFE_NO_PAD.encode(&pub_bytes[1..=coord_len]);
    let y = URL_SAFE_NO_PAD.encode(&pub_bytes[1 + coord_len..]);
    let jwk = serde_json::json!({
        "kty": "EC",
        "crv": crv,
        "kid": kid,
        "x": x,
        "y": y,
    });
    (kp, jwk)
}

fn gen_ed25519_key(kid: &str) -> (signature::Ed25519KeyPair, serde_json::Value) {
    let rng = SystemRandom::new();
    let pkcs8 = signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let kp = signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    let x = URL_SAFE_NO_PAD.encode(kp.public_key().as_ref());
    let jwk = serde_json::json!({
        "kty": "OKP",
        "crv": "Ed25519",
        "kid": kid,
        "x": x,
    });
    (kp, jwk)
}

fn sign_ec(
    kp: &signature::EcdsaKeyPair,
    header: &serde_json::Value,
    claims: &serde_json::Value,
) -> String {
    let rng = SystemRandom::new();
    let input = signing_input(header, claims);
    let sig = kp.sign(&rng, input.as_bytes()).unwrap();
    make_jwt_from_sig(header, claims, sig.as_ref())
}

fn sign_ed25519(
    kp: &signature::Ed25519KeyPair,
    header: &serde_json::Value,
    claims: &serde_json::Value,
) -> String {
    let input = signing_input(header, claims);
    let sig = kp.sign(input.as_bytes());
    make_jwt_from_sig(header, claims, sig.as_ref())
}

#[test]
fn jwt_es384_and_eddsa_verify_via_jwks_json_and_reject_tampering() {
    let (p384_kp, p384_jwk) = gen_ec_key(
        &signature::ECDSA_P384_SHA384_FIXED_SIGNING,
        48,
        "P-384",
        "k-p384",
    );
    let (ed_kp, ed_jwk) = gen_ed25519_key("k-ed");
    let jwks_json = serde_json::json!({ "keys": [p384_jwk, ed_jwk] });
    let jwks = Jwks::from_json(&serde_json::to_vec(&jwks_json).unwrap()).unwrap();

    let validator = JwtValidator::new()
        .with_issuer("https://idp.example")
        .with_audience("a2a-api");
    let exp = now_secs() + 300;
    let claims = serde_json::json!({
        "iss": "https://idp.example",
        "aud": "a2a-api",
        "sub": "alice",
        "org_id": "acme",
        "scp": ["tasks:read", "tasks:write"],
        "roles": ["admin", "operator"],
        "department": "research",
        "exp": exp,
    });

    // ES384
    let h384 = serde_json::json!({ "alg": "ES384", "kid": "k-p384", "typ": "JWT" });
    let tok384 = sign_ec(&p384_kp, &h384, &claims);
    let principal = validator.validate(&tok384, &jwks).expect("valid ES384 JWT");
    assert_eq!(principal.subject.as_deref(), Some("alice"));
    assert_eq!(principal.claims.org_id.as_deref(), Some("acme"));
    assert_eq!(principal.claims.roles, vec!["admin", "operator"]);
    assert!(principal.claims.has_scope("tasks:read"));
    assert!(principal.claims.has_scope("tasks:write"));
    assert_eq!(principal.claims.claim_str("department"), Some("research"));

    // Tampered ES384 signature must fail.
    let mut bad_tok = tok384.clone();
    bad_tok.pop();
    bad_tok.push(if tok384.ends_with('A') { 'B' } else { 'A' });
    assert!(validator.validate(&bad_tok, &jwks).is_err());

    // EdDSA
    let hed = serde_json::json!({ "alg": "EdDSA", "kid": "k-ed", "typ": "JWT" });
    let tok_ed = sign_ed25519(&ed_kp, &hed, &claims);
    let ed_principal = validator.validate(&tok_ed, &jwks).expect("valid EdDSA JWT");
    assert_eq!(ed_principal.subject.as_deref(), Some("alice"));

    // CNSA 2.0 policy rejects classical EdDSA.
    let cnsa_validator = validator.with_signature_policy(SignaturePolicy::Cnsa20);
    assert!(cnsa_validator.validate(&tok_ed, &jwks).is_err());
}

#[cfg(feature = "crypto-aws-lc-rs")]
#[test]
fn jwt_es512_and_ps256_verify_via_jwks_json_and_respect_signature_policy() {
    let (p521_kp, p521_jwk) = gen_ec_key(
        &signature::ECDSA_P521_SHA512_FIXED_SIGNING,
        66,
        "P-521",
        "k-p521",
    );

    // Generate a 2048-bit RSA key via aws-lc-rs for PS256 and parse (n, e) from
    // its PKCS#1 RSAPublicKey DER (`SEQUENCE { INTEGER n, INTEGER e }`).
    let rsa_kp = signature::RsaKeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048).unwrap();
    let (n_bytes, e_bytes) = parse_pkcs1_rsa_pub_der(rsa_kp.public_key().as_ref());
    let n = URL_SAFE_NO_PAD.encode(n_bytes);
    let e = URL_SAFE_NO_PAD.encode(e_bytes);
    let rsa_jwk = serde_json::json!({
        "kty": "RSA",
        "kid": "k-ps256",
        "n": n,
        "e": e,
    });

    let jwks_json = serde_json::json!({ "keys": [p521_jwk, rsa_jwk] });
    let jwks = Jwks::from_json(&serde_json::to_vec(&jwks_json).unwrap()).unwrap();

    let validator = JwtValidator::new()
        .with_issuer("https://idp.example")
        .with_audience("a2a-api");
    let claims = serde_json::json!({
        "iss": "https://idp.example",
        "aud": "a2a-api",
        "sub": "bob",
        "exp": now_secs() + 300,
    });

    // ES512
    let h512 = serde_json::json!({ "alg": "ES512", "kid": "k-p521", "typ": "JWT" });
    let tok512 = sign_ec(&p521_kp, &h512, &claims);
    let p512 = validator.validate(&tok512, &jwks).expect("valid ES512 JWT");
    assert_eq!(p512.subject.as_deref(), Some("bob"));

    // PostQuantumOnly must reject ES512.
    let pq_validator = validator
        .clone()
        .with_signature_policy(SignaturePolicy::PostQuantumOnly);
    assert!(pq_validator.validate(&tok512, &jwks).is_err());

    // PS256
    let hps = serde_json::json!({ "alg": "PS256", "kid": "k-ps256", "typ": "JWT" });
    let input = signing_input(&hps, &claims);
    let rng = SystemRandom::new();
    let mut sig = vec![0u8; rsa_kp.public_modulus_len()];
    rsa_kp
        .sign(&signature::RSA_PSS_SHA256, &rng, input.as_bytes(), &mut sig)
        .unwrap();
    let tok_ps = make_jwt_from_sig(&hps, &claims, &sig);
    let p_ps = validator.validate(&tok_ps, &jwks).expect("valid PS256 JWT");
    assert_eq!(p_ps.subject.as_deref(), Some("bob"));

    // Tampered PS256 fails.
    sig[0] ^= 0xff;
    let bad_ps = make_jwt_from_sig(&hps, &claims, &sig);
    assert!(validator.validate(&bad_ps, &jwks).is_err());
}

#[tokio::test]
async fn authn_runs_before_tenant_resolver_and_claims_resolver_survives_token_rotation() {
    struct CountingClaimsResolver {
        calls: Arc<AtomicUsize>,
        inner: ClaimsTenantResolver,
    }

    impl TenantResolver for CountingClaimsResolver {
        fn resolve<'a>(
            &'a self,
            ctx: &'a CallContext,
        ) -> Pin<Box<dyn Future<Output = Option<String>> + Send + 'a>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.inner.resolve(ctx)
        }
    }

    let (ed_kp, ed_jwk) = gen_ed25519_key("k-ed");
    let jwks =
        Jwks::from_json(&serde_json::to_vec(&serde_json::json!({"keys": [ed_jwk]})).unwrap())
            .unwrap();
    let validator = JwtValidator::new()
        .with_issuer("https://idp.example")
        .with_audience("a2a-api");
    let auth = JwtAuthInterceptor::new(validator, jwks);

    let resolver_calls = Arc::new(AtomicUsize::new(0));
    let resolver = CountingClaimsResolver {
        calls: Arc::clone(&resolver_calls),
        inner: ClaimsTenantResolver::with_async_mapper(|claims| async move { claims.org_id }),
    };

    let mut card = AgentCard::new(
        "AuthN Test Agent",
        "1.0.0",
        AgentInterface::new("https://agent.example", "JSONRPC"),
    )
    .with_description("Enterprise AuthN test agent")
    .with_skill(
        AgentSkill::new("echo", "Echo", "Echoes requests").with_tags(vec!["test".to_owned()]),
    );
    card.security_schemes = Some(HashMap::from([(
        "bearer".to_owned(),
        SecurityScheme::Http(HttpAuthSecurityScheme::new("bearer")),
    )]));

    let handler = RequestHandlerBuilder::new(EchoExecutor)
        .with_agent_card(card)
        .with_task_store(TenantAwareInMemoryTaskStore::new())
        .with_push_config_store(crate::TenantAwareInMemoryPushConfigStore::new())
        .with_interceptor(auth)
        .with_tenant_resolver(resolver)
        .require_resolved_tenant()
        .share_tasks_across_callers()
        .build()
        .unwrap();

    // 1. Unauthenticated request MUST be rejected BEFORE TenantResolver runs!
    let msg = MessageSendParams::new(Message::new(
        MessageId::new("m-unauth"),
        MessageRole::User,
        vec![Part::text("hello")],
    ));
    let unauth_err = handler
        .on_send_message(msg.clone(), false, None)
        .await
        .expect_err("unauthenticated call must fail");
    assert!(matches!(unauth_err, ServerError::Protocol(_)));
    assert_eq!(
        resolver_calls.load(Ordering::SeqCst),
        0,
        "TenantResolver MUST NOT execute on unauthenticated calls"
    );

    // 2. Authenticated JWT #1 creates a task under verified `org_id = "acme"`.
    let hdr = serde_json::json!({ "alg": "EdDSA", "kid": "k-ed", "typ": "JWT" });
    let jwt1 = sign_ed25519(
        &ed_kp,
        &hdr,
        &serde_json::json!({
            "iss": "https://idp.example",
            "aud": "a2a-api",
            "sub": "alice",
            "org_id": "acme",
            "jti": "tok-1",
            "exp": now_secs() + 300,
        }),
    );
    let h1 = HashMap::from([("authorization".to_owned(), format!("Bearer {jwt1}"))]);
    let sent = handler
        .on_send_message(msg, false, Some(&h1))
        .await
        .expect("authenticated send succeeds");
    assert_eq!(resolver_calls.load(Ordering::SeqCst), 1);
    let task_id = match sent {
        crate::SendMessageResult::Response(a2a_protocol_types::SendMessageResponse::Task(t)) => {
            t.id.0
        }
        other => panic!("expected task response, got {other:?}"),
    };

    // 3. Rotated JWT #2 (different token string & jti, same verified `org_id = "acme"`)
    //    MUST find the exact same task — no task stranding across OAuth2 rotation!
    let jwt2 = sign_ed25519(
        &ed_kp,
        &hdr,
        &serde_json::json!({
            "iss": "https://idp.example",
            "aud": "a2a-api",
            "sub": "alice",
            "org_id": "acme",
            "jti": "tok-2-rotated",
            "exp": now_secs() + 600,
        }),
    );
    assert_ne!(jwt1, jwt2);
    let h2 = HashMap::from([("authorization".to_owned(), format!("Bearer {jwt2}"))]);
    let fetched = handler
        .on_get_task(TaskQueryParams::new(task_id.clone()), Some(&h2))
        .await
        .expect("rotated token must reach the same tenant's task");
    assert_eq!(fetched.id.0, task_id);

    // 4. Cross-tenant mismatch (`params.tenant = Some("other")`) MUST be rejected!
    let mut mismatch = TaskQueryParams::new(task_id);
    mismatch.tenant = Some("other".to_owned());
    let mismatch_err = handler
        .on_get_task(mismatch, Some(&h2))
        .await
        .expect_err("cross-tenant parameter must fail");
    assert!(matches!(mismatch_err, ServerError::InvalidParams(_)));

    // 5. Async BearerTokenTenantResolver resolves asynchronously.
    let async_bearer = BearerTokenTenantResolver::with_async_mapper(|tok| async move {
        if tok == "tok-async" {
            Some("async-tenant".to_owned())
        } else {
            None
        }
    });
    let ctx = CallContext::new("GetTask").with_http_header("authorization", "Bearer tok-async");
    assert_eq!(
        async_bearer.resolve(&ctx).await.as_deref(),
        Some("async-tenant")
    );
}

#[test]
fn dpop_verifier_enforces_jkt_ath_replay_alg_and_private_jwk_rejection() {
    let (kp, pub_jwk) = gen_ed25519_key("dpop-k1");
    let (other_kp, other_jwk) = gen_ed25519_key("dpop-k2");
    let jkt = jwk_thumbprint_sha256(&pub_jwk).expect("thumbprint");
    let access_tok = "eyJhbGciOiJFZERTQSJ9.payload.sig";
    let verifier = DpopVerifier::new().with_expected_htu_prefix("https://agent.example/");

    let make_proof = |key: &signature::Ed25519KeyPair,
                      jwk: &serde_json::Value,
                      jti: &str,
                      htm: &str,
                      htu: &str,
                      iat: u64,
                      ath: Option<String>| {
        let hdr = serde_json::json!({
            "typ": "dpop+jwt",
            "alg": "EdDSA",
            "jwk": jwk,
        });
        let mut claims = serde_json::json!({
            "jti": jti,
            "htm": htm,
            "htu": htu,
            "iat": iat,
        });
        if let Some(a) = ath {
            claims["ath"] = serde_json::Value::String(a);
        }
        sign_ed25519(key, &hdr, &claims)
    };

    let ath = access_token_hash(access_tok);
    let now = now_secs();
    let proof = make_proof(
        &kp,
        &pub_jwk,
        "jti-unique-1",
        "POST",
        "https://agent.example/rpc",
        now,
        Some(ath.clone()),
    );

    // Valid proof passes.
    let verified_jkt = verifier
        .verify_proof(
            &proof,
            access_tok,
            Some(&jkt),
            Some("POST"),
            SignaturePolicy::HybridOrClassical,
        )
        .expect("valid DPoP proof must pass");
    assert_eq!(verified_jkt, jkt);

    // Exact replay of same jti MUST fail.
    assert!(
        verifier
            .verify_proof(
                &proof,
                access_tok,
                Some(&jkt),
                Some("POST"),
                SignaturePolicy::HybridOrClassical,
            )
            .is_err(),
        "DPoP jti replay must be rejected"
    );

    // Wrong key thumbprint (cnf.jkt mismatch) MUST fail.
    let wrong_key_proof = make_proof(
        &other_kp,
        &other_jwk,
        "jti-unique-2",
        "POST",
        "https://agent.example/rpc",
        now,
        Some(ath.clone()),
    );
    assert!(
        verifier
            .verify_proof(
                &wrong_key_proof,
                access_tok,
                Some(&jkt),
                Some("POST"),
                SignaturePolicy::HybridOrClassical,
            )
            .is_err(),
        "DPoP wrong jkt must be rejected"
    );

    // Wrong ath MUST fail.
    let wrong_ath = make_proof(
        &kp,
        &pub_jwk,
        "jti-unique-3",
        "POST",
        "https://agent.example/rpc",
        now,
        Some(access_token_hash("different-token")),
    );
    assert!(
        verifier
            .verify_proof(
                &wrong_ath,
                access_tok,
                Some(&jkt),
                Some("POST"),
                SignaturePolicy::HybridOrClassical,
            )
            .is_err(),
        "DPoP wrong ath must be rejected"
    );

    // Query string in htu MUST fail (RFC 9449 §4.2).
    let query_htu = make_proof(
        &kp,
        &pub_jwk,
        "jti-unique-4",
        "POST",
        "https://agent.example/rpc?foo=bar",
        now,
        Some(ath.clone()),
    );
    assert!(
        verifier
            .verify_proof(
                &query_htu,
                access_tok,
                Some(&jkt),
                Some("POST"),
                SignaturePolicy::HybridOrClassical,
            )
            .is_err(),
        "DPoP htu with query must be rejected"
    );

    // Embedded private JWK field `d` MUST fail.
    let mut leaky_jwk = pub_jwk.clone();
    leaky_jwk["d"] = serde_json::json!("secret-private-key");
    let private_jwk_proof = make_proof(
        &kp,
        &leaky_jwk,
        "jti-unique-5",
        "POST",
        "https://agent.example/rpc",
        now,
        Some(ath),
    );
    assert!(
        verifier
            .verify_proof(
                &private_jwk_proof,
                access_tok,
                Some(&jkt),
                Some("POST"),
                SignaturePolicy::HybridOrClassical,
            )
            .is_err(),
        "DPoP header with private JWK key parameter must be rejected"
    );

    // Symmetric alg HS256 MUST fail.
    let hs_hdr = serde_json::json!({ "typ": "dpop+jwt", "alg": "HS256", "jwk": pub_jwk });
    let hs_claims = serde_json::json!({
        "jti": "jti-hs",
        "htm": "POST",
        "htu": "https://agent.example/rpc",
        "iat": now,
    });
    let hs_proof = make_jwt_from_sig(&hs_hdr, &hs_claims, b"fake");
    assert!(
        verifier
            .verify_proof(
                &hs_proof,
                access_tok,
                Some(&jkt),
                Some("POST"),
                SignaturePolicy::HybridOrClassical,
            )
            .is_err(),
        "DPoP HS256 must be rejected"
    );
}

#[tokio::test]
async fn mtls_bound_jwt_and_spiffe_x509_and_jwt_svid_enforced() {
    let (ed_kp, ed_jwk) = gen_ed25519_key("k-mtls");
    let jwks =
        Jwks::from_json(&serde_json::to_vec(&serde_json::json!({"keys": [ed_jwk]})).unwrap())
            .unwrap();

    // Generate two distinct X.509 certs via rcgen.
    let mut p1 =
        rcgen::CertificateParams::new(vec!["spiffe://prod.example/ns/a/sa/planner".to_owned()])
            .unwrap();
    p1.subject_alt_names = vec![rcgen::SanType::URI(
        rcgen::string::Ia5String::try_from("spiffe://prod.example/ns/a/sa/planner").unwrap(),
    )];
    let k1 = rcgen::KeyPair::generate().unwrap();
    let cert1_der = p1.self_signed(&k1).unwrap().der().to_vec();

    let mut p2 =
        rcgen::CertificateParams::new(vec!["spiffe://evil.example/ns/a/sa/x".to_owned()]).unwrap();
    p2.subject_alt_names = vec![rcgen::SanType::URI(
        rcgen::string::Ia5String::try_from("spiffe://evil.example/ns/a/sa/x").unwrap(),
    )];
    let k2 = rcgen::KeyPair::generate().unwrap();
    let cert2_der = p2.self_signed(&k2).unwrap().der().to_vec();

    // Cert with TWO URI SANs violates SPIFFE X.509-SVID spec (MUST have exactly 1 URI SAN).
    let mut p_two = rcgen::CertificateParams::new(vec![]).unwrap();
    p_two.subject_alt_names = vec![
        rcgen::SanType::URI(rcgen::string::Ia5String::try_from("spiffe://prod.example/a").unwrap()),
        rcgen::SanType::URI(rcgen::string::Ia5String::try_from("spiffe://prod.example/b").unwrap()),
    ];
    let k_two = rcgen::KeyPair::generate().unwrap();
    let cert_two_der = p_two.self_signed(&k_two).unwrap().der().to_vec();

    // 1. SPIFFE X.509-SVID parsing & MutualTlsAuthInterceptor::spiffe.
    let parsed = extract_spiffe_id_from_x509_der(&cert1_der).expect("extract SPIFFE ID");
    assert_eq!(parsed.trust_domain(), "prod.example");
    assert_eq!(parsed.workload_path(), "/ns/a/sa/planner");
    assert_eq!(parsed.as_str(), "spiffe://prod.example/ns/a/sa/planner");
    assert!(
        extract_spiffe_id_from_x509_der(&cert_two_der).is_none(),
        "X.509 cert with 2 URI SANs must be rejected"
    );

    let cert1_b64 = STANDARD.encode(&cert1_der);
    let cert2_b64 = STANDARD.encode(&cert2_der);

    #[cfg(any(feature = "tls-rustls", feature = "grpc-tls"))]
    {
        let spiffe_auth = crate::auth::MutualTlsAuthInterceptor::spiffe(["prod.example"]);
        let ctx_ok = CallContext::new("SendMessage")
            .with_http_header(PEER_CERTIFICATE_KEY, cert1_b64.clone());
        spiffe_auth
            .before(&ctx_ok)
            .await
            .expect("matching SPIFFE trust domain passes");
        assert_eq!(
            ctx_ok.caller_identity(),
            Some("spiffe://prod.example/ns/a/sa/planner")
        );
        assert_eq!(ctx_ok.auth_scheme(), Some("spiffe-x509"));
        let claims = ctx_ok
            .principal_claims()
            .expect("PrincipalClaims populated");
        assert_eq!(claims.org_id.as_deref(), Some("prod.example"));

        // Wrong trust domain rejected.
        let ctx_evil = CallContext::new("SendMessage")
            .with_http_header(PEER_CERTIFICATE_KEY, cert2_b64.clone());
        assert!(spiffe_auth.before(&ctx_evil).await.is_err());

        // Empty allowlist fails closed.
        let closed = crate::auth::MutualTlsAuthInterceptor::spiffe::<[&str; 0], &str>([]);
        assert!(closed.before(&ctx_ok).await.is_err());
    }

    // 2. RFC 8705 mTLS-bound JWT (`cnf.x5t#S256`) + SPIFFE JWT-SVID (`with_spiffe_trust_domain`).
    let cert1_thumb = URL_SAFE_NO_PAD.encode(digest(&SHA256, &cert1_der).as_ref());
    let validator = JwtValidator::new()
        .with_issuer("https://spire.prod.example")
        .with_audience("a2a-api")
        .require_mtls_binding()
        .with_spiffe_trust_domain("prod.example");
    let interceptor = JwtAuthInterceptor::new(validator, jwks);

    let hdr = serde_json::json!({ "alg": "EdDSA", "kid": "k-mtls", "typ": "JWT" });
    let good_jwt = sign_ed25519(
        &ed_kp,
        &hdr,
        &serde_json::json!({
            "iss": "https://spire.prod.example",
            "aud": "a2a-api",
            "sub": "spiffe://prod.example/ns/a/sa/planner",
            "cnf": { "x5t#S256": cert1_thumb },
            "exp": now_secs() + 300,
        }),
    );

    // Matching peer cert + valid SPIFFE JWT-SVID passes.
    let ctx_bound = CallContext::new("GetTask")
        .with_http_header("authorization", format!("Bearer {good_jwt}"))
        .with_http_header(PEER_CERTIFICATE_KEY, cert1_b64.clone());
    interceptor
        .before(&ctx_bound)
        .await
        .expect("matching mTLS-bound SPIFFE JWT passes");
    assert_eq!(
        ctx_bound.principal_claims().unwrap().sub.as_deref(),
        Some("spiffe://prod.example/ns/a/sa/planner")
    );

    // Missing peer cert fails.
    let ctx_no_cert =
        CallContext::new("GetTask").with_http_header("authorization", format!("Bearer {good_jwt}"));
    assert!(interceptor.before(&ctx_no_cert).await.is_err());

    // Wrong peer cert fails.
    let ctx_wrong_cert = CallContext::new("GetTask")
        .with_http_header("authorization", format!("Bearer {good_jwt}"))
        .with_http_header(PEER_CERTIFICATE_KEY, cert2_b64);
    assert!(interceptor.before(&ctx_wrong_cert).await.is_err());

    // Wrong SPIFFE trust domain in JWT `sub` fails even with matching cert.
    let wrong_domain_jwt = sign_ed25519(
        &ed_kp,
        &hdr,
        &serde_json::json!({
            "iss": "https://spire.prod.example",
            "aud": "a2a-api",
            "sub": "spiffe://evil.example/ns/a/sa/planner",
            "cnf": { "x5t#S256": cert1_thumb },
            "exp": now_secs() + 300,
        }),
    );
    let ctx_wrong_sub = CallContext::new("GetTask")
        .with_http_header("authorization", format!("Bearer {wrong_domain_jwt}"))
        .with_http_header(PEER_CERTIFICATE_KEY, cert1_b64);
    assert!(interceptor.before(&ctx_wrong_sub).await.is_err());

    // Sanity on SpiffeId strict parser edge cases.
    assert!(SpiffeId::parse("spiffe://example.org/workload").is_some());
    assert!(SpiffeId::parse("https://example.org/workload").is_none());
    assert!(SpiffeId::parse("spiffe://example.org/a/../b").is_none());
    assert!(SpiffeId::parse("spiffe://example.org/a?q=1").is_none());
    assert!(SpiffeId::parse("spiffe://EXAMPLE.ORG/a").is_none());
}

#[cfg(feature = "crypto-aws-lc-rs")]
fn parse_pkcs1_rsa_pub_der(der: &[u8]) -> (&[u8], &[u8]) {
    fn read_tlv(input: &[u8], expected_tag: u8) -> (&[u8], &[u8]) {
        assert_eq!(input[0], expected_tag);
        let (len, hdr) = if input[1] & 0x80 == 0 {
            (usize::from(input[1]), 2)
        } else {
            let n = usize::from(input[1] & 0x7f);
            let mut l = 0usize;
            for &b in &input[2..2 + n] {
                l = (l << 8) | usize::from(b);
            }
            (l, 2 + n)
        };
        (&input[hdr..hdr + len], &input[hdr + len..])
    }
    let (seq, _) = read_tlv(der, 0x30);
    let (n_raw, rest) = read_tlv(seq, 0x02);
    let (e_raw, _) = read_tlv(rest, 0x02);
    (
        n_raw.strip_prefix(&[0]).unwrap_or(n_raw),
        e_raw.strip_prefix(&[0]).unwrap_or(e_raw),
    )
}
