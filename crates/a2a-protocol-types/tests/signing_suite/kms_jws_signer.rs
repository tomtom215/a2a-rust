// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Tests for asynchronous KMS/HSM [`JwsSigner`], [`KeyProvider`], and async
//! Agent Card signing (classical and post-quantum RFC 9964 ML-DSA).

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use a2a_protocol_types::SignaturePolicy;
use a2a_protocol_types::agent_card::{AgentCard, AgentInterface, AgentSkill};
use a2a_protocol_types::error::A2aError;
use a2a_protocol_types::signing::{
    Jwk, Jwks, JwsSigner, KeyProvider, LocalJwsSigner, SignerFuture, SigningKey, StaticKeyProvider,
    VerifyingKey, sign_card_async, sign_card_with_jku_async, sign_card_with_provider,
    sign_jws_compact_async, verify_card_with_jwks_and_policy,
};
#[cfg(feature = "crypto-aws-lc-rs")]
use a2a_protocol_types::signing::{
    sign_agent_card_dual_async, sign_agent_card_dual_with_jku_async,
};

/// Polls an async future to completion without pulling in a runtime dev-dep,
/// exercising real `Poll::Pending -> Poll::Ready` state transitions.
fn block_on<F: Future>(fut: F) -> F::Output {
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    let mut fut = Box::pin(fut);
    loop {
        if let Poll::Ready(val) = fut.as_mut().poll(&mut cx) {
            return val;
        }
    }
}

/// Future that yields `Poll::Pending` once before returning `value`, proving
/// async KMS state machines survive real suspension points.
struct YieldOnce<T>(Option<T>);

impl<T: Unpin> Future for YieldOnce<T> {
    type Output = T;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if let Some(val) = self.0.take() {
            cx.waker().wake_by_ref();
            Poll::Ready(val)
        } else {
            Poll::Pending
        }
    }
}

struct AsyncPendingOnce<T> {
    yielded: bool,
    value: Option<T>,
}

impl<T: Unpin> AsyncPendingOnce<T> {
    fn new(value: T) -> Self {
        Self {
            yielded: false,
            value: Some(value),
        }
    }
}

impl<T: Unpin> Future for AsyncPendingOnce<T> {
    type Output = T;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if !self.yielded {
            self.yielded = true;
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        Poll::Ready(self.value.take().expect("polled after Ready"))
    }
}

/// Simulates a remote KMS/HSM signer whose private key stays remote and whose
/// synchronous `verifying_key()` returns `None`.
struct MockRemoteKmsSigner {
    kid: String,
    key: SigningKey,
    calls: AtomicUsize,
}

impl MockRemoteKmsSigner {
    fn new(kid: &str, key: SigningKey) -> Self {
        Self {
            kid: kid.to_owned(),
            key,
            calls: AtomicUsize::new(0),
        }
    }

    fn kms_public_jwk(&self) -> Jwk {
        self.key.to_public_jwk(Some(&self.kid))
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl JwsSigner for MockRemoteKmsSigner {
    fn alg(&self) -> &str {
        self.key.alg()
    }

    fn kid(&self) -> &str {
        &self.kid
    }

    fn sign<'a>(&'a self, signing_input: &'a [u8]) -> SignerFuture<'a, Vec<u8>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let result = self.key.sign_raw(signing_input);
        Box::pin(AsyncPendingOnce::new(result))
    }
}

/// Simulates a KMS `KeyProvider` that rotates its active key while keeping
/// retired public keys in `public_jwks()`.
struct RotatingKmsProvider {
    active: Mutex<Arc<MockRemoteKmsSigner>>,
    all_jwks: Mutex<Vec<Jwk>>,
}

impl RotatingKmsProvider {
    fn new(initial: Arc<MockRemoteKmsSigner>) -> Self {
        let jwk = initial.kms_public_jwk();
        Self {
            active: Mutex::new(initial),
            all_jwks: Mutex::new(vec![jwk]),
        }
    }

    fn rotate(&self, next: Arc<MockRemoteKmsSigner>) {
        self.all_jwks.lock().unwrap().push(next.kms_public_jwk());
        *self.active.lock().unwrap() = next;
    }
}

impl KeyProvider for RotatingKmsProvider {
    fn active_signer(&self) -> SignerFuture<'_, Arc<dyn JwsSigner>> {
        let active: Arc<MockRemoteKmsSigner> = Arc::clone(&self.active.lock().unwrap());
        let active: Arc<dyn JwsSigner> = active;
        Box::pin(AsyncPendingOnce::new(Ok(active)))
    }

    fn public_jwks(&self) -> SignerFuture<'_, Jwks> {
        let keys = self.all_jwks.lock().unwrap().clone();
        Box::pin(AsyncPendingOnce::new(Ok(Jwks::new(keys))))
    }
}

