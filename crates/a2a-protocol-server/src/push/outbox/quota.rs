// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A hard bound on what one tenant's deliveries hold in the outbox (X4-4).
//!
//! Each tenant's rows, waiting, claimed or reserved, may hold at most
//! [`OutboxQuota::rows`] rows and [`OutboxQuota::bytes`] bytes of stored event
//! bodies, and a delivery that ends a turn may use a further headroom of its
//! own ([`OutboxQuota::ending_rows`], [`OutboxQuota::ending_bytes`]), so a
//! tenant whose ordinary deliveries filled its quota can still record its
//! tasks' endings. A store reads a tenant's use from its rows, in the
//! transaction that records, under a lock that keeps two recorders of one
//! tenant from both reading room for one row: nothing is counted apart from
//! the rows, so nothing drifts from them or needs recovering after a crash.
//!
//! A recording that does not fit is refused whole, nothing of it written, with
//! an error [`is_outbox_full`] recognizes. It is never dropped: under
//! [`Profile::DurableProduction`](crate::profile::Profile::DurableProduction)
//! the task waits, trying again with backoff, until rows are delivered or
//! expire ([`push_outbox_max_age`](crate::handler::HandlerLimits::push_outbox_max_age))
//! and make room. A recording made while the tenant holds nothing is admitted
//! whatever its size, so an event larger than the quota waits for the
//! tenant's backlog to drain rather than forever; the bound is then exceeded
//! by that one recording.

use a2a_protocol_types::error::A2aError;

/// The `ErrorInfo` `reason` of a recording refused for its tenant's quota.
pub const OUTBOX_FULL_REASON: &str = "PUSH_OUTBOX_FULL";

/// Per-tenant bounds of a push outbox; see the module documentation.
///
/// The default holds 100 000 rows and 256 MiB per tenant, with 10 000 rows and
/// 32 MiB more for endings: a size chosen to bound a runaway tenant, not
/// measured against a workload. Set it to what one tenant may hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct OutboxQuota {
    /// Rows a tenant may hold.
    pub rows: u64,
    /// Bytes of stored event bodies a tenant may hold.
    pub bytes: u64,
    /// Rows more, for deliveries that end a turn.
    pub ending_rows: u64,
    /// Bytes more, for deliveries that end a turn.
    pub ending_bytes: u64,
}

impl Default for OutboxQuota {
    fn default() -> Self {
        Self::new(100_000, 256 << 20).with_ending_headroom(10_000, 32 << 20)
    }
}

impl OutboxQuota {
    /// `rows` and `bytes` per tenant, with no headroom for endings.
    #[must_use]
    pub const fn new(rows: u64, bytes: u64) -> Self {
        Self {
            rows,
            bytes,
            ending_rows: 0,
            ending_bytes: 0,
        }
    }

    /// `rows` and `bytes` more that only deliveries ending a turn may use.
    #[must_use]
    pub const fn with_ending_headroom(mut self, rows: u64, bytes: u64) -> Self {
        self.ending_rows = rows;
        self.ending_bytes = bytes;
        self
    }

    /// Whether one more row of `bytes`, ending a turn when `ends_turn`, fits
    /// beside `used`, of which `added` this recording wrote.
    #[must_use]
    pub(crate) const fn admits(
        self,
        used: Usage,
        added: Usage,
        bytes: u64,
        ends_turn: bool,
    ) -> bool {
        if used.rows.saturating_sub(added.rows) == 0 {
            return true;
        }
        let (rows, room) = if ends_turn {
            (
                self.rows.saturating_add(self.ending_rows),
                self.bytes.saturating_add(self.ending_bytes),
            )
        } else {
            (self.rows, self.bytes)
        };
        used.rows.saturating_add(1) <= rows && used.bytes.saturating_add(bytes) <= room
    }
}

/// Rows and bytes a tenant holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub rows: u64,
    pub bytes: u64,
}

impl Usage {
    /// One row of `bytes` more.
    pub const fn plus(self, bytes: u64) -> Self {
        Self {
            rows: self.rows.saturating_add(1),
            bytes: self.bytes.saturating_add(bytes),
        }
    }
}

/// The refusal of a recording that does not fit `tenant`'s quota: a store
/// that keeps a quota returns it, and nothing of the recording is written.
#[must_use]
pub fn outbox_full(tenant: &str) -> A2aError {
    A2aError::with_data(
        a2a_protocol_types::error::ErrorCode::InternalError,
        format!(
            "the push outbox holds this tenant's quota (tenant {tenant:?}); nothing was recorded"
        ),
        serde_json::json!({
            "@type": "type.googleapis.com/google.rpc.ErrorInfo",
            "reason": OUTBOX_FULL_REASON,
            "domain": a2a_protocol_types::halt::A2A_RUST_ERROR_DOMAIN,
        }),
    )
}

/// Whether `error` is an outbox's refusal for its tenant's quota
/// ([`outbox_full`]).
#[must_use]
pub fn is_outbox_full(error: &A2aError) -> bool {
    error
        .data
        .as_ref()
        .and_then(|d| d.get("reason"))
        .and_then(serde_json::Value::as_str)
        == Some(OUTBOX_FULL_REASON)
}

#[cfg(test)]
mod tests {
    use super::{OutboxQuota, Usage, is_outbox_full, outbox_full};

    fn used(rows: u64, bytes: u64) -> Usage {
        Usage { rows, bytes }
    }

    #[test]
    fn a_row_fits_up_to_the_quota_and_not_past_it() {
        let q = OutboxQuota::new(2, 100);
        let none = Usage::default();
        assert!(
            q.admits(used(1, 50), none, 50, false),
            "to exactly the quota"
        );
        assert!(!q.admits(used(2, 50), none, 1, false), "one row past");
        assert!(!q.admits(used(1, 50), none, 51, false), "one byte past");
    }

    #[test]
    fn endings_use_the_headroom_and_no_more() {
        let q = OutboxQuota::new(2, 100).with_ending_headroom(1, 10);
        let none = Usage::default();
        assert!(!q.admits(used(2, 100), none, 10, false));
        assert!(
            q.admits(used(2, 100), none, 10, true),
            "to exactly the headroom"
        );
        assert!(!q.admits(used(3, 100), none, 1, true), "a row past it");
        assert!(!q.admits(used(2, 100), none, 11, true), "a byte past it");
    }

    #[test]
    fn a_recording_into_an_empty_tenant_is_admitted_whatever_its_size() {
        let q = OutboxQuota::new(1, 10);
        assert!(q.admits(Usage::default(), Usage::default(), 1_000, false));
        // Its second row too: the tenant held nothing before this recording.
        assert!(q.admits(used(1, 1_000), used(1, 1_000), 1_000, false));
        assert!(!q.admits(used(2, 1_000), used(1, 1_000), 1, false));
    }

    #[test]
    fn the_refusal_is_recognized_and_nothing_else_is() {
        assert!(is_outbox_full(&outbox_full("t")));
        assert!(!is_outbox_full(
            &a2a_protocol_types::error::A2aError::internal("x")
        ));
    }
}
