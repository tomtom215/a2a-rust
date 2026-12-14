// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Adversarial & specification tests for RFC 9964 ML-DSA (`kty: "AKP"`),
//! RFC 7638+9964 AKP JWK thumbprints, dual-signed Agent Cards, and
//! `SignaturePolicy` enforcement.

#![cfg(any(feature = "signing", feature = "signing-ring"))]

#[cfg(feature = "crypto-aws-lc-rs")]
use a2a_protocol_types::agent_card::{AgentCard, AgentInterface, AgentSkill};
#[cfg(feature = "crypto-aws-lc-rs")]
use a2a_protocol_types::error::ErrorCode;
#[cfg(feature = "crypto-aws-lc-rs")]
use a2a_protocol_types::extensions::AgentCardSignature;
use a2a_protocol_types::signing::{
    ALG_ML_DSA_44, ALG_ML_DSA_65, ALG_ML_DSA_87, ML_DSA_65_PUBLIC_KEY_LEN, ML_DSA_65_SIGNATURE_LEN,
    SignaturePolicy, SigningKey, VerifyingKey, is_post_quantum_alg,
};
#[cfg(feature = "crypto-aws-lc-rs")]
use a2a_protocol_types::signing::{
    Jwk, Jwks, ML_DSA_44_PUBLIC_KEY_LEN, ML_DSA_44_SIGNATURE_LEN, ML_DSA_87_PUBLIC_KEY_LEN,
    ML_DSA_87_SIGNATURE_LEN, ML_DSA_SEED_LEN, jwk_thumbprint, sign_agent_card_dual,
    sign_card_ml_dsa, sign_card_with_key, verify_agent_card, verify_agent_card_with_jwks,
    verify_agent_card_with_jwks_and_policy, verify_agent_card_with_policy,
    verify_card_json_with_jwks_and_policy, verify_card_with_jwks, verify_card_with_jwks_and_policy,
};
#[cfg(feature = "crypto-aws-lc-rs")]
use base64::Engine as _;
#[cfg(feature = "crypto-aws-lc-rs")]
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use zeroize::Zeroizing;

#[cfg(feature = "crypto-aws-lc-rs")]
fn sample_card() -> AgentCard {
    AgentCard::new(
        "Post-Quantum Agent",
        "1.0.0",
        AgentInterface::jsonrpc("https://pq-agent.example.com/rpc"),
    )
    .with_description("Agent exercising RFC 9964 ML-DSA signatures")
    .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]))
}

#[test]
fn signature_policy_classification_and_enforcement() {
    assert!(is_post_quantum_alg(ALG_ML_DSA_44));
    assert!(is_post_quantum_alg(ALG_ML_DSA_65));
    assert!(is_post_quantum_alg(ALG_ML_DSA_87));
    for classical in ["EdDSA", "ES256", "ES384", "RS256", "PS256", "HS256", "none"] {
        assert!(!is_post_quantum_alg(classical), "{classical}");
    }

    assert_eq!(
        SignaturePolicy::default(),
        SignaturePolicy::HybridOrClassical
    );

    for alg in [
        "ML-DSA-44",
        "ML-DSA-65",
        "ML-DSA-87",
        "EdDSA",
        "ES256",
        "ES384",
        "RS256",
        "PS256",
    ] {
        assert!(SignaturePolicy::HybridOrClassical.allows_alg(alg), "{alg}");
    }
    assert!(!SignaturePolicy::HybridOrClassical.allows_alg("none"));

    for alg in ["ML-DSA-44", "ML-DSA-65", "ML-DSA-87"] {
        assert!(SignaturePolicy::PostQuantumOnly.allows_alg(alg), "{alg}");
    }
    for alg in ["EdDSA", "ES256", "ES384", "RS256", "PS256", "HS256", "none"] {
        assert!(!SignaturePolicy::PostQuantumOnly.allows_alg(alg), "{alg}");
    }

    assert!(SignaturePolicy::Cnsa20.allows_alg("ML-DSA-87"));
    for alg in [
        "ML-DSA-44",
        "ML-DSA-65",
        "EdDSA",
        "ES256",
        "ES384",
        "RS256",
        "PS256",
        "HS256",
    ] {
        assert!(!SignaturePolicy::Cnsa20.allows_alg(alg), "{alg}");
    }
}