struct MisconfiguredKmsSigner {
    alg: &'static str,
    kid: &'static str,
    response: Result<Vec<u8>, &'static str>,
    calls: AtomicUsize,
}

impl JwsSigner for MisconfiguredKmsSigner {
    fn alg(&self) -> &str {
        self.alg
    }

    fn kid(&self) -> &str {
        self.kid
    }

    fn sign<'a>(&'a self, _signing_input: &'a [u8]) -> SignerFuture<'a, Vec<u8>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let res = match &self.response {
            Ok(bytes) => Ok(bytes.clone()),
            Err(msg) => Err(A2aError::internal(*msg)),
        };
        Box::pin(YieldOnce(Some(res)))
    }
}

fn sample_card() -> AgentCard {
    AgentCard::new(
        "kms-agent",
        "1.0.0",
        AgentInterface::jsonrpc("https://kms-agent.example/rpc"),
    )
    .with_description("KMS-signed test agent")
    .with_skill(AgentSkill::new("s1", "Skill", "Does work").with_tags(["kms"]))
}

#[test]
fn remote_kms_classical_and_local_signers_verify_agent_cards() {
    let ed_kms = MockRemoteKmsSigner::new("kms-ed-1", SigningKey::generate_ed25519().unwrap());
    let es384_local = LocalJwsSigner::generate_es384("local-es384-1").unwrap();
    assert!(ed_kms.verifying_key().is_none());
    assert!(matches!(
        es384_local.verifying_key(),
        Some(VerifyingKey::Es384(_))
    ));
    let dbg = format!("{es384_local:?}");
    assert!(dbg.contains("<redacted>"), "{dbg}");

    let mut card = sample_card();
    block_on(card.sign_async(&ed_kms)).unwrap();
    assert_eq!(ed_kms.calls(), 1);
    let jwks = Jwks::new(vec![ed_kms.kms_public_jwk()]);
    verify_card_with_jwks_and_policy(&card, &jwks, SignaturePolicy::HybridOrClassical).unwrap();

    let sig_with_jku = block_on(sign_card_with_jku_async(
        &sample_card(),
        &es384_local,
        "https://kms-agent.example/.well-known/jwks.json",
    ))
    .unwrap();
    let mut card2 = sample_card();
    card2.signatures = Some(vec![sig_with_jku]);
    let provider = StaticKeyProvider::new(Arc::new(es384_local));
    let jwks2 = block_on(provider.public_jwks()).unwrap();
    verify_card_with_jwks_and_policy(&card2, &jwks2, SignaturePolicy::HybridOrClassical).unwrap();

    let compact = block_on(sign_jws_compact_async(&ed_kms, b"hello-kms", Some("JWT"))).unwrap();
    assert_eq!(compact.split('.').count(), 3);
}

#[test]
fn remote_kms_classical_live_key_rotation() {
    let v1 = Arc::new(MockRemoteKmsSigner::new(
        "kms-ed-v1",
        SigningKey::generate_ed25519().unwrap(),
    ));
    let v2 = Arc::new(MockRemoteKmsSigner::new(
        "kms-es384-v2",
        SigningKey::generate_es384().unwrap(),
    ));

    let provider = RotatingKmsProvider::new(Arc::clone(&v1));
    let mut card_v1 = sample_card();
    card_v1.signatures = Some(vec![
        block_on(sign_card_with_provider(&card_v1, &provider, None)).unwrap(),
    ]);

    provider.rotate(Arc::clone(&v2));
    let mut card_v2 = sample_card();
    card_v2.signatures = Some(vec![
        block_on(sign_card_with_provider(&card_v2, &provider, None)).unwrap(),
    ]);

    let rotated_jwks = block_on(provider.public_jwks()).unwrap();
    assert_eq!(rotated_jwks.keys.len(), 2);
    verify_card_with_jwks_and_policy(&card_v1, &rotated_jwks, SignaturePolicy::HybridOrClassical)
        .unwrap();
    verify_card_with_jwks_and_policy(&card_v2, &rotated_jwks, SignaturePolicy::HybridOrClassical)
        .unwrap();
}

