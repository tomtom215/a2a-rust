// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Post-quantum ML-DSA tests for audit checkpoints, hash-chain verification,
//! streaming chain verification, content provenance, and CNSA 2.0 SHA-384
//! digest helpers.

#![cfg(any(feature = "audit", feature = "audit-ring"))]

#[cfg(feature = "crypto-aws-lc-rs")]
use a2a_protocol_extensions::audit::{
    AuditRecord, ChainVerifier, Checkpoint, MERKLE_CHECKPOINT_KIND, StreamHead, StreamSummary,
    TrustedKey, kind, merkle_root, replica_chain, verify_chain_for_with_policy,
    verify_chain_with_policy, verify_checkpoint, verify_checkpoint_with_policy,
    verify_logical_chains_with_policy, verify_logical_summaries_with_policy,
};
use a2a_protocol_extensions::audit::{
    CheckpointSigner, SigningAlg, digest_bytes_sha384, digest_of_sha384, digest_value_sha384,
};
use a2a_protocol_extensions::provenance::ContentSigner;
#[cfg(feature = "crypto-aws-lc-rs")]
use a2a_protocol_extensions::provenance::{
    mark_ai_generated, sign_content, verify_content, verify_content_with_policy,
};
#[cfg(feature = "crypto-aws-lc-rs")]
use a2a_protocol_types::SignaturePolicy;
#[cfg(feature = "crypto-aws-lc-rs")]
use a2a_protocol_types::message::Message;
#[cfg(feature = "crypto-aws-lc-rs")]
use a2a_protocol_types::signing::Jwks;

#[test]
fn sha384_digest_helpers_produce_cnsa20_prefixed_digests() {
    let raw = digest_bytes_sha384(b"hello post-quantum");
    assert!(raw.starts_with("sha384:"), "unexpected prefix: {raw}");
    assert_eq!(
        raw.len(),
        "sha384:".len() + 96,
        "SHA-384 is 48 bytes = 96 hex"
    );

    let val1 = digest_value_sha384(&serde_json::json!({"b": 1, "a": 2})).unwrap();
    let val2 = digest_value_sha384(&serde_json::json!({"a": 2, "b": 1})).unwrap();
    assert_eq!(val1, val2, "canonical JSON must hash identically");
    assert!(val1.starts_with("sha384:"));

    let typed = digest_of_sha384(&serde_json::json!({"a": 2, "b": 1})).unwrap();
    assert_eq!(typed, val1);
}

#[cfg(feature = "crypto-aws-lc-rs")]
#[test]
fn audit_checkpoint_ml_dsa_44_65_87_sign_verify_and_policy() {
    let cases = [
        (SigningAlg::MlDsa44, "ML-DSA-44", false),
        (SigningAlg::MlDsa65, "ML-DSA-65", false),
        (SigningAlg::MlDsa87, "ML-DSA-87", true),
    ];

    for (alg, jws_name, is_cnsa) in cases {
        assert_eq!(alg.jws_name(), jws_name);
        assert!(alg.is_post_quantum());

        let signer = CheckpointSigner::generate_ml_dsa(alg, "pq-cp-1").expect("generate");
        let trusted = vec![signer.public_key()];

        let mut cp = Checkpoint::new(
            "checkpoint",
            "acme",
            1,
            "sha256:abcdef",
            "2026-12-14T00:00:00.000Z",
        );
        signer.sign(&mut cp).expect("sign checkpoint");
        assert!(cp.is_signed());

        verify_checkpoint(&cp, &trusted).expect("default HybridOrClassical verifies");
        verify_checkpoint_with_policy(&cp, &trusted, SignaturePolicy::PostQuantumOnly)
            .expect("PostQuantumOnly accepts all ML-DSA variants");

        let cnsa = verify_checkpoint_with_policy(&cp, &trusted, SignaturePolicy::Cnsa20);
        if is_cnsa {
            assert!(cnsa.is_ok(), "CNSA 2.0 must accept ML-DSA-87 checkpoint");
        } else {
            assert!(cnsa.is_err(), "CNSA 2.0 must reject {jws_name} checkpoint");
        }

        // Tamper detection: mutating hash invalidates ML-DSA signature
        let mut tampered = cp.clone();
        tampered.hash = "sha256:000000".into();
        assert!(verify_checkpoint(&tampered, &trusted).is_err());

        // Algorithm confusion: wrapping key bytes under wrong SigningAlg must fail
        let wrong_alg = if alg == SigningAlg::MlDsa87 {
            SigningAlg::MlDsa65
        } else {
            SigningAlg::MlDsa87
        };
        let confused_key = vec![TrustedKey::new(
            "pq-cp-1",
            wrong_alg,
            signer.public_key().public_key,
        )];
        assert!(verify_checkpoint(&cp, &confused_key).is_err());
    }
}

