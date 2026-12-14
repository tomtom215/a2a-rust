// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! End-to-end tests for RFC 9964 ML-DSA JWT authentication, `kty: "AKP"` JWKS,
//! `SignaturePolicy` enforcement, ML-DSA-87 HTTP/1.1 & HTTP/2 header size limits,
//! regulated/production profiles with ML-DSA signers, and CNSA 2.0 SHA-384
//! `AuditPrivacy` (HKDF-SHA-384 + HMAC-SHA-384).

#![cfg(all(
    feature = "auth-jwt",
    feature = "signing",
    feature = "audit",
    feature = "encryption",
    feature = "sqlite",
    feature = "crypto-aws-lc-rs"
))]

use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use a2a_protocol_extensions::audit::{
    CheckpointSigner, verify_chain_for_with_policy, verify_checkpoint_with_policy,
};
use a2a_protocol_extensions::provenance::ContentSigner;
use a2a_protocol_server::audit::{
    AuditLog, AuditPrivacy, AuditStore, AuditWalConfig, AuditWalSpool, HMAC_KEY_LEN,
    HMAC_SHA384_KEY_LEN, InMemoryAuditStore, KEYED_DIGEST_PREFIX_SHA384, PrivacyHashAlg,
    SEALED_PREFIX_V2, SqliteAuditStore,
};
use a2a_protocol_server::auth::jwt::{Jwks, JwtAuthInterceptor, JwtValidator, SignaturePolicy};
use a2a_protocol_server::dispatch::{JsonRpcDispatcher, RestDispatcher};
use a2a_protocol_server::profile::{ExternalControl, Profile};
use a2a_protocol_server::serve::{ServeConfig, Server};
use a2a_protocol_server::store::encrypted::{AES_256_KEY_LEN, Aes256GcmCipher, EncryptedTaskStore};
use a2a_protocol_server::store::{
    InMemoryHaltStore, InMemoryLeaseStore, InMemoryTaskStore, InMemoryTurnClaims,
};
use a2a_protocol_server::{CallContext, RequestHandlerBuilder, ServerInterceptor, agent_executor};
use a2a_protocol_types::signing::{ALG_ML_DSA_44, ALG_ML_DSA_65, ALG_ML_DSA_87, SigningKey};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;

struct EchoExec;
agent_executor!(EchoExec, |_ctx, _q| async { Ok(()) });

fn future_exp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600
}

fn sign_jwt(
    key: &SigningKey,
    kid: &str,
    iss: &str,
    aud: &str,
    sub: &str,
    extra_claim: Option<&str>,
) -> String {
    let mut claims = serde_json::json!({
        "iss": iss,
        "aud": aud,
        "sub": sub,
        "exp": future_exp(),
    });
    if let Some(extra) = extra_claim {
        claims["pad"] = serde_json::Value::String(extra.to_owned());
    }
    let payload = serde_json::to_vec(&claims).unwrap();
    key.sign_jws_compact(&payload, Some(kid), Some("JWT"))
        .unwrap()
}

fn ctx_bearer(token: &str) -> CallContext {
    CallContext::new("SendMessage").with_http_header("authorization", format!("Bearer {token}"))
}

