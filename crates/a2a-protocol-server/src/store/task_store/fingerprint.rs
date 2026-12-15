// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What a keyed send asked for, kept beside its idempotency key (X4-13).
//!
//! A key once bound only `(key, message id, task id)`: a send that reused a
//! key and a message id with another body, another task or another
//! configuration was answered with the first send's task as if it were a
//! retry, a silent wrong answer. The handler now passes a
//! [`RequestFingerprint`] of the send with the claim, a store that keeps it
//! ([`TaskStore::binds_request_content`](super::TaskStore::binds_request_content))
//! stores it with the key, and [`IdempotencyHolder::answer`] tells a retry
//! from a changed request the same way in every store.

use std::fmt;

use a2a_protocol_types::message::MessageId;

use super::{IdempotencyClaim, IdempotencyHolder};

/// A SHA-256 digest of what a keyed send asked for.
///
/// It covers the message's content, the ids it names, the message metadata
/// that says what is asked, and the send's configuration. What the handler
/// leaves out, and why, is in `handler::messaging::fingerprint`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct RequestFingerprint([u8; 32]);

impl RequestFingerprint {
    /// The length of a fingerprint in bytes.
    pub const LEN: usize = 32;

    /// A fingerprint of these bytes.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// A fingerprint read back from a store: `None` unless `bytes` is
    /// exactly [`LEN`](Self::LEN) long.
    #[must_use]
    pub fn from_slice(bytes: &[u8]) -> Option<Self> {
        <[u8; 32]>::try_from(bytes).ok().map(Self)
    }

    /// The fingerprint's bytes, as a store keeps them.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for RequestFingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RequestFingerprint(")?;
        for byte in &self.0[..8] {
            write!(f, "{byte:02x}")?;
        }
        f.write_str("…)")
    }
}

impl IdempotencyHolder {
    /// Whether a claim of the key this holds, by `message_id` for the request
    /// `fingerprint`, is the holder's retry.
    ///
    /// * Another message id: [`Conflict`](IdempotencyClaim::Conflict), as
    ///   before.
    /// * The same message id, and both sides fingerprinted, differently:
    ///   [`Changed`](IdempotencyClaim::Changed). The message id was reused
    ///   for a request that is not the one the key was claimed for.
    /// * Otherwise [`Replay`](IdempotencyClaim::Replay). That includes a key
    ///   claimed with no fingerprint (by a store or a release that kept none,
    ///   or through [`claim_idempotency_key`](crate::store::IdempotencyStore::claim_idempotency_key)),
    ///   or a claim that brings none: there is nothing to compare, and the
    ///   key's earlier contract (message identity) applies.
    #[must_use]
    pub fn answer(
        &self,
        message_id: &MessageId,
        fingerprint: Option<&RequestFingerprint>,
    ) -> IdempotencyClaim {
        if self.message_id != *message_id {
            return IdempotencyClaim::Conflict {
                held_by: self.message_id.clone(),
            };
        }
        match (self.fingerprint.as_ref(), fingerprint) {
            (Some(held), Some(asked)) if held != asked => IdempotencyClaim::Changed {
                held_by: self.message_id.clone(),
                task: self.task_id.clone(),
            },
            _ => IdempotencyClaim::Replay(self.task_id.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use a2a_protocol_types::task::TaskId;

    use super::*;

    const A: RequestFingerprint = RequestFingerprint::from_bytes([1; 32]);
    const B: RequestFingerprint = RequestFingerprint::from_bytes([2; 32]);

    fn held(fingerprint: Option<RequestFingerprint>) -> IdempotencyHolder {
        IdempotencyHolder::new(MessageId::new("m1"), TaskId::new("t1"))
            .with_fingerprint(fingerprint)
    }

    #[test]
    fn the_same_request_is_a_replay() {
        let replay = IdempotencyClaim::Replay(TaskId::new("t1"));
        assert_eq!(
            held(Some(A)).answer(&MessageId::new("m1"), Some(&A)),
            replay
        );
    }

    #[test]
    fn the_same_message_id_for_another_request_is_changed() {
        let changed = IdempotencyClaim::Changed {
            held_by: MessageId::new("m1"),
            task: TaskId::new("t1"),
        };
        assert_eq!(
            held(Some(A)).answer(&MessageId::new("m1"), Some(&B)),
            changed
        );
    }

    #[test]
    fn another_message_id_is_a_conflict_whatever_the_fingerprint() {
        let conflict = IdempotencyClaim::Conflict {
            held_by: MessageId::new("m1"),
        };
        assert_eq!(
            held(Some(A)).answer(&MessageId::new("m2"), Some(&A)),
            conflict
        );
        assert_eq!(held(None).answer(&MessageId::new("m2"), None), conflict);
    }

    #[test]
    fn a_side_with_no_fingerprint_compares_message_ids_only() {
        let replay = IdempotencyClaim::Replay(TaskId::new("t1"));
        assert_eq!(held(None).answer(&MessageId::new("m1"), Some(&A)), replay);
        assert_eq!(held(Some(A)).answer(&MessageId::new("m1"), None), replay);
    }

    #[test]
    fn a_fingerprint_reads_back_only_from_its_own_length() {
        assert_eq!(RequestFingerprint::from_slice(A.as_bytes()), Some(A));
        assert_eq!(RequestFingerprint::from_slice(&[1; 31]), None);
        assert_eq!(RequestFingerprint::from_slice(&[1; 33]), None);
    }
}