#[cfg(feature = "crypto-aws-lc-rs")]
#[test]
fn audit_chain_and_streaming_verifier_enforce_signature_policy() {
    let mut r1 = AuditRecord::new("acme", kind::CALL);
    r1.seal(1, None, "2026-12-14T00:00:01.000Z".into()).unwrap();
    let mut r2 = AuditRecord::new("acme", kind::CALL);
    r2.seal(2, Some(r1.hash.clone()), "2026-12-14T00:00:02.000Z".into())
        .unwrap();

    // Classical Ed25519 checkpoint
    let ed_pkcs8 =
        ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
    let ed_signer =
        CheckpointSigner::from_pkcs8(SigningAlg::EdDsa, "ed-1", ed_pkcs8.as_ref()).unwrap();
    let mut ed_cp = Checkpoint::new(
        "checkpoint",
        "acme",
        2,
        r2.hash.clone(),
        "2026-12-14T00:00:02.000Z",
    );
    ed_signer.sign(&mut ed_cp).unwrap();

    // Classical passes HybridOrClassical but fails PostQuantumOnly
    let report_ok = verify_chain_with_policy(
        &[r1.clone(), r2.clone()],
        &[ed_cp.clone()],
        &[ed_signer.public_key()],
        SignaturePolicy::HybridOrClassical,
    );
    assert!(report_ok.is_intact());

    let report_pq_fail = verify_chain_for_with_policy(
        "acme",
        &[r1.clone(), r2.clone()],
        &[ed_cp.clone()],
        &[ed_signer.public_key()],
        SignaturePolicy::PostQuantumOnly,
    );
    assert!(!report_pq_fail.is_intact());

    let mut sv_fail = ChainVerifier::new(Some("acme"), vec![ed_cp], vec![ed_signer.public_key()])
        .with_signature_policy(SignaturePolicy::PostQuantumOnly);
    sv_fail.push(&r1);
    sv_fail.push(&r2);
    assert!(!sv_fail.finish().is_intact());

    // ML-DSA-87 checkpoint passes Cnsa20 in both batch and streaming verifiers
    let pq87_signer = CheckpointSigner::generate_ml_dsa_87("pq-87").unwrap();
    let mut pq_cp = Checkpoint::new(
        "checkpoint",
        "acme",
        2,
        r2.hash.clone(),
        "2026-12-14T00:00:02.000Z",
    );
    pq87_signer.sign(&mut pq_cp).unwrap();

    let batch_cnsa = verify_chain_for_with_policy(
        "acme",
        &[r1.clone(), r2.clone()],
        &[pq_cp.clone()],
        &[pq87_signer.public_key()],
        SignaturePolicy::Cnsa20,
    );
    assert!(batch_cnsa.is_intact(), "{batch_cnsa:?}");
    assert_eq!(batch_cnsa.checkpoints_verified, 1);

    let mut sv_cnsa = ChainVerifier::new(Some("acme"), vec![pq_cp], vec![pq87_signer.public_key()])
        .with_signature_policy(SignaturePolicy::Cnsa20);
    sv_cnsa.push(&r1);
    sv_cnsa.push(&r2);
    assert_eq!(sv_cnsa.finish(), batch_cnsa);
}