#[cfg(feature = "crypto-aws-lc-rs")]
#[test]
fn ml_dsa_44_65_87_roundtrip_jwk_and_card_signing() {
    let card = sample_card();
    let cases = [
        (
            ALG_ML_DSA_44,
            SigningKey::generate_ml_dsa_44().expect("ml-dsa-44"),
            ML_DSA_44_PUBLIC_KEY_LEN,
            ML_DSA_44_SIGNATURE_LEN,
            false,
        ),
        (
            ALG_ML_DSA_65,
            SigningKey::generate_ml_dsa_65().expect("ml-dsa-65"),
            ML_DSA_65_PUBLIC_KEY_LEN,
            ML_DSA_65_SIGNATURE_LEN,
            false,
        ),
        (
            ALG_ML_DSA_87,
            SigningKey::generate_ml_dsa_87().expect("ml-dsa-87"),
            ML_DSA_87_PUBLIC_KEY_LEN,
            ML_DSA_87_SIGNATURE_LEN,
            true,
        ),
    ];

    for (alg, key, pub_len, sig_len, is_cnsa) in cases {
        assert_eq!(key.alg(), alg);
        assert!(key.is_post_quantum());
        assert_eq!(key.public_key_bytes().len(), pub_len);

        // Public JWK export matches RFC 9964 "kty": "AKP"
        let pub_jwk = key.to_public_jwk(Some("pq-k1"));
        assert_eq!(pub_jwk.kty, "AKP");
        assert_eq!(pub_jwk.alg.as_deref(), Some(alg));
        assert!(pub_jwk.crv.is_none());
        assert!(pub_jwk.public_key.is_some());
        assert!(pub_jwk.private_key_is_none());

        let pub_json: serde_json::Value = serde_json::to_value(&pub_jwk).unwrap();
        assert_eq!(pub_json["kty"], "AKP");
        assert_eq!(pub_json["alg"], alg);
        assert!(pub_json.get("pub").is_some());
        assert!(pub_json.get("priv").is_none());

        // Private seed JWK export & round-trip reconstruction
        let priv_jwk = key.to_private_jwk(Some("pq-k1")).expect("private jwk");
        let priv_json: serde_json::Value = serde_json::to_value(&priv_jwk).unwrap();
        assert_eq!(priv_json["kty"], "AKP");
        assert_eq!(priv_json["alg"], alg);
        let seed_bytes = URL_SAFE_NO_PAD
            .decode(priv_json["priv"].as_str().unwrap())
            .unwrap();
        assert_eq!(seed_bytes.len(), ML_DSA_SEED_LEN);
        // Debug output must never leak the private seed.
        let dbg = format!("{priv_jwk:?}");
        assert!(
            !dbg.contains(priv_json["priv"].as_str().unwrap()),
            "Debug leaked private seed: {dbg}"
        );

        let reconstructed = SigningKey::from_jwk(&priv_jwk).expect("reconstruct from priv jwk");
        assert_eq!(reconstructed.public_key_bytes(), key.public_key_bytes());

        // Sign Agent Card and verify exact signature byte length
        let sig = sign_card_ml_dsa(&card, &reconstructed, "pq-k1").expect("sign card");
        let raw_sig = URL_SAFE_NO_PAD.decode(&sig.signature).unwrap();
        assert_eq!(raw_sig.len(), sig_len);

        // Raw public key verification
        verify_agent_card(&card, &sig, &key.public_key_bytes()).expect("verify raw");

        // JWKS verification with policy enforcement
        let jwks = Jwks::new(vec![pub_jwk]);
        verify_agent_card_with_jwks(&card, &sig, &jwks).expect("verify jwks");

        let pq_outcome = verify_agent_card_with_jwks_and_policy(
            &card,
            &sig,
            &jwks,
            SignaturePolicy::PostQuantumOnly,
        )
        .expect("PostQuantumOnly accepts all ML-DSA variants");
        assert_eq!(pq_outcome.alg, alg);
        assert!(pq_outcome.is_post_quantum);

        let cnsa_res =
            verify_agent_card_with_jwks_and_policy(&card, &sig, &jwks, SignaturePolicy::Cnsa20);
        if is_cnsa {
            assert!(cnsa_res.is_ok(), "CNSA 2.0 must accept ML-DSA-87");
        } else {
            assert!(cnsa_res.is_err(), "CNSA 2.0 must reject {alg}");
        }
    }
}

