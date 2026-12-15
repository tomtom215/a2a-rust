// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Fuzzing entry points for audit WAL codec and sealed audit privacy.

#![allow(missing_docs)]

use a2a_protocol_extensions::audit::AuditRecord;

#[must_use]
pub fn wal_encode_plain_line(
    record: &AuditRecord,
    dead_letter: Option<(&str, u32)>,
) -> Option<Vec<u8>> {
    crate::audit::wal::codec::encode_plain_line(record, dead_letter).ok()
}

#[must_use]
pub fn wal_decode_plain_line(line: &[u8], line_idx: usize) -> Option<AuditRecord> {
    crate::audit::wal::codec::decode_plain_line(line, line_idx)
}

#[must_use]
pub fn wal_decode_plain_dead_letter(line: &[u8]) -> Option<String> {
    crate::audit::wal::codec::decode_plain_dead_letter(line).map(|dl| dl.reason)
}

#[cfg(feature = "encryption")]
mod encrypted_fuzz {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::{Arc, OnceLock};
    use std::task::{Context, Poll, Waker};

    use a2a_protocol_extensions::audit::{Actor, AuditRecord, digest_value};
    use a2a_protocol_server::store::encrypted::{AeadCipher, Aes256GcmCipher};

    use crate::audit::{AuditLog, AuditPrivacy, AuditStore, InMemoryAuditStore, SubjectKey};

    const KEY: [u8; 32] = [0x5a; 32];
    const HMAC_KEY: [u8; 32] = [0x3c; 32];

    fn block_on<F: Future>(future: F) -> F::Output {
        let mut future = Box::pin(future);
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        loop {
            if let Poll::Ready(out) = Pin::as_mut(&mut future).poll(&mut cx) {
                return out;
            }
        }
    }

    fn ring() -> Option<&'static Arc<dyn AeadCipher>> {
        static RING: OnceLock<Option<Arc<dyn AeadCipher>>> = OnceLock::new();
        RING.get_or_init(|| {
            let cipher = Aes256GcmCipher::new("k", KEY).ok()?;
            Some(cipher.into_arc())
        })
        .as_ref()
    }

    #[derive(Debug)]
    pub struct AuditFixture {
        pub record: AuditRecord,
        pub keys: Vec<SubjectKey>,
        pub content: serde_json::Value,
    }

    fn log(store: Arc<InMemoryAuditStore>) -> Option<AuditLog> {
        let kek = ring()?.clone();
        let privacy = AuditPrivacy::new(kek, "h1", HMAC_KEY).ok()?;
        AuditLog::new(store).with_privacy(privacy).ok()
    }

    #[must_use]
    pub fn audit_fixture() -> Option<&'static AuditFixture> {
        static FIXTURE: OnceLock<Option<AuditFixture>> = OnceLock::new();
        FIXTURE
            .get_or_init(|| {
                let store = Arc::new(InMemoryAuditStore::new());
                let log = log(Arc::clone(&store))?;
                let content = serde_json::json!({"text": "fuzz"});
                let mut record = AuditRecord::new("fuzz", "call");
                record.actor = Some(Actor::new("alice", None));
                record.detail.insert("requestedBy".into(), "bob".into());
                record.detail.insert("reason".into(), "why".into());
                record
                    .detail
                    .insert("actors".into(), serde_json::json!(["agent", "alice"]));
                record
                    .digests
                    .insert("message".into(), digest_value(&content).ok()?);
                let record = block_on(log.append(record)).ok()?;
                let keys = block_on(store.subject_keys("fuzz")).ok()?;
                Some(AuditFixture {
                    record,
                    keys,
                    content,
                })
            })
            .as_ref()
    }

    #[must_use]
    pub fn audit_reveal(
        keys: &[SubjectKey],
        record: &AuditRecord,
    ) -> Option<(AuditRecord, Vec<String>)> {
        let store = Arc::new(InMemoryAuditStore::new());
        for key in keys {
            block_on(store.put_subject_key(&record.chain, key)).ok()?;
        }
        let revealed = block_on(log(store)?.reveal(record)).ok()?;
        Some((revealed.record, revealed.erased))
    }

    #[must_use]
    pub fn audit_digest_matches(
        record: &AuditRecord,
        name: &str,
        content: &serde_json::Value,
    ) -> Option<bool> {
        let store = Arc::new(InMemoryAuditStore::new());
        log(store)?.digest_matches(record, name, content).ok()
    }

    #[must_use]
    pub fn wal_encode_encrypted_line(
        record: &AuditRecord,
        dead_letter: Option<(&str, u32)>,
    ) -> Option<Vec<u8>> {
        let cipher = ring()?;
        block_on(crate::audit::wal::codec::encode_encrypted_line(
            record,
            &**cipher,
            dead_letter,
        ))
        .ok()
    }

    #[must_use]
    pub fn wal_decode_encrypted_line(line: &[u8], line_idx: usize) -> Option<AuditRecord> {
        let cipher = ring()?;
        block_on(crate::audit::wal::codec::decode_encrypted_line(
            line, line_idx, &**cipher,
        ))
    }

    #[must_use]
    pub fn wal_decode_encrypted_dead_letter(line: &[u8]) -> Option<String> {
        let cipher = ring()?;
        block_on(crate::audit::wal::codec::decode_encrypted_dead_letter(
            line, &**cipher,
        ))
        .map(|dl| dl.reason)
    }
}