#[cfg(feature = "crypto-aws-lc-rs")]
#[test]
fn content_provenance_ml_dsa_44_65_87_and_signature_policy() {
    let signers = [
        (
            ContentSigner::generate_ml_dsa_44("c44").unwrap(),
            "ML-DSA-44",
            false,
        ),
        (
            ContentSigner::generate_ml_dsa_65("c65").unwrap(),
            "ML-DSA-65",
            false,
        ),
        (
            ContentSigner::generate_ml_dsa_87("c87").unwrap(),
            "ML-DSA-87",
            true,
        ),
    ];

    for (signer, expected_alg, is_cnsa) in signers {
        assert_eq!(signer.alg(), expected_alg);
        let jwk = signer.public_jwk();
        assert_eq!(jwk.kty, "AKP");
        assert_eq!(jwk.alg.as_deref(), Some(expected_alg));
        let jwks = Jwks::new(vec![jwk]);

        let mut msg = Message::agent_text("m1", "Post-quantum signed agent output.");
        mark_ai_generated(&mut msg, Some("pq-agent/1.0"));
        sign_content(&mut msg, &signer).expect("sign content");

        let prov = verify_content(&msg, &jwks).expect("verify content");
        assert!(prov.ai_generated);
        verify_content_with_policy(&msg, &jwks, SignaturePolicy::PostQuantumOnly)
            .expect("PostQuantumOnly accepts ML-DSA");

        let cnsa = verify_content_with_policy(&msg, &jwks, SignaturePolicy::Cnsa20);
        if is_cnsa {
            assert!(cnsa.is_ok(), "CNSA 2.0 must accept ML-DSA-87 provenance");
        } else {
            assert!(
                cnsa.is_err(),
                "CNSA 2.0 must reject {expected_alg} provenance"
            );
        }

        // Tamper detection
        let mut tampered = msg.clone();
        tampered
            .parts
            .push(a2a_protocol_types::Part::text("injected"));
        assert!(verify_content(&tampered, &jwks).is_err());
    }

    // Classical Ed25519 provenance rejected under PostQuantumOnly
    let ed_pkcs8 =
        ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
    let ed_signer = ContentSigner::ed25519("ed-c1", ed_pkcs8.as_ref()).unwrap();
    let ed_jwks = Jwks::new(vec![ed_signer.public_jwk()]);
    let mut msg = Message::agent_text("m2", "Classical output.");
    sign_content(&mut msg, &ed_signer).unwrap();
    assert!(verify_content(&msg, &ed_jwks).is_ok());
    assert!(verify_content_with_policy(&msg, &ed_jwks, SignaturePolicy::PostQuantumOnly).is_err());
}