#[cfg(feature = "crypto-aws-lc-rs")]
#[test]
fn remote_kms_ml_dsa_dual_signing_and_live_key_rotation() {
    let pq_v1 = Arc::new(MockRemoteKmsSigner::new(
        "kms-mldsa65-v1",
        SigningKey::generate_ml_dsa_65().unwrap(),
    ));
    let pq_v2 = Arc::new(MockRemoteKmsSigner::new(
        "kms-mldsa87-v2",
        SigningKey::generate_ml_dsa_87().unwrap(),
    ));
    let classical = Arc::new(MockRemoteKmsSigner::new(
        "kms-ed25519-1",
        SigningKey::generate_ed25519().unwrap(),
    ));

    // Dual async signing (PQ ML-DSA-65 + classical EdDSA).
    let mut dual_card = sample_card();
    block_on(dual_card.sign_dual_async(&pq_v1, &classical)).unwrap();
    let jwks = Jwks::new(vec![pq_v1.kms_public_jwk(), classical.kms_public_jwk()]);
    verify_card_with_jwks_and_policy(&dual_card, &jwks, SignaturePolicy::PostQuantumOnly).unwrap();
    verify_card_with_jwks_and_policy(&dual_card, &jwks, SignaturePolicy::HybridOrClassical)
        .unwrap();

    // Dual with jku + invalid pairing checks.
    let dual_jku = block_on(sign_agent_card_dual_with_jku_async(
        &sample_card(),
        &pq_v2,
        &classical,
        "https://kms-agent.example/jwks.json",
    ))
    .unwrap();
    assert_eq!(dual_jku.len(), 2);
    assert!(
        block_on(sign_agent_card_dual_async(
            &sample_card(),
            &classical,
            &classical
        ))
        .is_err()
    );
    assert!(block_on(sign_agent_card_dual_async(&sample_card(), &pq_v1, &pq_v2)).is_err());

    // Live rotation via KeyProvider: both pre-rotation and post-rotation cards verify.
    let provider = RotatingKmsProvider::new(Arc::clone(&pq_v1));
    let mut card_v1 = sample_card();
    card_v1.signatures = Some(vec![
        block_on(sign_card_with_provider(&card_v1, &provider, None)).unwrap(),
    ]);

    provider.rotate(Arc::clone(&pq_v2));
    let mut card_v2 = sample_card();
    card_v2.signatures = Some(vec![
        block_on(sign_card_with_provider(&card_v2, &provider, None)).unwrap(),
    ]);

    let rotated_jwks = block_on(provider.public_jwks()).unwrap();
    assert_eq!(rotated_jwks.keys.len(), 2);
    verify_card_with_jwks_and_policy(&card_v1, &rotated_jwks, SignaturePolicy::PostQuantumOnly)
        .unwrap();
    verify_card_with_jwks_and_policy(&card_v2, &rotated_jwks, SignaturePolicy::PostQuantumOnly)
        .unwrap();
}

#[test]
fn misconfigured_or_failing_kms_signers_fail_closed() {
    // 1. Unsupported algorithm is rejected BEFORE calling the remote KMS.
    let bad_alg = MisconfiguredKmsSigner {
        alg: "HS256",
        kid: "k1",
        response: Ok(vec![0u8; 64]),
        calls: AtomicUsize::new(0),
    };
    let err = block_on(sign_card_async(&sample_card(), &bad_alg)).unwrap_err();
    assert!(err.message.contains("unsupported JWS signing algorithm"));
    assert_eq!(bad_alg.calls.load(Ordering::SeqCst), 0);

    // 2. Blank kid is rejected BEFORE calling the remote KMS.
    let blank_kid = MisconfiguredKmsSigner {
        alg: "EdDSA",
        kid: "   ",
        response: Ok(vec![0u8; 64]),
        calls: AtomicUsize::new(0),
    };
    let err = block_on(sign_card_async(&sample_card(), &blank_kid)).unwrap_err();
    assert!(err.message.contains("key_id"));
    assert_eq!(blank_kid.calls.load(Ordering::SeqCst), 0);

    // 3. ASN.1 DER ECDSA output (70 bytes instead of RFC 7515 64-byte P1363) is rejected.
    let der_ecdsa = MisconfiguredKmsSigner {
        alg: "ES256",
        kid: "kms-p256",
        response: Ok(vec![0x30; 70]),
        calls: AtomicUsize::new(0),
    };
    let err = block_on(sign_card_async(&sample_card(), &der_ecdsa)).unwrap_err();
    assert!(err.message.contains("expected 64"));

    // 4. Truncated ML-DSA-65 signature is rejected.
    let short_pq = MisconfiguredKmsSigner {
        alg: "ML-DSA-65",
        kid: "kms-pq",
        response: Ok(vec![0u8; 100]),
        calls: AtomicUsize::new(0),
    };
    let err = block_on(sign_card_async(&sample_card(), &short_pq)).unwrap_err();
    assert!(err.message.contains("expected 3309"));

    // 5. Remote KMS error propagates cleanly.
    let failing = MisconfiguredKmsSigner {
        alg: "EdDSA",
        kid: "kms-err",
        response: Err("KMS ThrottlingException"),
        calls: AtomicUsize::new(0),
    };
    let err = block_on(sign_card_async(&sample_card(), &failing)).unwrap_err();
    assert!(err.message.contains("KMS ThrottlingException"));
}