#[cfg(feature = "encryption")]
pub use encrypted_fuzz::{
    AuditFixture, audit_digest_matches, audit_fixture, audit_reveal,
    wal_decode_encrypted_dead_letter, wal_decode_encrypted_line, wal_encode_encrypted_line,
};

#[cfg(all(test, feature = "encryption"))]
mod tests {
    use super::*;

    #[test]
    fn forwards_the_audit_log() {
        let fx = audit_fixture().expect("fixture");
        let (record, erased) = audit_reveal(&fx.keys, &fx.record).expect("reveals");
        assert_eq!(erased, Vec::<String>::new());
        assert_eq!(record.actor.expect("actor").subject, "alice");
        assert_eq!(
            record.detail["actors"],
            serde_json::json!(["agent", "alice"])
        );
        let (_, erased) = audit_reveal(&[], &fx.record).expect("reveals");
        assert_eq!(erased.len(), 5, "{erased:?}");
        let mut altered = fx.record.clone();
        altered.seq += 1;
        assert!(audit_reveal(&fx.keys, &altered).is_none());
        assert_eq!(
            audit_digest_matches(&fx.record, "message", &fx.content),
            Some(true)
        );
        assert_eq!(
            audit_digest_matches(&fx.record, "message", &serde_json::json!(1)),
            Some(false)
        );
    }

    #[test]
    fn forwards_audit_wal_codec() {
        let fx = audit_fixture().expect("fixture");
        let plain = wal_encode_plain_line(&fx.record, None).expect("plain encode");
        assert!(wal_decode_plain_line(plain.trim_ascii(), 0).is_some());
        let plain_dl = wal_encode_plain_line(&fx.record, Some(("err", 2))).expect("dl encode");
        assert_eq!(
            wal_decode_plain_dead_letter(plain_dl.trim_ascii()).as_deref(),
            Some("err")
        );

        let enc = wal_encode_encrypted_line(&fx.record, None).expect("enc encode");
        assert!(wal_decode_encrypted_line(enc.trim_ascii(), 0).is_some());
        let enc_dl =
            wal_encode_encrypted_line(&fx.record, Some(("secret-err", 3))).expect("enc dl");
        assert_eq!(
            wal_decode_encrypted_dead_letter(enc_dl.trim_ascii()).as_deref(),
            Some("secret-err")
        );
    }
}