#[cfg(feature = "crypto-aws-lc-rs")]
#[test]
fn sharded_merkle_checkpoints_and_pkcs8_enforce_signature_policy() {
    // 1. CheckpointSigner::from_pkcs8 for ML-DSA-65 and ML-DSA-87 round-trip
    use aws_lc_rs::signature::KeyPair as _;
    let kp87 = aws_lc_rs::signature::PqdsaKeyPair::from_seed(
        &aws_lc_rs::signature::ML_DSA_87_SIGNING,
        &[0x87u8; 32],
    )
    .unwrap();
    let pkcs8_87 = kp87.to_pkcs8v1().unwrap();
    let pq87_signer =
        CheckpointSigner::from_pkcs8(SigningAlg::MlDsa87, "pq-pkcs8-87", pkcs8_87.as_ref())
            .expect("from_pkcs8 ML-DSA-87");
    assert_eq!(
        pq87_signer.public_key().public_key,
        kp87.public_key().as_ref()
    );

    let ed_pkcs8 =
        ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
    let ed_signer =
        CheckpointSigner::from_pkcs8(SigningAlg::EdDsa, "ed-merkle", ed_pkcs8.as_ref()).unwrap();

    // 2. Build a 2-shard logical chain with an anchor on shard-1 and Merkle checkpoint
    let shard1 = replica_chain("acme", "pod-1").unwrap();
    let shard2 = replica_chain("acme", "pod-2").unwrap();

    let mut s1_r1 = AuditRecord::new(&shard1, kind::CALL);
    s1_r1
        .seal(1, None, "2026-12-14T00:00:01.000Z".into())
        .unwrap();
    let mut s1_r2 = AuditRecord::new(&shard1, kind::CALL);
    s1_r2
        .seal(
            2,
            Some(s1_r1.hash.clone()),
            "2026-12-14T00:00:02.000Z".into(),
        )
        .unwrap();
    let mut s2_r1 = AuditRecord::new(&shard2, kind::CALL);
    s2_r1
        .seal(1, None, "2026-12-14T00:00:01.500Z".into())
        .unwrap();

    // Classical Merkle checkpoint covering both shards
    let heads = vec![
        StreamHead::new(&shard1, 2, &s1_r2.hash),
        StreamHead::new(&shard2, 1, &s2_r1.hash),
    ];
    let mut ed_merkle = Checkpoint::new(
        MERKLE_CHECKPOINT_KIND,
        "acme",
        3,
        merkle_root(&heads),
        "2026-12-14T00:00:03.000Z",
    )
    .with_leaves(heads.clone());
    ed_signer.sign(&mut ed_merkle).unwrap();

    // Classical Merkle passes HybridOrClassical, MUST FAIL PostQuantumOnly
    let keys = vec![ed_signer.public_key(), pq87_signer.public_key()];
    let streams: &[(&[AuditRecord], &[Checkpoint])] = &[
        (&[s1_r1.clone(), s1_r2.clone()][..], &[][..]),
        (&[s2_r1.clone()][..], &[][..]),
    ];
    assert!(
        verify_logical_chains_with_policy(
            "acme",
            streams,
            std::slice::from_ref(&ed_merkle),
            &keys,
            SignaturePolicy::HybridOrClassical,
        )
        .is_intact()
    );
    let pq_reject = verify_logical_chains_with_policy(
        "acme",
        streams,
        std::slice::from_ref(&ed_merkle),
        &keys,
        SignaturePolicy::PostQuantumOnly,
    );
    assert!(
        !pq_reject.is_intact(),
        "PostQuantumOnly must reject classical EdDSA Merkle checkpoint"
    );

    // Streaming summary verifier must also reject classical Merkle under PostQuantumOnly
    let mut sv1 = ChainVerifier::new(Some(&shard1), vec![], keys.clone())
        .with_signature_policy(SignaturePolicy::PostQuantumOnly)
        .watch_seqs([2]);
    sv1.push(&s1_r1);
    sv1.push(&s1_r2);
    let h1 = sv1.captured_hashes().clone();
    let sum1 = StreamSummary::new(sv1.finish(), Some(heads[0].clone()), h1, vec![]);

    let mut sv2 = ChainVerifier::new(Some(&shard2), vec![], keys.clone())
        .with_signature_policy(SignaturePolicy::PostQuantumOnly)
        .watch_seqs([1]);
    sv2.push(&s2_r1);
    let h2 = sv2.captured_hashes().clone();
    let sum2 = StreamSummary::new(sv2.finish(), Some(heads[1].clone()), h2, vec![]);

    assert!(
        !verify_logical_summaries_with_policy(
            "acme",
            &[sum1.clone(), sum2.clone()],
            std::slice::from_ref(&ed_merkle),
            &keys,
            SignaturePolicy::PostQuantumOnly,
        )
        .is_intact(),
        "verify_logical_summaries_with_policy must reject classical Merkle under PostQuantumOnly"
    );

    // ML-DSA-87 Merkle checkpoint passes Cnsa20 in both batch and summary verifiers
    let mut pq_merkle = Checkpoint::new(
        MERKLE_CHECKPOINT_KIND,
        "acme",
        3,
        merkle_root(&heads),
        "2026-12-14T00:00:03.000Z",
    )
    .with_leaves(heads);
    pq87_signer.sign(&mut pq_merkle).unwrap();

    let batch_ok = verify_logical_chains_with_policy(
        "acme",
        streams,
        std::slice::from_ref(&pq_merkle),
        &keys,
        SignaturePolicy::Cnsa20,
    );
    assert!(batch_ok.is_intact(), "{batch_ok:?}");
    assert_eq!(batch_ok.merkle_checkpoints_verified, 1);

    let summary_ok = verify_logical_summaries_with_policy(
        "acme",
        &[sum1, sum2],
        std::slice::from_ref(&pq_merkle),
        &keys,
        SignaturePolicy::Cnsa20,
    );
    assert!(summary_ok.is_intact(), "{summary_ok:?}");
    assert_eq!(summary_ok.merkle_checkpoints_verified, 1);
}

#[cfg(not(feature = "crypto-aws-lc-rs"))]
#[test]
fn ring_only_build_fails_closed_for_ml_dsa_extensions() {
    assert!(CheckpointSigner::generate_ml_dsa_65("k").is_err());
    assert!(CheckpointSigner::from_ml_dsa_seed(SigningAlg::MlDsa65, "k", &[1u8; 32]).is_err());
    assert!(ContentSigner::generate_ml_dsa_65("k").is_err());
    assert!(ContentSigner::ml_dsa_65("k", &[1u8; 32]).is_err());
}