#[cfg(feature = "crypto-aws-lc-rs")]
#[test]
fn deterministic_seed_derivation_and_rfc7638_9964_akp_thumbprint() {
    let seed = Zeroizing::new([0x42u8; 32]);
    let k1 = SigningKey::from_ml_dsa_seed(ALG_ML_DSA_65, seed.clone()).expect("k1");
    let k2 = SigningKey::from_ml_dsa_seed(ALG_ML_DSA_65, seed).expect("k2");
    assert_eq!(k1.public_key_bytes(), k2.public_key_bytes());

    let pub_b64 = URL_SAFE_NO_PAD.encode(k1.public_key_bytes());
    let expected_canonical = format!(r#"{{"alg":"ML-DSA-65","kty":"AKP","pub":"{pub_b64}"}}"#);

    let jwk_minimal = k1.to_public_jwk(None);
    let mut jwk_with_extras = k1.to_private_jwk(Some("extra-kid")).unwrap();
    jwk_with_extras.exp = Some(1_999_999_999);

    assert_eq!(
        jwk_minimal.thumbprint_canonical_json().unwrap(),
        expected_canonical
    );
    assert_eq!(
        jwk_with_extras.thumbprint_canonical_json().unwrap(),
        expected_canonical
    );

    let tp1 = jwk_thumbprint(&jwk_minimal).unwrap();
    let tp2 = jwk_thumbprint(&jwk_with_extras).unwrap();
    assert_eq!(
        tp1, tp2,
        "optional/private members must not affect thumbprint"
    );

    // Independently verify SHA-256 over the exact canonical JSON string.
    let expected_hash = ring::digest::digest(&ring::digest::SHA256, expected_canonical.as_bytes());
    let expected_tp = URL_SAFE_NO_PAD.encode(expected_hash.as_ref());
    assert_eq!(tp1, expected_tp);
}

#[cfg(feature = "crypto-aws-lc-rs")]
#[test]
fn akp_strict_negative_validation_rejects_confusion_bad_lengths_and_seed_mismatch() {
    let card = sample_card();
    let key65 = SigningKey::generate_ml_dsa_65().unwrap();
    let key87 = SigningKey::generate_ml_dsa_87().unwrap();
    let pub65_b64 = URL_SAFE_NO_PAD.encode(key65.public_key_bytes());
    let pub87_b64 = URL_SAFE_NO_PAD.encode(key87.public_key_bytes());

    // 1. Algorithm confusion: ML-DSA-65 JWK used with ML-DSA-87 header
    let jwk65 = key65.to_public_jwk(Some("k65"));
    assert_eq!(
        jwk65.verifying_key_for(ALG_ML_DSA_87).unwrap_err().code,
        ErrorCode::InvalidParams
    );

    // 2. AKP with ES256 alg
    let bad_alg_jwk: Jwk = serde_json::from_value(serde_json::json!({
        "kty": "AKP",
        "alg": "ES256",
        "pub": pub65_b64,
    }))
    .unwrap();
    assert!(bad_alg_jwk.verifying_key().is_err());

    // 3. AKP missing alg
    let missing_alg_jwk: Jwk = serde_json::from_value(serde_json::json!({
        "kty": "AKP",
        "pub": pub65_b64,
    }))
    .unwrap();
    assert!(missing_alg_jwk.verifying_key().is_err());

    // 4. AKP with unexpected crv
    let with_crv_jwk: Jwk = serde_json::from_value(serde_json::json!({
        "kty": "AKP",
        "alg": "ML-DSA-65",
        "crv": "P-256",
        "pub": pub65_b64,
    }))
    .unwrap();
    assert!(with_crv_jwk.verifying_key().is_err());

    // 5. Wrong public key byte length (ML-DSA-87 pub bytes labeled ML-DSA-65, truncated, etc.)
    let wrong_len_jwk: Jwk = serde_json::from_value(serde_json::json!({
        "kty": "AKP",
        "alg": "ML-DSA-65",
        "pub": pub87_b64,
    }))
    .unwrap();
    assert!(wrong_len_jwk.verifying_key().is_err());
    assert!(VerifyingKey::from_bytes(ALG_ML_DSA_65, &[0u8; 100]).is_err());

    // 6. Non-32-byte priv seed rejected (0, 31, 33, 64 bytes)
    for bad_len in [0usize, 31, 33, 64] {
        let bad_seed_b64 = URL_SAFE_NO_PAD.encode(vec![0x11u8; bad_len]);
        let bad_priv: Jwk = serde_json::from_value(serde_json::json!({
            "kty": "AKP",
            "alg": "ML-DSA-65",
            "pub": pub65_b64,
            "priv": bad_seed_b64,
        }))
        .unwrap();
        assert!(
            SigningKey::from_jwk(&bad_priv).is_err(),
            "priv len {bad_len} must fail SigningKey::from_jwk"
        );
        assert!(
            bad_priv.verifying_key().is_err(),
            "priv len {bad_len} must fail Jwk::verifying_key"
        );
    }

    // 7. Mismatched pub vs derived 32-byte seed rejected!
    let seed_b64 = URL_SAFE_NO_PAD.encode([0x99u8; 32]);
    let mismatched_jwk: Jwk = serde_json::from_value(serde_json::json!({
        "kty": "AKP",
        "alg": "ML-DSA-65",
        "pub": pub65_b64,
        "priv": seed_b64,
    }))
    .unwrap();
    assert!(
        SigningKey::from_jwk(&mismatched_jwk).is_err(),
        "mismatched pub vs derived seed must be rejected"
    );

    // 8. RFC 7517 use / key_ops enforcement on AKP
    for bad_jwk_json in [
        serde_json::json!({"kty": "AKP", "alg": "ML-DSA-65", "pub": pub65_b64, "use": "enc"}),
        serde_json::json!({"kty": "AKP", "alg": "ML-DSA-65", "pub": pub65_b64, "key_ops": []}),
        serde_json::json!({"kty": "AKP", "alg": "ML-DSA-65", "pub": pub65_b64, "key_ops": ["sign"]}),
        serde_json::json!({"kty": "AKP", "alg": "ML-DSA-65", "pub": pub65_b64, "key_ops": ["verify", "verify"]}),
        serde_json::json!({"kty": "AKP", "alg": "ML-DSA-65", "pub": pub65_b64, "key_ops": ["verify", "encrypt"]}),
    ] {
        let jwk: Jwk = serde_json::from_value(bad_jwk_json.clone()).unwrap();
        assert!(jwk.verifying_key().is_err(), "must reject {bad_jwk_json}");
    }

    // 9. Mutated signature bytes, truncated signature, invalid base64url
    let sig = sign_card_with_key(&card, &key65, "k65").unwrap();
    let mut raw = URL_SAFE_NO_PAD.decode(&sig.signature).unwrap();
    raw[0] ^= 0xff;
    let mutated = AgentCardSignature::new(sig.protected.clone(), URL_SAFE_NO_PAD.encode(&raw));
    assert!(verify_agent_card(&card, &mutated, &key65.public_key_bytes()).is_err());

    let truncated = AgentCardSignature::new(
        sig.protected.clone(),
        URL_SAFE_NO_PAD.encode(&raw[..raw.len() - 1]),
    );
    assert!(verify_agent_card(&card, &truncated, &key65.public_key_bytes()).is_err());

    let bad_b64 = AgentCardSignature::new(sig.protected, "!!!not-base64url!!!");
    assert!(verify_agent_card(&card, &bad_b64, &key65.public_key_bytes()).is_err());
}

#[cfg(feature = "crypto-aws-lc-rs")]
#[test]
fn dual_signed_agent_card_interop_and_policy_enforcement() {
    let mut card = sample_card();
    let pq65 = SigningKey::generate_ml_dsa_65().unwrap();
    let ed = SigningKey::generate_ed25519().unwrap();
    let es384 = SigningKey::generate_es384().unwrap();

    // Dual-sign with ML-DSA-65 + EdDSA via AgentCard::sign_dual
    card.sign_dual(&pq65, "pq-65", &ed, "ed-1").unwrap();
    assert_eq!(card.signatures.as_ref().unwrap().len(), 2);

    let classical_only_jwks = Jwks::new(vec![ed.to_public_jwk(Some("ed-1"))]);
    let pq_only_jwks = Jwks::new(vec![pq65.to_public_jwk(Some("pq-65"))]);
    let combined_jwks = Jwks::new(vec![
        ed.to_public_jwk(Some("ed-1")),
        pq65.to_public_jwk(Some("pq-65")),
    ]);

    // Classical-only verifier verifies classical signature under HybridOrClassical
    let classical_out = verify_card_with_jwks_and_policy(
        &card,
        &classical_only_jwks,
        SignaturePolicy::HybridOrClassical,
    )
    .expect("classical verifier must verify EdDSA sig");
    assert_eq!(classical_out.alg, "EdDSA");
    assert!(!classical_out.is_post_quantum);

    // Classical-only JWKS is hard-rejected under PostQuantumOnly
    assert!(
        verify_card_with_jwks_and_policy(
            &card,
            &classical_only_jwks,
            SignaturePolicy::PostQuantumOnly,
        )
        .is_err()
    );

    // Combined JWKS prefers PQ signature even under HybridOrClassical!
    let combined_out =
        verify_card_with_jwks_and_policy(&card, &combined_jwks, SignaturePolicy::HybridOrClassical)
            .expect("combined verifies");
    assert_eq!(combined_out.alg, ALG_ML_DSA_65);
    assert!(combined_out.is_post_quantum);

    // PostQuantumOnly verifies ML-DSA-65
    let pq_out =
        verify_card_with_jwks_and_policy(&card, &pq_only_jwks, SignaturePolicy::PostQuantumOnly)
            .expect("PQ-only verifies ML-DSA-65");
    assert_eq!(pq_out.alg, ALG_ML_DSA_65);
    assert!(pq_out.is_post_quantum);

    // Cnsa20 rejects ML-DSA-65 + EdDSA
    assert!(
        verify_card_with_jwks_and_policy(&card, &combined_jwks, SignaturePolicy::Cnsa20).is_err()
    );

    // Dual-sign with ML-DSA-87 + ES384 passes Cnsa20 and JSON-as-received verification!
    let pq87 = SigningKey::generate_ml_dsa_87().unwrap();
    let sigs = sign_agent_card_dual(&card, &pq87, "pq-87", &es384, "es384-1").unwrap();
    let card_cnsa = card.with_signatures(sigs);
    let cnsa_jwks = Jwks::new(vec![
        es384.to_public_jwk(Some("es384-1")),
        pq87.to_public_jwk(Some("pq-87")),
    ]);

    verify_card_with_jwks(&card_cnsa, &cnsa_jwks).expect("backwards-compatible verify");
    let raw_json = serde_json::to_value(&card_cnsa).unwrap();
    let cnsa_out =
        verify_card_json_with_jwks_and_policy(&raw_json, &cnsa_jwks, SignaturePolicy::Cnsa20)
            .expect("Cnsa20 accepts ML-DSA-87");
    assert_eq!(cnsa_out.alg, ALG_ML_DSA_87);
    assert!(cnsa_out.is_post_quantum);

    // Single-sig policy check on classical-only signature rejects under PostQuantumOnly
    let classical_sig = sign_card_with_key(&sample_card(), &es384, "es384-1").unwrap();
    assert!(
        verify_agent_card_with_policy(
            &sample_card(),
            &classical_sig,
            &es384.public_key_bytes(),
            SignaturePolicy::PostQuantumOnly,
        )
        .is_err()
    );

    // Strict policy violation must be reported BEFORE key-format parsing even
    // when verifier holds an ML-DSA-87 public key and receives an ES384 header.
    let err = verify_agent_card_with_policy(
        &sample_card(),
        &classical_sig,
        &pq87.public_key_bytes(),
        SignaturePolicy::Cnsa20,
    )
    .expect_err("ES384 under Cnsa20 with ML-DSA-87 key must reject with policy error");
    assert!(
        err.message.contains("Cnsa20"),
        "expected policy error before key parsing, got: {err}"
    );
}

#[cfg(feature = "crypto-aws-lc-rs")]
#[test]
fn rfc9964_fips204_official_zero_seed_kat_ml_dsa_44_and_pkcs8_and_polyglot() {
    // Official RFC 9964 / FIPS 204 Appendix example vector for ML-DSA-44 with
    // all-zero 32-byte seed (`priv: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"`):
    // - raw pub starts with ba71f9f64e11baeb589... (b64url: unH59k4Ru...)
    // - raw pub ends with ...3830546b9dd8db0d (b64url: ...DZgbTP07e7gEWzw4MFRrndjbDQ)
    // - RFC 7638 + RFC 9964 SHA-256 JWK Thumbprint ("kid"):
    //   "T4xl70S7MT6Zeq6r9V9fPJGVn76wfnXJ21-gyo0Gu6o"
    let zero_seed = Zeroizing::new([0u8; 32]);
    let kp = SigningKey::from_ml_dsa_seed(ALG_ML_DSA_44, zero_seed).expect("zero seed");
    let pub_bytes = kp.public_key_bytes();
    assert_eq!(pub_bytes.len(), ML_DSA_44_PUBLIC_KEY_LEN);
    assert_eq!(
        &pub_bytes[..9],
        &[0xba, 0x71, 0xf9, 0xf6, 0x4e, 0x11, 0xba, 0xeb, 0x58],
        "FIPS 204 ML-DSA-44 zero-seed public key prefix mismatch"
    );
    assert_eq!(
        &pub_bytes[pub_bytes.len() - 8..],
        &[0x38, 0x30, 0x54, 0x6b, 0x9d, 0xd8, 0xdb, 0x0d],
        "FIPS 204 ML-DSA-44 zero-seed public key suffix mismatch"
    );

    let priv_jwk = kp.to_private_jwk(None).unwrap();
    let priv_json = serde_json::to_value(&priv_jwk).unwrap();
    assert_eq!(
        priv_json["priv"].as_str().unwrap(),
        "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
    );
    let pub_b64 = priv_json["pub"].as_str().unwrap();
    assert!(pub_b64.starts_with("unH59k4Ru"), "got {pub_b64}");
    assert!(
        pub_b64.ends_with("DZgbTP07e7gEWzw4MFRrndjbDQ"),
        "got {pub_b64}"
    );
    assert_eq!(
        jwk_thumbprint(&priv_jwk).unwrap(),
        "T4xl70S7MT6Zeq6r9V9fPJGVn76wfnXJ21-gyo0Gu6o",
        "RFC 9964 ML-DSA-44 JWK thumbprint must match official specification vector"
    );

    // PKCS#8 round-trip via aws-lc-rs PqdsaKeyPair::to_pkcs8v1()
    use aws_lc_rs::signature::KeyPair as _;
    let raw_kp = aws_lc_rs::signature::PqdsaKeyPair::from_seed(
        &aws_lc_rs::signature::ML_DSA_65_SIGNING,
        &[0x24u8; 32],
    )
    .unwrap();
    let pkcs8 = raw_kp.to_pkcs8v1().unwrap();
    let loaded = SigningKey::from_ml_dsa_pkcs8(ALG_ML_DSA_65, pkcs8.as_ref()).expect("from pkcs8");
    assert_eq!(loaded.public_key_bytes(), raw_kp.public_key().as_ref());
    // Wrong alg for PKCS#8 DER must fail
    assert!(SigningKey::from_ml_dsa_pkcs8(ALG_ML_DSA_87, pkcs8.as_ref()).is_err());

    // Polyglot JWKs: EC / OKP / RSA carrying AKP pub/priv members must be rejected
    let pub44_b64 = URL_SAFE_NO_PAD.encode(&pub_bytes);
    let ed = SigningKey::generate_ed25519().unwrap();
    let mut ed_poly = serde_json::to_value(ed.to_public_jwk(Some("ed-poly"))).unwrap();
    ed_poly["pub"] = serde_json::Value::String(pub44_b64.clone());
    let ed_poly_jwk: Jwk = serde_json::from_value(ed_poly).unwrap();
    assert!(
        ed_poly_jwk.verifying_key().is_err(),
        "OKP JWK carrying AKP pub must be rejected"
    );

    let es384 = SigningKey::generate_es384().unwrap();
    let mut ec_poly = serde_json::to_value(es384.to_public_jwk(Some("ec-poly"))).unwrap();
    ec_poly["priv"] = serde_json::Value::String(URL_SAFE_NO_PAD.encode([0x11u8; 32]));
    let ec_poly_jwk: Jwk = serde_json::from_value(ec_poly).unwrap();
    assert!(
        ec_poly_jwk.verifying_key().is_err(),
        "EC JWK carrying AKP priv must be rejected"
    );
}

#[cfg(feature = "crypto-aws-lc-rs")]
#[test]
fn ml_dsa_x5c_rfc9881_certificate_chain_verification_and_negatives() {
    use base64::engine::general_purpose::STANDARD;

    fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        let len = content.len();
        if len < 0x80 {
            #[allow(clippy::cast_possible_truncation)]
            out.push(len as u8);
        } else {
            let bytes = len.to_be_bytes();
            let first = bytes.iter().position(|&b| b != 0).unwrap();
            let sig = &bytes[first..];
            #[allow(clippy::cast_possible_truncation)]
            out.push(0x80 + sig.len() as u8);
            out.extend_from_slice(sig);
        }
        out.extend_from_slice(content);
        out
    }
    fn der_bit_string(bytes: &[u8]) -> Vec<u8> {
        let mut content = Vec::with_capacity(bytes.len() + 1);
        content.push(0x00);
        content.extend_from_slice(bytes);
        der_tlv(0x03, &content)
    }
    fn der_name(cn: &str) -> Vec<u8> {
        let oid_cn = [0x06, 0x03, 0x55, 0x04, 0x03];
        let mut atv = Vec::new();
        atv.extend_from_slice(&oid_cn);
        atv.extend_from_slice(&der_tlv(0x0c, cn.as_bytes()));
        let rdn = der_tlv(0x31, &der_tlv(0x30, &atv));
        der_tlv(0x30, &rdn)
    }
    fn der_alg_id(oid_der: &[u8], include_null_param: bool) -> Vec<u8> {
        let mut inner = oid_der.to_vec();
        if include_null_param {
            inner.extend_from_slice(&[0x05, 0x00]); // DER NULL — forbidden by RFC 9881!
        }
        der_tlv(0x30, &inner)
    }
    #[allow(clippy::too_many_arguments)]
    fn mint_ml_dsa_cert(
        serial: u8,
        issuer_cn: &str,
        subject_cn: &str,
        not_before: &str,
        not_after: &str,
        spki_oid: &[u8],
        spki_null_param: bool,
        subject_pub: &[u8],
        sig_oid: &[u8],
        sig_null_param: bool,
        is_ca: bool,
        issuer_key: &SigningKey,
    ) -> Vec<u8> {
        let version = der_tlv(0xa0, &der_tlv(0x02, &[0x02])); // v3
        let serial = der_tlv(0x02, &[serial]);
        let sig_alg = der_alg_id(sig_oid, sig_null_param);
        let issuer = der_name(issuer_cn);
        let mut validity = Vec::new();
        validity.extend_from_slice(&der_tlv(0x17, not_before.as_bytes()));
        validity.extend_from_slice(&der_tlv(0x17, not_after.as_bytes()));
        let validity = der_tlv(0x30, &validity);
        let subject = der_name(subject_cn);

        let mut spki = der_alg_id(spki_oid, spki_null_param);
        spki.extend_from_slice(&der_bit_string(subject_pub));
        let spki = der_tlv(0x30, &spki);

        let mut exts = Vec::new();
        // BasicConstraints (OID 2.5.29.19, critical)
        let bc_val = if is_ca {
            der_tlv(0x30, &[0x01, 0x01, 0xff])
        } else {
            der_tlv(0x30, &[])
        };
        let mut bc_ext = vec![0x06, 0x03, 0x55, 0x1d, 0x13, 0x01, 0x01, 0xff];
        bc_ext.extend_from_slice(&der_tlv(0x04, &bc_val));
        exts.extend_from_slice(&der_tlv(0x30, &bc_ext));

        // KeyUsage (OID 2.5.29.15, critical): digitalSignature (bit 0) for leaf, keyCertSign (bit 5) for CA
        let ku_bits = if is_ca {
            vec![0x03, 0x02, 0x02, 0x04] // bit 5 (keyCertSign)
        } else {
            vec![0x03, 0x02, 0x07, 0x80] // bit 0 (digitalSignature)
        };
        let mut ku_ext = vec![0x06, 0x03, 0x55, 0x1d, 0x0f, 0x01, 0x01, 0xff];
        ku_ext.extend_from_slice(&der_tlv(0x04, &ku_bits));
        exts.extend_from_slice(&der_tlv(0x30, &ku_ext));
        let extensions = der_tlv(0xa3, &der_tlv(0x30, &exts));

        let mut tbs = Vec::new();
        tbs.extend_from_slice(&version);
        tbs.extend_from_slice(&serial);
        tbs.extend_from_slice(&sig_alg);
        tbs.extend_from_slice(&issuer);
        tbs.extend_from_slice(&validity);
        tbs.extend_from_slice(&subject);
        tbs.extend_from_slice(&spki);
        tbs.extend_from_slice(&extensions);
        let tbs_der = der_tlv(0x30, &tbs);

        let sig = issuer_key.sign_raw(&tbs_der).unwrap();
        let mut cert = Vec::new();
        cert.extend_from_slice(&tbs_der);
        cert.extend_from_slice(&sig_alg);
        cert.extend_from_slice(&der_bit_string(&sig));
        der_tlv(0x30, &cert)
    }

    const OID_65: &[u8] = &[
        0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x12,
    ];
    const OID_87: &[u8] = &[
        0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x13,
    ];

    let ca87 = SigningKey::generate_ml_dsa_87().unwrap();
    let leaf65 = SigningKey::generate_ml_dsa_65().unwrap();
    let other65 = SigningKey::generate_ml_dsa_65().unwrap();

    let ca_cert = mint_ml_dsa_cert(
        1,
        "PQ Root CA",
        "PQ Root CA",
        "250101000000Z",
        "350101000000Z",
        OID_87,
        false,
        &ca87.public_key_bytes(),
        OID_87,
        false,
        true,
        &ca87,
    );
    let leaf_cert = mint_ml_dsa_cert(
        2,
        "PQ Root CA",
        "PQ Agent Leaf",
        "250101000000Z",
        "350101000000Z",
        OID_65,
        false,
        &leaf65.public_key_bytes(),
        OID_87,
        false,
        false,
        &ca87,
    );

    // 1. Valid 2-cert chain (ML-DSA-65 leaf signed by ML-DSA-87 CA) verifies Agent Card!
    let mut jwk = leaf65.to_public_jwk(Some("x5c-pq"));
    jwk.x5c = Some(vec![STANDARD.encode(&leaf_cert), STANDARD.encode(&ca_cert)]);
    let card = sample_card();
    let sig = sign_card_ml_dsa(&card, &leaf65, "x5c-pq").unwrap();
    verify_agent_card_with_jwks_and_policy(
        &card,
        &sig,
        &Jwks::new(vec![jwk.clone()]),
        SignaturePolicy::PostQuantumOnly,
    )
    .expect("valid ML-DSA-65 leaf signed by ML-DSA-87 CA must verify");

    // Also test RFC 9881 SPKI DER parsing via VerifyingKey::from_bytes
    let mut spki_inner = der_alg_id(OID_65, false);
    spki_inner.extend_from_slice(&der_bit_string(&leaf65.public_key_bytes()));
    let spki_der = der_tlv(0x30, &spki_inner);
    let vk_from_spki = VerifyingKey::from_bytes(ALG_ML_DSA_65, &spki_der).expect("ML-DSA SPKI");
    assert_eq!(vk_from_spki, leaf65.verifying_key());

    // 2. Tampered leaf certificate signature byte must be rejected
    let mut tampered_leaf = leaf_cert.clone();
    let last = tampered_leaf.len() - 1;
    tampered_leaf[last] ^= 0xff;
    let mut bad_sig_jwk = jwk.clone();
    bad_sig_jwk.x5c = Some(vec![
        STANDARD.encode(&tampered_leaf),
        STANDARD.encode(&ca_cert),
    ]);
    assert!(
        Jwks::new(vec![bad_sig_jwk])
            .candidates(Some("x5c-pq"), ALG_ML_DSA_65)
            .is_empty(),
        "tampered ML-DSA x5c signature must fail closed"
    );

    // 3. Leaf cert signed with RFC 9881-forbidden NULL parameters must be rejected
    let null_param_leaf = mint_ml_dsa_cert(
        3,
        "PQ Root CA",
        "PQ Agent Leaf",
        "250101000000Z",
        "350101000000Z",
        OID_65,
        true,
        &leaf65.public_key_bytes(),
        OID_87,
        false,
        false,
        &ca87,
    );
    let mut null_jwk = jwk.clone();
    null_jwk.x5c = Some(vec![
        STANDARD.encode(&null_param_leaf),
        STANDARD.encode(&ca_cert),
    ]);
    assert!(
        Jwks::new(vec![null_jwk])
            .candidates(Some("x5c-pq"), ALG_ML_DSA_65)
            .is_empty(),
        "ML-DSA SPKI with NULL parameters must be rejected per RFC 9881"
    );

    // 4. Expired leaf cert must be rejected
    let expired_leaf = mint_ml_dsa_cert(
        4,
        "PQ Root CA",
        "PQ Agent Leaf",
        "200101000000Z",
        "210101000000Z",
        OID_65,
        false,
        &leaf65.public_key_bytes(),
        OID_87,
        false,
        false,
        &ca87,
    );
    let mut expired_jwk = jwk.clone();
    expired_jwk.x5c = Some(vec![
        STANDARD.encode(&expired_leaf),
        STANDARD.encode(&ca_cert),
    ]);
    assert!(
        Jwks::new(vec![expired_jwk])
            .candidates(Some("x5c-pq"), ALG_ML_DSA_65)
            .is_empty(),
        "expired ML-DSA leaf cert must be rejected"
    );

    // 5. Leaf cert holding a different ML-DSA-65 public key than JWK pub must be rejected
    let wrong_key_leaf = mint_ml_dsa_cert(
        5,
        "PQ Root CA",
        "PQ Agent Leaf",
        "250101000000Z",
        "350101000000Z",
        OID_65,
        false,
        &other65.public_key_bytes(),
        OID_87,
        false,
        false,
        &ca87,
    );
    let mut mismatch_jwk = jwk;
    mismatch_jwk.x5c = Some(vec![
        STANDARD.encode(&wrong_key_leaf),
        STANDARD.encode(&ca_cert),
    ]);
    assert!(
        Jwks::new(vec![mismatch_jwk])
            .candidates(Some("x5c-pq"), ALG_ML_DSA_65)
            .is_empty(),
        "x5c leaf public key mismatch must be rejected"
    );
}

#[cfg(not(feature = "crypto-aws-lc-rs"))]
#[test]
fn ring_only_build_fails_closed_on_ml_dsa_operations() {
    assert!(SigningKey::generate_ml_dsa_65().is_err());
    assert!(SigningKey::from_ml_dsa_seed(ALG_ML_DSA_65, Zeroizing::new([7u8; 32])).is_err());
    let vk = VerifyingKey::from_bytes(ALG_ML_DSA_65, &[0u8; ML_DSA_65_PUBLIC_KEY_LEN]).unwrap();
    assert!(
        vk.verify(ALG_ML_DSA_65, b"msg", &[0u8; ML_DSA_65_SIGNATURE_LEN])
            .is_err()
    );
}