#[tokio::test]
async fn rfc9964_akp_jwks_and_all_four_rfc8725_musts_for_ml_dsa() {
    let k44 = SigningKey::generate_ml_dsa_44().unwrap();
    let k65 = SigningKey::generate_ml_dsa_65().unwrap();
    let k87 = SigningKey::generate_ml_dsa_87().unwrap();
    let k65_other = SigningKey::generate_ml_dsa_65().unwrap();

    // Parse RFC 9964 "kty": "AKP" JWKS JSON
    let jwks_json = serde_json::json!({
        "keys": [
            k44.to_public_jwk(Some("pq-44")),
            k65.to_public_jwk(Some("pq-65")),
            k87.to_public_jwk(Some("pq-87")),
            // Non-sig key must be skipped (RFC 7517 §4.2)
            {
                "kty": "AKP",
                "alg": "ML-DSA-65",
                "kid": "enc-only",
                "use": "enc",
                "pub": URL_SAFE_NO_PAD.encode(k65.public_key_bytes()),
            },
            // key_ops without verify must be skipped (RFC 7517 §4.3)
            {
                "kty": "AKP",
                "alg": "ML-DSA-65",
                "kid": "sign-only",
                "key_ops": ["sign"],
                "pub": URL_SAFE_NO_PAD.encode(k65.public_key_bytes()),
            }
        ]
    });
    let jwks = Jwks::from_json(&serde_json::to_vec(&jwks_json).unwrap())
        .expect("parse AKP JWKS")
        .with_issuer("https://pq-idp.example");

    let other_jwks = Jwks::new()
        .with_ml_dsa(
            "pq-other",
            ALG_ML_DSA_65,
            &URL_SAFE_NO_PAD.encode(k65_other.public_key_bytes()),
        )
        .unwrap()
        .with_issuer("https://other-idp.example");

    let merged = jwks.merge(other_jwks);
    let validator = JwtValidator::new()
        .with_issuer("https://pq-idp.example")
        .with_issuer("https://other-idp.example")
        .with_audience("a2a-pq-agent");
    let interceptor = JwtAuthInterceptor::new(validator, merged);

    // Valid ML-DSA-44, ML-DSA-65, and ML-DSA-87 tokens all authenticate
    for (key, kid) in [(&k44, "pq-44"), (&k65, "pq-65"), (&k87, "pq-87")] {
        let tok = sign_jwt(
            key,
            kid,
            "https://pq-idp.example",
            "a2a-pq-agent",
            "alice",
            None,
        );
        let ctx = ctx_bearer(&tok);
        interceptor
            .before(&ctx)
            .await
            .unwrap_or_else(|e| panic!("{kid} failed: {e}"));
        assert_eq!(
            ctx.caller_identity(),
            Some("jwt:https%3A//pq-idp.example:alice")
        );
    }

    // Skipped use="enc" and key_ops=["sign"] kids must be rejected
    for skipped in ["enc-only", "sign-only"] {
        let tok = sign_jwt(
            &k65,
            skipped,
            "https://pq-idp.example",
            "a2a-pq-agent",
            "alice",
            None,
        );
        assert!(interceptor.before(&ctx_bearer(&tok)).await.is_err());
    }

    // RFC 8725 §3.1: alg mismatch (ML-DSA-65 key targeted with ML-DSA-87 header)
    let hdr_mismatch = URL_SAFE_NO_PAD.encode(br#"{"alg":"ML-DSA-87","typ":"JWT","kid":"pq-65"}"#);
    let claims_b64 = URL_SAFE_NO_PAD.encode(
        serde_json::json!({"iss":"https://pq-idp.example","aud":"a2a-pq-agent","sub":"alice","exp":future_exp()})
            .to_string(),
    );
    let input = format!("{hdr_mismatch}.{claims_b64}");
    let raw_sig = k65.sign_raw(input.as_bytes()).unwrap();
    let alg_confused = format!("{input}.{}", URL_SAFE_NO_PAD.encode(raw_sig));
    assert!(
        interceptor
            .before(&ctx_bearer(&alg_confused))
            .await
            .is_err()
    );

    // RFC 8725 §3.3: forged / mutated signature
    let valid_87 = sign_jwt(
        &k87,
        "pq-87",
        "https://pq-idp.example",
        "a2a-pq-agent",
        "alice",
        None,
    );
    let mut parts: Vec<&str> = valid_87.split('.').collect();
    let mut sig_bytes = URL_SAFE_NO_PAD.decode(parts[2]).unwrap();
    sig_bytes[17] ^= 0x01;
    let forged_sig = URL_SAFE_NO_PAD.encode(&sig_bytes);
    parts[2] = &forged_sig;
    assert!(
        interceptor
            .before(&ctx_bearer(&parts.join(".")))
            .await
            .is_err()
    );

    // RFC 8725 §3.8: cross-issuer key confusion (other-idp key claiming pq-idp iss)
    let cross_iss = sign_jwt(
        &k65_other,
        "pq-other",
        "https://pq-idp.example",
        "a2a-pq-agent",
        "alice",
        None,
    );
    assert!(interceptor.before(&ctx_bearer(&cross_iss)).await.is_err());

    // RFC 8725 §3.9: audience mismatch
    let wrong_aud = sign_jwt(
        &k87,
        "pq-87",
        "https://pq-idp.example",
        "wrong-audience",
        "alice",
        None,
    );
    assert!(interceptor.before(&ctx_bearer(&wrong_aud)).await.is_err());

    // Malformed AKP JWKs in from_json are rejected: missing alg, wrong pub len, non-32-byte priv,
    // and polyglot EC JWK carrying AKP pub/priv members.
    for bad_jwks in [
        serde_json::json!({"keys":[{"kty":"AKP","pub":URL_SAFE_NO_PAD.encode(k65.public_key_bytes())}]}),
        serde_json::json!({"keys":[{"kty":"AKP","alg":"ML-DSA-65","pub":URL_SAFE_NO_PAD.encode([0u8; 32])}]}),
        serde_json::json!({"keys":[{"kty":"AKP","alg":"ML-DSA-65","pub":URL_SAFE_NO_PAD.encode(k65.public_key_bytes()),"priv":URL_SAFE_NO_PAD.encode([0u8; 31])}]}),
        serde_json::json!({"keys":[{"kty":"EC","crv":"P-256","x":URL_SAFE_NO_PAD.encode([1u8; 32]),"y":URL_SAFE_NO_PAD.encode([2u8; 32]),"pub":URL_SAFE_NO_PAD.encode(k65.public_key_bytes())}]}),
    ] {
        assert!(
            Jwks::from_json(&serde_json::to_vec(&bad_jwks).unwrap()).is_err(),
            "must reject malformed AKP JWKS: {bad_jwks}"
        );
    }
}

#[tokio::test]
async fn jwt_signature_policy_enforces_pq_and_cnsa20_and_logs_classical_inventory() {
    let k44 = SigningKey::generate_ml_dsa_44().unwrap();
    let k65 = SigningKey::generate_ml_dsa_65().unwrap();
    let k87 = SigningKey::generate_ml_dsa_87().unwrap();
    let secret = [0x5au8; 32];

    let jwks = Jwks::new()
        .with_ml_dsa_raw("k44", ALG_ML_DSA_44, &k44.public_key_bytes())
        .unwrap()
        .with_ml_dsa_raw("k65", ALG_ML_DSA_65, &k65.public_key_bytes())
        .unwrap()
        .with_ml_dsa_raw("k87", ALG_ML_DSA_87, &k87.public_key_bytes())
        .unwrap();

    // Mint a classical HS256 token
    let hs_header = URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
    let hs_claims = URL_SAFE_NO_PAD.encode(
        serde_json::json!({"iss":"https://idp.test","aud":"a2a","sub":"bob","exp":future_exp()})
            .to_string(),
    );
    let hs_input = format!("{hs_header}.{hs_claims}");
    let hs_key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &secret);
    let hs_sig = URL_SAFE_NO_PAD.encode(ring::hmac::sign(&hs_key, hs_input.as_bytes()).as_ref());
    let hs_tok = format!("{hs_input}.{hs_sig}");

    let tok44 = sign_jwt(&k44, "k44", "https://idp.test", "a2a", "bob", None);
    let tok65 = sign_jwt(&k65, "k65", "https://idp.test", "a2a", "bob", None);
    let tok87 = sign_jwt(&k87, "k87", "https://idp.test", "a2a", "bob", None);

    // HybridOrClassical accepts all and emits tracing warning for classical-only JWT
    let captured = Arc::new(Mutex::new(Vec::<u8>::new()));
    #[derive(Clone)]
    struct BufWriter(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for BufWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let writer = BufWriter(Arc::clone(&captured));
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::WARN)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let hybrid = JwtAuthInterceptor::new(
        JwtValidator::new()
            .with_issuer("https://idp.test")
            .with_audience("a2a")
            .with_hs256_secret(secret)
            .with_signature_policy(SignaturePolicy::HybridOrClassical),
        jwks.clone(),
    );
    hybrid.before(&ctx_bearer(&hs_tok)).await.unwrap();
    let logs = String::from_utf8_lossy(&captured.lock().unwrap()).into_owned();
    assert!(
        logs.contains("HS256") && logs.contains("classical"),
        "expected classical-only inventory warning log, got: {logs:?}"
    );

    // PostQuantumOnly hard-rejects HS256, accepts ML-DSA-44/65/87
    let pq_only = JwtAuthInterceptor::new(
        JwtValidator::new()
            .with_issuer("https://idp.test")
            .with_audience("a2a")
            .with_hs256_secret(secret)
            .with_signature_policy(SignaturePolicy::PostQuantumOnly),
        jwks.clone(),
    );
    assert!(pq_only.before(&ctx_bearer(&hs_tok)).await.is_err());
    assert!(pq_only.before(&ctx_bearer(&tok44)).await.is_ok());
    assert!(pq_only.before(&ctx_bearer(&tok65)).await.is_ok());
    assert!(pq_only.before(&ctx_bearer(&tok87)).await.is_ok());

    // Cnsa20 accepts ONLY ML-DSA-87
    let cnsa = JwtAuthInterceptor::new(
        JwtValidator::new()
            .with_issuer("https://idp.test")
            .with_audience("a2a")
            .with_hs256_secret(secret)
            .with_signature_policy(SignaturePolicy::Cnsa20),
        jwks,
    );
    assert!(cnsa.before(&ctx_bearer(&hs_tok)).await.is_err());
    assert!(cnsa.before(&ctx_bearer(&tok44)).await.is_err());
    assert!(cnsa.before(&ctx_bearer(&tok65)).await.is_err());
    assert!(cnsa.before(&ctx_bearer(&tok87)).await.is_ok());
}

