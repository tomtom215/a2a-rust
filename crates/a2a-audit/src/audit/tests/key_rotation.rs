// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Rotating the checkpoint key: a chain signed under the old key and then the
//! new one still verifies, given the old public key.

use std::sync::Arc;

use a2a_protocol_extensions::audit::{CheckpointSigner, SigningAlg};
use ring::rand::SystemRandom;
use ring::signature::Ed25519KeyPair;

use super::rec;
use crate::audit::{AuditLog, InMemoryAuditStore};

fn signer(kid: &str) -> CheckpointSigner {
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    CheckpointSigner::from_pkcs8(SigningAlg::EdDsa, kid, pkcs8.as_ref()).unwrap()
}

#[tokio::test]
async fn a_rotated_checkpoint_key_keeps_the_older_checkpoints_verifiable() {
    let store = Arc::new(InMemoryAuditStore::new());
    let old = signer("audit-2026-10");
    let old_key = old.public_key();
    let before = AuditLog::new(store.clone()).with_signer(old, 0);
    before.append(rec("acme", "t1")).await.unwrap();
    before.checkpoint("acme").await.unwrap();

    // The process restarts with the new key.
    let after = AuditLog::new(store.clone()).with_signer(signer("audit-2026-11"), 0);
    after.append(rec("acme", "t2")).await.unwrap();
    after.checkpoint("acme").await.unwrap();
    let unaware = after.verify("acme").await.unwrap();
    assert!(
        !unaware.is_intact(),
        "a checkpoint under a key the log was not given is not verified"
    );

    let after = after.with_retired_key(old_key);
    let report = after.verify("acme").await.unwrap();
    assert!(report.is_intact(), "{:?}", report.failure);
    assert_eq!(report.records, 2);
    let kids: Vec<String> = after.trusted_keys().into_iter().map(|k| k.kid).collect();
    assert_eq!(kids, ["audit-2026-11", "audit-2026-10"]);
}

#[cfg(feature = "crypto-aws-lc-rs")]
#[tokio::test]
async fn kms_key_provider_live_rotation_verifies_post_quantum_audit_checkpoints() {
    use a2a_protocol_extensions::audit::SignaturePolicy;
    use a2a_protocol_types::signing::{
        Jwk, Jwks, JwsSigner, KeyProvider, LocalJwsSigner, SignerFuture,
    };
    use std::sync::Mutex;

    struct LiveKmsProvider {
        active: Mutex<Arc<dyn JwsSigner>>,
        jwks: Mutex<Vec<Jwk>>,
    }

    impl LiveKmsProvider {
        fn new(initial: LocalJwsSigner) -> Self {
            let jwk = initial.public_jwk().expect("public jwk");
            Self {
                active: Mutex::new(Arc::new(initial)),
                jwks: Mutex::new(vec![jwk]),
            }
        }

        fn rotate(&self, next: LocalJwsSigner) {
            self.jwks
                .lock()
                .unwrap()
                .push(next.public_jwk().expect("public jwk"));
            *self.active.lock().unwrap() = Arc::new(next);
        }
    }

    impl KeyProvider for LiveKmsProvider {
        fn active_signer(&self) -> SignerFuture<'_, Arc<dyn JwsSigner>> {
            let s = Arc::clone(&*self.active.lock().unwrap());
            Box::pin(async move { Ok(s) })
        }

        fn public_jwks(&self) -> SignerFuture<'_, Jwks> {
            let keys = self.jwks.lock().unwrap().clone();
            Box::pin(async move { Ok(Jwks::new(keys)) })
        }
    }

    let store = Arc::new(InMemoryAuditStore::new());
    let provider = Arc::new(LiveKmsProvider::new(
        LocalJwsSigner::generate_ml_dsa_65("kms-pq-audit-v1").unwrap(),
    ));
    let log = AuditLog::new(store)
        .with_key_provider(Arc::clone(&provider) as Arc<dyn KeyProvider>, 0)
        .with_signature_policy(SignaturePolicy::PostQuantumOnly);

    log.append(rec("pq-tenant", "t1")).await.unwrap();
    log.checkpoint("pq-tenant").await.unwrap();

    // Rotate live in KMS from ML-DSA-65 to ML-DSA-87 without restarting AuditLog.
    provider.rotate(LocalJwsSigner::generate_ml_dsa_87("kms-pq-audit-v2").unwrap());
    log.append(rec("pq-tenant", "t2")).await.unwrap();
    log.checkpoint("pq-tenant").await.unwrap();

    let report = log.verify("pq-tenant").await.unwrap();
    assert!(report.is_intact(), "{:?}", report.failure);
    assert_eq!(report.records, 2);
}