#[tokio::test]
async fn ml_dsa_87_large_bearer_jwt_passes_http1_and_http2_end_to_end() {
    let k87 = SigningKey::generate_ml_dsa_87().unwrap();
    // Large claims + 4,627-byte ML-DSA-87 signature (~7.2 KB bearer JWT)
    let jwt87 = sign_jwt(
        &k87,
        "cnsa-87",
        "https://idp.cnsa.example",
        "a2a-cnsa-agent",
        "operator-1",
        Some(&"p".repeat(1024)),
    );
    assert!(
        jwt87.len() > 7_000,
        "expected >7KB ML-DSA-87 JWT, got {} bytes",
        jwt87.len()
    );

    let jwks = Jwks::new()
        .with_ml_dsa_raw("cnsa-87", ALG_ML_DSA_87, &k87.public_key_bytes())
        .unwrap();
    let interceptor = JwtAuthInterceptor::new(
        JwtValidator::new()
            .with_issuer("https://idp.cnsa.example")
            .with_audience("a2a-cnsa-agent")
            .with_signature_policy(SignaturePolicy::Cnsa20),
        jwks,
    );

    // Real Server::bind + JsonRpcDispatcher (serves both HTTP/1.1 and HTTP/2)
    let handler = Arc::new(
        RequestHandlerBuilder::new(EchoExec)
            .without_agent_card()
            .with_interceptor(interceptor)
            .build()
            .expect("build handler"),
    );
    let dispatcher = JsonRpcDispatcher::new(Arc::clone(&handler));
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let _ = Server::from_listener(listener)
            .with_config(ServeConfig::default())
            .serve_with_shutdown(dispatcher, async {
                let _ = shutdown_rx.await;
            })
            .await;
    });

    let rpc_body = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "SendMessage",
        "id": "pq-1",
        "params": {
            "message": {
                "messageId": "m-pq-1",
                "role": "ROLE_USER",
                "parts": [{"text": "hello over ML-DSA-87"}]
            }
        }
    })
    .to_string();

    // 1. HTTP/1.1 request with >7KB ML-DSA-87 Authorization header -> 200 OK
    let h1_client =
        hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new())
            .build_http::<Full<Bytes>>();
    let h1_req = hyper::Request::builder()
        .method("POST")
        .uri(format!("http://{addr}/"))
        .header("content-type", "application/json")
        .header("a2a-version", "1.0")
        .header("authorization", format!("Bearer {jwt87}"))
        .body(Full::new(Bytes::from(rpc_body.clone())))
        .unwrap();
    let h1_resp = h1_client.request(h1_req).await.expect("http1 response");
    assert_eq!(h1_resp.status(), hyper::StatusCode::OK);
    let h1_text = String::from_utf8(
        h1_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(h1_text.contains("\"result\""), "h1 body: {h1_text}");

    // 2. HTTP/2 (h2c) request with >7KB ML-DSA-87 JWT + 8KB baggage + 4KB tracestate
    //    (>19KB total headers — exceeds hyper's default 16KB HTTP/2 header cap!)
    let h2_client =
        hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new())
            .http2_only(true)
            .http2_max_header_list_size(64 * 1024)
            .build_http::<Full<Bytes>>();
    let big_baggage = format!("k={}", "v".repeat(7_500));
    let big_tracestate = format!("a2a={}", "t".repeat(3_500));
    let h2_req = hyper::Request::builder()
        .method("POST")
        .uri(format!("http://{addr}/"))
        .header("content-type", "application/json")
        .header("a2a-version", "1.0")
        .header("authorization", format!("Bearer {jwt87}"))
        .header("baggage", big_baggage)
        .header("tracestate", big_tracestate)
        .body(Full::new(Bytes::from(rpc_body)))
        .unwrap();
    let h2_resp = h2_client.request(h2_req).await.expect("http2 response");
    assert_eq!(h2_resp.status(), hyper::StatusCode::OK);
    let h2_text = String::from_utf8(
        h2_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(h2_text.contains("\"result\""), "h2 body: {h2_text}");

    // 3. REST dispatcher over real HTTP server with >7KB ML-DSA-87 bearer header -> 200 OK
    let rest_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rest_addr = rest_listener.local_addr().unwrap();
    let (rest_shutdown_tx, rest_shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let rest_dispatcher = RestDispatcher::new(handler);
    let rest_server_task = tokio::spawn(async move {
        let _ = Server::from_listener(rest_listener)
            .with_config(ServeConfig::default())
            .serve_with_shutdown(rest_dispatcher, async {
                let _ = rest_shutdown_rx.await;
            })
            .await;
    });
    let rest_req = hyper::Request::builder()
        .method("POST")
        .uri(format!("http://{rest_addr}/message:send"))
        .header("content-type", "application/json")
        .header("a2a-version", "1.0")
        .header("authorization", format!("Bearer {jwt87}"))
        .body(Full::new(Bytes::from(
            serde_json::json!({
                "message": {
                    "messageId": "m-rest-1",
                    "role": "ROLE_USER",
                    "parts": [{"text": "rest ml-dsa-87"}]
                }
            })
            .to_string(),
        )))
        .unwrap();
    let rest_resp = h1_client
        .request(rest_req)
        .await
        .expect("rest http1 response");
    assert_eq!(rest_resp.status(), hyper::StatusCode::OK);

    let _ = rest_shutdown_tx.send(());
    let _ = rest_server_task.await;
    let _ = shutdown_tx.send(());
    let _ = server_task.await;
}

#[tokio::test]
async fn cnsa20_sha384_audit_privacy_sqlite_wal_and_regulated_profiles_with_ml_dsa() {
    let wal_path = std::env::temp_dir().join(format!(
        "a2a-pq-audit-{}-{}.wal",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _cleanup = Cleanup(wal_path.clone());

    let kek: Arc<dyn a2a_protocol_server::store::encrypted::ContentCipher> =
        Arc::new(Aes256GcmCipher::new("kek-1", [0x11; AES_256_KEY_LEN]).unwrap());
    let privacy384 =
        AuditPrivacy::new_sha384(Arc::clone(&kek), "h384-1", [0x22; HMAC_SHA384_KEY_LEN])
            .unwrap()
            .with_hmac_key("h256-legacy", [0x33; HMAC_KEY_LEN])
            .unwrap();
    assert_eq!(privacy384.hash_alg(), PrivacyHashAlg::Sha384);

    let sqlite_store = Arc::new(SqliteAuditStore::new("sqlite::memory:").await.unwrap());
    let wal = AuditWalSpool::open_encrypted(
        wal_path,
        AuditWalConfig::default().with_fail_on_corruption(true),
        Arc::clone(&kek),
    )
    .await
    .unwrap();

    let pq87_cp_signer = CheckpointSigner::generate_ml_dsa_87("audit-cnsa-87").unwrap();
    let pq87_cp_pub = pq87_cp_signer.public_key();
    let log = Arc::new(
        AuditLog::new(Arc::clone(&sqlite_store) as Arc<dyn AuditStore>)
            .require_record(true)
            .with_privacy(privacy384)
            .unwrap()
            .with_wal_spool(wal)
            .with_signer(pq87_cp_signer, 1),
    );

    // Append an audit record with actor + message digest -> seals with v2 (HKDF-SHA-384) & hmac-sha384
    let mut rec = a2a_protocol_extensions::audit::AuditRecord::new("acme", "call");
    rec.actor = Some(a2a_protocol_extensions::audit::Actor::new(
        "alice@acme.example",
        Some("jwt".into()),
    ));
    let payload = serde_json::json!({"text": "sensitive regulated prompt"});
    rec.digests.insert(
        "message".into(),
        a2a_protocol_extensions::audit::digest_value(&payload).unwrap(),
    );
    let stored = log.append(rec).await.unwrap();
    let actor_subject = stored.actor.as_ref().unwrap().subject.as_str();
    assert!(
        actor_subject.starts_with(SEALED_PREFIX_V2),
        "expected v2 HKDF-SHA-384 sealed prefix, got {actor_subject}"
    );
    assert!(
        stored.digests["message"].starts_with(&format!("{KEYED_DIGEST_PREFIX_SHA384}h384-1:")),
        "expected hmac-sha384 digest, got {}",
        stored.digests["message"]
    );
    // HMAC-SHA-384 tag is 48 bytes = 96 hex chars
    let tag_hex = stored.digests["message"]
        .strip_prefix(&format!("{KEYED_DIGEST_PREFIX_SHA384}h384-1:"))
        .unwrap();
    assert_eq!(tag_hex.len(), 96);

    // Reveal opens v2 HKDF-SHA-384 sealed value cleanly
    let revealed = log.reveal(&stored).await.unwrap();
    assert_eq!(
        revealed.record.actor.as_ref().unwrap().subject,
        "alice@acme.example"
    );
    assert!(revealed.erased.is_empty());

    // digest_matches verifies hmac-sha384 digest
    assert!(log.digest_matches(&stored, "message", &payload).unwrap());
    assert!(
        !log.digest_matches(&stored, "message", &serde_json::json!({"text": "wrong"}))
            .unwrap()
    );

    // SQLite subject-key GC MUST NOT delete a key referenced by a2a-sealed:v2:<sid>:
    let sids = sqlite_store.subject_keys("acme").await.unwrap();
    assert_eq!(sids.len(), 1);
    let deleted = sqlite_store
        .delete_subject_key_unless_named("acme", &sids[0].lookup, &sids[0].sid, 0)
        .await
        .unwrap();
    assert!(
        !deleted,
        "v2 sealed record references sid, so key GC must keep the subject key"
    );

    // ML-DSA-87 checkpoint was written and verifies under SignaturePolicy::Cnsa20!
    let checkpoints = sqlite_store.checkpoints("acme").await.unwrap();
    assert_eq!(checkpoints.len(), 1);
    verify_checkpoint_with_policy(
        &checkpoints[0],
        std::slice::from_ref(&pq87_cp_pub),
        SignaturePolicy::Cnsa20,
    )
    .expect("ML-DSA-87 checkpoint must verify under Cnsa20");
    let records = sqlite_store.read("acme", 0, 100).await.unwrap();
    let report = verify_chain_for_with_policy(
        "acme",
        &records,
        &checkpoints,
        &[pq87_cp_pub],
        SignaturePolicy::Cnsa20,
    );
    assert!(report.is_intact(), "{report:?}");

    // Subject erasure destroys the v2 key and reveals "" + erased=["actor"]
    let erasure = log
        .erase_subject("acme", "alice@acme.example", "privacy-officer")
        .await
        .unwrap();
    assert_eq!(erasure.sids.len(), 1);
    let after_erase = log.reveal(&stored).await.unwrap();
    assert_eq!(after_erase.record.actor.as_ref().unwrap().subject, "");
    assert_eq!(after_erase.erased, vec!["actor"]);

    // Verify Profile::Production + Profile::Auditable + Profile::RegulatedData
    // build seamlessly with ML-DSA-65/87 ContentSigner and CheckpointSigner!
    let encrypted_tasks =
        EncryptedTaskStore::new(InMemoryTaskStore::new(), Arc::clone(&kek) as Arc<_>);
    let pq65_content_signer = ContentSigner::generate_ml_dsa_65("content-pq-65").unwrap();
    let pq_audit_log = Arc::new(
        AuditLog::new(Arc::new(InMemoryAuditStore::new()))
            .require_record(true)
            .with_privacy(
                AuditPrivacy::new_sha384(Arc::clone(&kek), "reg-h384", [0x44; HMAC_SHA384_KEY_LEN])
                    .unwrap(),
            )
            .unwrap()
            .with_signer(
                CheckpointSigner::generate_ml_dsa_87("reg-cp-87").unwrap(),
                10,
            ),
    );
    let _handler = RequestHandlerBuilder::new(EchoExec)
        .without_agent_card()
        .with_profile(Profile::Production)
        .with_profile(Profile::Auditable(pq_audit_log))
        .with_profile(Profile::RegulatedData)
        .allow_ephemeral_audit_store()
        .with_interceptor(
            a2a_protocol_server::BearerTokenAuthInterceptor::with_labelled_tokens([(
                "tok", "alice",
            )]),
        )
        .share_tasks_across_callers()
        .with_halt_store(InMemoryHaltStore::new())
        .with_lease_store(InMemoryLeaseStore::new())
        .with_turn_claims(InMemoryTurnClaims::new())
        .with_task_store(encrypted_tasks)
        .with_content_signer(pq65_content_signer)
        .refuse_private_file_urls()
        .declare_external_control(ExternalControl::TrustedProxies, "edge proxy terminates TLS")
        .declare_external_control(
            ExternalControl::KeyCustody,
            "KMS HSM holds KEK and ML-DSA keys",
        )
        .declare_external_control(ExternalControl::Backups, "encrypted point-in-time backups")
        .declare_external_control(ExternalControl::Retention, "6-month scheduled purge")
        .build()
        .expect("Production + Auditable + RegulatedData with ML-DSA + SHA-384 privacy must build");
}

#[tokio::test]
async fn audit_log_verify_with_policy_sha384_digest_matches_and_inbound_content_policy() {
    use a2a_protocol_extensions::audit::{SigningAlg, digest_value_sha384};
    use a2a_protocol_extensions::provenance::sign_content;
    use a2a_protocol_types::message::Message;
    use a2a_protocol_types::params::MessageSendParams;
    use a2a_protocol_types::signing::Jwks as TypesJwks;

    // 1. AuditLog::verify_with_policy & verify_logical_with_policy enforce SignaturePolicy
    let store = Arc::new(InMemoryAuditStore::new());
    let ed_pkcs8 =
        ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
    let ed_cp_signer =
        CheckpointSigner::from_pkcs8(SigningAlg::EdDsa, "ed-cp", ed_pkcs8.as_ref()).unwrap();
    let ed_log = AuditLog::new(Arc::clone(&store) as Arc<dyn AuditStore>)
        .with_replica_id("pod-1")
        .unwrap()
        .with_signer(ed_cp_signer, 1);
    let rec = a2a_protocol_extensions::audit::AuditRecord::new("acme", "call");
    ed_log.append(rec).await.unwrap();
    ed_log.merkle_checkpoint("acme").await.unwrap();

    // Classical checkpoint + Merkle passes HybridOrClassical, fails PostQuantumOnly
    assert!(
        ed_log
            .verify("acme#replica/pod-1")
            .await
            .unwrap()
            .is_intact()
    );
    assert!(
        !ed_log
            .verify_with_policy("acme#replica/pod-1", SignaturePolicy::PostQuantumOnly)
            .await
            .unwrap()
            .is_intact(),
        "AuditLog::verify_with_policy must reject EdDSA checkpoint under PostQuantumOnly"
    );
    assert!(ed_log.verify_logical("acme").await.unwrap().is_intact());
    assert!(
        !ed_log
            .verify_logical_with_policy("acme", SignaturePolicy::PostQuantumOnly)
            .await
            .unwrap()
            .is_intact(),
        "AuditLog::verify_logical_with_policy must reject EdDSA Merkle under PostQuantumOnly"
    );

    // ML-DSA-87 log configured with SignaturePolicy::Cnsa20 passes both verify and verify_logical
    let pq_store = Arc::new(InMemoryAuditStore::new());
    let pq87_signer = CheckpointSigner::generate_ml_dsa_87("pq-cp-87").unwrap();
    let pq_log = AuditLog::new(Arc::clone(&pq_store) as Arc<dyn AuditStore>)
        .with_replica_id("pod-a")
        .unwrap()
        .with_signer(pq87_signer, 1)
        .with_signature_policy(SignaturePolicy::Cnsa20);
    assert_eq!(pq_log.signature_policy(), SignaturePolicy::Cnsa20);
    pq_log
        .append(a2a_protocol_extensions::audit::AuditRecord::new(
            "acme", "call",
        ))
        .await
        .unwrap();
    pq_log.merkle_checkpoint("acme").await.unwrap();
    assert!(
        pq_log
            .verify("acme#replica/pod-a")
            .await
            .unwrap()
            .is_intact()
    );
    assert!(pq_log.verify_logical("acme").await.unwrap().is_intact());

    // 2. AuditPrivacy::digest_matches supports BOTH unkeyed `sha384:` and keyed `hmac-sha384:`
    //    computed over a `sha384:` digest!
    let kek: Arc<dyn a2a_protocol_server::store::encrypted::ContentCipher> =
        Arc::new(Aes256GcmCipher::new("kek-d", [0x55; AES_256_KEY_LEN]).unwrap());
    let privacy384 = AuditPrivacy::new_sha384(kek, "h384-d", [0x66; HMAC_SHA384_KEY_LEN]).unwrap();
    let priv_log = AuditLog::new(Arc::new(InMemoryAuditStore::new()))
        .with_privacy(privacy384)
        .unwrap();
    let content = serde_json::json!({"body": "cnsa-2.0 sha384 digest"});
    let wrong = serde_json::json!({"body": "tampered"});

    // Unkeyed sha384 record (e.g. written prior to privacy activation)
    let mut unkeyed_rec = a2a_protocol_extensions::audit::AuditRecord::new("acme", "call");
    unkeyed_rec
        .digests
        .insert("message".into(), digest_value_sha384(&content).unwrap());
    assert!(
        priv_log
            .digest_matches(&unkeyed_rec, "message", &content)
            .unwrap()
    );
    assert!(
        !priv_log
            .digest_matches(&unkeyed_rec, "message", &wrong)
            .unwrap()
    );

    // Keyed hmac-sha384 over a sha384 input digest
    let mut sealed_sha384_rec = a2a_protocol_extensions::audit::AuditRecord::new("acme", "call");
    sealed_sha384_rec
        .digests
        .insert("message".into(), digest_value_sha384(&content).unwrap());
    let stored = priv_log.append(sealed_sha384_rec).await.unwrap();
    assert!(stored.digests["message"].starts_with(KEYED_DIGEST_PREFIX_SHA384));
    assert!(
        priv_log
            .digest_matches(&stored, "message", &content)
            .unwrap(),
        "hmac-sha384 over sha384 digest must verify"
    );
    assert!(!priv_log.digest_matches(&stored, "message", &wrong).unwrap());

    // 3. Server Inbound content provenance enforces SignaturePolicy regardless of builder order
    let ed_content = ContentSigner::ed25519("in-ed", ed_pkcs8.as_ref()).unwrap();
    let pq65_content = ContentSigner::generate_ml_dsa_65("in-65").unwrap();
    let pq87_content = ContentSigner::generate_ml_dsa_87("in-87").unwrap();
    let inbound_jwks = TypesJwks::new(vec![
        ed_content.public_jwk(),
        pq65_content.public_jwk(),
        pq87_content.public_jwk(),
    ]);

    let mut msg_ed = Message::user_text("u-ed", "classical");
    sign_content(&mut msg_ed, &ed_content).unwrap();
    let mut msg_65 = Message::user_text("u-65", "pq65");
    sign_content(&mut msg_65, &pq65_content).unwrap();
    let mut msg_87 = Message::user_text("u-87", "pq87");
    sign_content(&mut msg_87, &pq87_content).unwrap();

    // Policy set BEFORE with_content_keys must be preserved!
    let handler_cnsa = RequestHandlerBuilder::new(EchoExec)
        .without_agent_card()
        .with_content_signature_policy(SignaturePolicy::Cnsa20)
        .require_signed_content()
        .with_content_keys(inbound_jwks)
        .build()
        .unwrap();

    assert!(
        handler_cnsa
            .on_send_message(MessageSendParams::new(msg_ed), false, None)
            .await
            .is_err(),
        "Cnsa20 inbound handler must reject EdDSA signed message"
    );
    assert!(
        handler_cnsa
            .on_send_message(MessageSendParams::new(msg_65), false, None)
            .await
            .is_err(),
        "Cnsa20 inbound handler must reject ML-DSA-65 signed message"
    );
    handler_cnsa
        .on_send_message(MessageSendParams::new(msg_87), false, None)
        .await
        .expect("Cnsa20 inbound handler must accept ML-DSA-87 signed message");
}

#[tokio::test]
async fn remote_jwks_http_fetch_and_rotation_with_rfc9964_akp_keys() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let k65 = SigningKey::generate_ml_dsa_65().unwrap();
    let k87 = SigningKey::generate_ml_dsa_87().unwrap();

    let rotated = Arc::new(AtomicBool::new(false));
    let jwks_v1 = serde_json::to_vec(&serde_json::json!({
        "keys": [k65.to_public_jwk(Some("rot-65"))]
    }))
    .unwrap();
    let jwks_v2 = serde_json::to_vec(&serde_json::json!({
        "keys": [
            k65.to_public_jwk(Some("rot-65")),
            k87.to_public_jwk(Some("rot-87")),
        ]
    }))
    .unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let flag = Arc::clone(&rotated);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let flag = Arc::clone(&flag);
            let v1 = jwks_v1.clone();
            let v2 = jwks_v2.clone();
            tokio::spawn(async move {
                let io = hyper_util::rt::TokioIo::new(stream);
                let svc = hyper::service::service_fn(move |_req| {
                    let body = if flag.load(Ordering::SeqCst) {
                        v2.clone()
                    } else {
                        v1.clone()
                    };
                    async move {
                        Ok::<_, std::convert::Infallible>(
                            hyper::Response::builder()
                                .status(200)
                                .header("content-type", "application/json")
                                .body(Full::new(Bytes::from(body)))
                                .unwrap(),
                        )
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(io, svc)
                    .await;
            });
        }
    });

    let interceptor = JwtAuthInterceptor::from_jwks_url(
        JwtValidator::new()
            .with_issuer("https://remote-pq.example")
            .with_audience("a2a-remote")
            .with_signature_policy(SignaturePolicy::PostQuantumOnly),
        format!("http://{addr}/jwks.json"),
    )
    .with_jwks_refetch_interval(std::time::Duration::ZERO);

    // First token signed with rot-65 triggers initial JWKS fetch
    let tok65 = sign_jwt(
        &k65,
        "rot-65",
        "https://remote-pq.example",
        "a2a-remote",
        "alice",
        None,
    );
    interceptor
        .before(&ctx_bearer(&tok65))
        .await
        .expect("initial remote AKP JWKS fetch must validate ML-DSA-65");

    // Rotate server JWKS to include rot-87 and authenticate a rot-87 token
    rotated.store(true, Ordering::SeqCst);
    let tok87 = sign_jwt(
        &k87,
        "rot-87",
        "https://remote-pq.example",
        "a2a-remote",
        "bob",
        None,
    );
    interceptor
        .before(&ctx_bearer(&tok87))
        .await
        .expect("kid miss must trigger AKP JWKS refetch and validate rotated ML-DSA-87 key");
}

#[cfg(feature = "websocket")]
#[tokio::test]
async fn websocket_upgrade_accepts_large_ml_dsa_87_bearer_jwt_under_cnsa20() {
    use a2a_protocol_server::dispatch::WebSocketDispatcher;
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message as WsMessage;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    let k87 = SigningKey::generate_ml_dsa_87().unwrap();
    let jwt87 = sign_jwt(
        &k87,
        "ws-cnsa-87",
        "https://ws-idp.example",
        "a2a-ws",
        "ws-operator",
        Some(&"w".repeat(1024)),
    );
    assert!(jwt87.len() > 7_000);

    let jwks = Jwks::new()
        .with_ml_dsa_raw("ws-cnsa-87", ALG_ML_DSA_87, &k87.public_key_bytes())
        .unwrap();
    let auth = JwtAuthInterceptor::new(
        JwtValidator::new()
            .with_issuer("https://ws-idp.example")
            .with_audience("a2a-ws")
            .with_signature_policy(SignaturePolicy::Cnsa20),
        jwks,
    );
    let handler = Arc::new(
        RequestHandlerBuilder::new(EchoExec)
            .without_agent_card()
            .with_interceptor(auth)
            .build()
            .unwrap(),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let ws_task = tokio::spawn(
        Arc::new(WebSocketDispatcher::new(handler)).serve_with_shutdown(listener, async {
            let _ = shutdown_rx.await;
        }),
    );

    let mut req = format!("ws://{addr}").into_client_request().unwrap();
    req.headers_mut()
        .insert("a2a-version", "1.0".parse().unwrap());
    req.headers_mut()
        .insert("authorization", format!("Bearer {jwt87}").parse().unwrap());
    let (mut ws, resp) = tokio_tungstenite::connect_async(req)
        .await
        .expect("WebSocket upgrade with >7KB ML-DSA-87 bearer JWT must succeed");
    assert_eq!(resp.status(), 101);

    let rpc = serde_json::json!({
        "jsonrpc": "2.0",
        "id": "ws-pq-1",
        "method": "SendMessage",
        "params": {
            "message": {
                "messageId": "m-ws-1",
                "role": "ROLE_USER",
                "parts": [{"text": "hello over ML-DSA-87 WebSocket"}]
            }
        }
    });
    ws.send(WsMessage::Text(rpc.to_string().into()))
        .await
        .unwrap();
    let reply = loop {
        match ws.next().await.expect("ws frame").expect("ws ok") {
            WsMessage::Text(text) => break text,
            _ => continue,
        }
    };
    assert!(reply.contains("\"result\""), "ws reply: {reply}");

    let _ = ws.close(None).await;
    let _ = shutdown_tx.send(());
    let _ = ws_task.await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires a live PostgreSQL server (set A2A_TEST_POSTGRES_URL)"]
async fn postgres_cnsa20_v2_sealed_audit_backfill_gc_and_erasure() {
    use a2a_protocol_extensions::audit::{AuditRecord, kind};
    use a2a_protocol_server::audit::{PostgresAuditStore, SubjectKey, sid_marker, sid_marker_v2};
    use sqlx::postgres::PgPoolOptions;

    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let schema = format!(
        "pq_v2_{}_{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let admin = PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA \"{schema}\"")))
        .execute(&admin)
        .await
        .unwrap();

    let schema_for_hook = schema.clone();
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .after_connect(move |conn, _meta| {
            let s = schema_for_hook.clone();
            Box::pin(async move {
                sqlx::query(sqlx::AssertSqlSafe(format!("SET search_path TO \"{s}\"")))
                    .execute(conn)
                    .await?;
                Ok(())
            })
        })
        .connect(&url)
        .await
        .unwrap();

    // 1. Seed a pre-upgrade PostgresAuditStore schema with BOTH v1 and v2 sealed records
    sqlx::raw_sql(
        "CREATE TABLE a2a_audit_records (
            chain TEXT NOT NULL, seq BIGINT NOT NULL CHECK (seq > 0),
            time_ms BIGINT NOT NULL, hash TEXT NOT NULL, record TEXT NOT NULL,
            wal_record_id TEXT, PRIMARY KEY (chain, seq)
        );
        CREATE TABLE a2a_audit_checkpoints (
            chain TEXT NOT NULL, seq BIGINT NOT NULL, kind TEXT NOT NULL,
            checkpoint TEXT NOT NULL, PRIMARY KEY (chain, seq, kind)
        );
        CREATE TABLE a2a_audit_holds (
            chain TEXT PRIMARY KEY, reason TEXT NOT NULL, placed_at TEXT NOT NULL
        );
        CREATE TABLE a2a_audit_subject_keys (
            chain TEXT NOT NULL, lookup TEXT NOT NULL, sid TEXT NOT NULL, wrapped TEXT NOT NULL,
            PRIMARY KEY (chain, lookup), UNIQUE (chain, sid)
        );
        CREATE TABLE a2a_audit_chains (chain TEXT PRIMARY KEY);",
    )
    .execute(&pool)
    .await
    .unwrap();

    let mut pre_v1 = AuditRecord::new("acme", kind::CALL);
    pre_v1.detail.insert(
        "actor".into(),
        serde_json::json!(format!("{}ct1", sid_marker("sid-pre-v1"))),
    );
    pre_v1
        .seal(1, None, "2026-12-14T00:00:01.000Z".into())
        .unwrap();
    let mut pre_v2 = AuditRecord::new("acme", kind::CALL);
    pre_v2.detail.insert(
        "actor".into(),
        serde_json::json!(format!("{}ct2", sid_marker_v2("sid-pre-v2"))),
    );
    pre_v2
        .seal(
            2,
            Some(pre_v1.hash.clone()),
            "2026-12-14T00:00:02.000Z".into(),
        )
        .unwrap();

    for r in [&pre_v1, &pre_v2] {
        sqlx::query(
            "INSERT INTO a2a_audit_records (chain, seq, time_ms, hash, record)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(&r.chain)
        .bind(r.seq as i64)
        .bind(1_797_206_400_000_i64)
        .bind(&r.hash)
        .bind(serde_json::to_string(r).unwrap())
        .execute(&pool)
        .await
        .unwrap();
    }

    // Upgrade via PostgresAuditStore::from_pool -> backfills a2a_audit_subject_refs via regexp_matches!
    let store = Arc::new(PostgresAuditStore::from_pool(pool.clone()).await.unwrap());
    let backfilled: Vec<String> = sqlx::query_scalar(
        "SELECT sid FROM a2a_audit_subject_refs WHERE base_chain = 'acme' ORDER BY sid",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        backfilled,
        vec!["sid-pre-v1", "sid-pre-v2"],
        "Postgres regexp_matches backfill must index both v1 and v2 sealed sids"
    );

    // 2. Live AuditPrivacy::new_sha384 append, reveal, GC protection, and erasure on Postgres
    let kek: Arc<dyn a2a_protocol_server::store::encrypted::ContentCipher> =
        Arc::new(Aes256GcmCipher::new("pg-kek", [0x77; AES_256_KEY_LEN]).unwrap());
    let privacy = AuditPrivacy::new_sha384(kek, "pg-h384", [0x88; HMAC_SHA384_KEY_LEN]).unwrap();
    let pq_signer = CheckpointSigner::generate_ml_dsa_87("pg-cnsa-87").unwrap();
    let log = AuditLog::new(Arc::clone(&store) as Arc<dyn AuditStore>)
        .with_privacy(privacy)
        .unwrap()
        .with_signer(pq_signer, 1)
        .with_signature_policy(SignaturePolicy::Cnsa20);

    let mut live_rec = AuditRecord::new("live-tenant", kind::CALL);
    live_rec.actor = Some(a2a_protocol_extensions::audit::Actor::new(
        "pg-alice@example.com",
        Some("jwt".into()),
    ));
    let stored = log.append(live_rec).await.unwrap();
    assert!(
        stored
            .actor
            .as_ref()
            .unwrap()
            .subject
            .starts_with(SEALED_PREFIX_V2)
    );
    let keys = store.subject_keys("live-tenant").await.unwrap();
    assert_eq!(keys.len(), 1);
    assert!(
        !store
            .delete_subject_key_unless_named("live-tenant", &keys[0].lookup, &keys[0].sid, 0)
            .await
            .unwrap(),
        "Postgres GC must retain subject key referenced by live v2 sealed row"
    );
    // Unreferenced subject key IS deleted by GC
    let orphan = SubjectKey::new("orphan-lookup", "sid-orphan", "wrapped");
    store.put_subject_key("live-tenant", &orphan).await.unwrap();
    assert!(
        store
            .delete_subject_key_unless_named("live-tenant", "orphan-lookup", "sid-orphan", 0)
            .await
            .unwrap(),
        "Postgres GC must delete unreferenced subject key"
    );
    assert!(log.verify("live-tenant").await.unwrap().is_intact());

    let erasure = log
        .erase_subject("live-tenant", "pg-alice@example.com", "dpo")
        .await
        .unwrap();
    assert_eq!(erasure.sids.len(), 1);
    let revealed = log.reveal(&stored).await.unwrap();
    assert_eq!(revealed.erased, vec!["actor"]);

    pool.close().await;
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP SCHEMA \"{schema}\" CASCADE"
    )))
    .execute(&admin)
    .await;
    admin.close().await;
}
