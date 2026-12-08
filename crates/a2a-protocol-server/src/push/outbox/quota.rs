// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Hard bounds on what deliveries hold in the outbox (X4-4): per tenant, and
//! in total across every tenant.
//!
//! Each tenant's rows, waiting, claimed or reserved, may hold at most
//! [`OutboxQuota::rows`] rows and [`OutboxQuota::bytes`] bytes of stored event
//! bodies, and every tenant's together at most [`OutboxQuota::total_rows`] and
//! [`OutboxQuota::total_bytes`]. A delivery that ends a turn may use a further
//! headroom of its own under each bound ([`OutboxQuota::ending_rows`] and
//! [`OutboxQuota::ending_bytes`] per tenant, [`OutboxQuota::total_ending_rows`]
//! and [`OutboxQuota::total_ending_bytes`] in total), so a tenant, or a fleet,
//! whose ordinary deliveries filled the bound can still record its tasks'
//! endings. A store reads the use it checks in the transaction that records,
//! under a lock that keeps two recorders from both reading room for one row.
//!
//! A recording that does not fit is refused whole, nothing of it written:
//!
//! * [`outbox_full`] when it would fit once rows are delivered or expire.
//!   It is never dropped: under
//!   [`Profile::DurableProduction`](crate::profile::Profile::DurableProduction)
//!   the task waits, trying again with backoff, until rows are delivered or
//!   expire ([`push_outbox_max_age`](crate::limits::HandlerLimits::push_outbox_max_age))
//!   and make room.
//! * [`outbox_oversized`] when it could not fit even into an empty outbox: its
//!   own rows, with nothing else held, pass a bound. Waiting cannot help, so it
//!   is not tried again. Until 2026-12-04 a recording into a tenant that held
//!   nothing was admitted whatever its size, and the bound was exceeded by it.

use a2a_protocol_types::error::A2aError;

/// The `ErrorInfo` `reason` of a recording refused for its tenant's quota.
pub const OUTBOX_FULL_REASON: &str = "PUSH_OUTBOX_FULL";

/// The `ErrorInfo` `reason` of a recording that could not fit into an empty
/// outbox.
pub const OUTBOX_OVERSIZED_REASON: &str = "PUSH_OUTBOX_OVERSIZED";

/// Per-tenant and total bounds of a push outbox; see the module documentation.
///
/// The default holds 100 000 rows and 256 MiB per tenant, with 10 000 rows and
/// 32 MiB more for endings, and 1 000 000 rows and 2 GiB in total, with 100 000
/// rows and 256 MiB more for endings: sizes chosen to bound a runaway tenant and
/// the store, not measured against a workload. Set them to what one tenant, and
/// the store, may hold.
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
    /// Rows every tenant together may hold.
    pub total_rows: u64,
    /// Bytes of stored event bodies every tenant together may hold.
    pub total_bytes: u64,
    /// Rows more in total, for deliveries that end a turn.
    pub total_ending_rows: u64,
    /// Bytes more in total, for deliveries that end a turn.
    pub total_ending_bytes: u64,
}

impl Default for OutboxQuota {
    fn default() -> Self {
        Self::new(100_000, 256 << 20).with_ending_headroom(10_000, 32 << 20)
    }
}

/// The total bounds of [`OutboxQuota::new`]: see [`OutboxQuota`].
const TOTAL: (u64, u64, u64, u64) = (1_000_000, 2 << 30, 100_000, 256 << 20);

/// Whether a recording's next row fits, and if not, whether it ever could.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Admit {
    /// It fits.
    Fits,
    /// It does not fit beside what is held now, and would into less.
    Full,
    /// Its recording's own rows, with nothing else held, pass a bound.
    Oversized,
}

impl OutboxQuota {
    /// `rows` and `bytes` per tenant, with no headroom for endings, and the
    /// default total bounds.
    #[must_use]
    pub const fn new(rows: u64, bytes: u64) -> Self {
        Self {
            rows,
            bytes,
            ending_rows: 0,
            ending_bytes: 0,
            total_rows: TOTAL.0,
            total_bytes: TOTAL.1,
            total_ending_rows: TOTAL.2,
            total_ending_bytes: TOTAL.3,
        }
    }

    /// `rows` and `bytes` every tenant together may hold.
    #[must_use]
    pub const fn with_total(mut self, rows: u64, bytes: u64) -> Self {
        self.total_rows = rows;
        self.total_bytes = bytes;
        self
    }

    /// `rows` and `bytes` more in total that only deliveries ending a turn may
    /// use.
    #[must_use]
    pub const fn with_total_ending_headroom(mut self, rows: u64, bytes: u64) -> Self {
        self.total_ending_rows = rows;
        self.total_ending_bytes = bytes;
        self
    }

    /// `rows` and `bytes` more that only deliveries ending a turn may use.
    #[must_use]
    pub const fn with_ending_headroom(mut self, rows: u64, bytes: u64) -> Self {
        self.ending_rows = rows;
        self.ending_bytes = bytes;
        self
    }

    /// Whether one more row of `bytes`, ending a turn when `ends_turn`, fits
    /// beside what `held` says its tenant and every tenant hold now, and if
    /// not, whether it could once the rows this recording did not write are
    /// gone.
    #[must_use]
    pub(super) const fn admit(self, held: InUse, bytes: u64, ends_turn: bool) -> Admit {
        let (rows, room, total_rows, total_room) = if ends_turn {
            (
                self.rows.saturating_add(self.ending_rows),
                self.bytes.saturating_add(self.ending_bytes),
                self.total_rows.saturating_add(self.total_ending_rows),
                self.total_bytes.saturating_add(self.total_ending_bytes),
            )
        } else {
            (self.rows, self.bytes, self.total_rows, self.total_bytes)
        };
        if held.mine.fits(rows, room, bytes) && held.mine_total.fits(total_rows, total_room, bytes)
        {
            if held.tenant.fits(rows, room, bytes) && held.total.fits(total_rows, total_room, bytes)
            {
                Admit::Fits
            } else {
                Admit::Full
            }
        } else {
            Admit::Oversized
        }
    }
}

/// What a recording's next row is checked against: its tenant's use and the
/// total, each with what this recording wrote of it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct InUse {
    pub(super) tenant: Usage,
    pub(super) total: Usage,
    pub(super) mine: Usage,
    pub(super) mine_total: Usage,
}

/// Rows and bytes a tenant holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub rows: u64,
    pub bytes: u64,
}

impl Usage {
    /// Whether one row of `bytes` more stays within `rows` and `room`.
    const fn fits(self, rows: u64, room: u64, bytes: u64) -> bool {
        self.rows.saturating_add(1) <= rows && self.bytes.saturating_add(bytes) <= room
    }

    /// One row of `bytes` more.
    pub const fn plus(self, bytes: u64) -> Self {
        Self {
            rows: self.rows.saturating_add(1),
            bytes: self.bytes.saturating_add(bytes),
        }
    }
}

/// The refusal of a recording that does not fit the quota now (`tenant`'s, or
/// the total).
///
/// A store that keeps a quota returns it, and nothing of the recording is
/// written. Rows delivered or expired make room for it.
#[must_use]
pub fn outbox_full(tenant: &str) -> A2aError {
    refusal(
        format!(
            "the push outbox holds its quota (tenant {tenant:?}, or every tenant's together); nothing was recorded"
        ),
        OUTBOX_FULL_REASON,
    )
}

/// The refusal of a recording whose own rows pass a bound of the quota with
/// nothing else held: no room will ever be made for it, so it is not tried
/// again. Nothing of it is written.
#[must_use]
pub fn outbox_oversized(tenant: &str) -> A2aError {
    refusal(
        format!(
            "these deliveries are larger than the push outbox's quota allows even when it holds nothing (tenant {tenant:?}); nothing was recorded"
        ),
        OUTBOX_OVERSIZED_REASON,
    )
}

/// The refusal of a recording a store found does not fit (`verdict` is not
/// [`Admit::Fits`]).
pub(super) fn refusal_for(tenant: &str, verdict: Admit) -> A2aError {
    if verdict == Admit::Oversized {
        outbox_oversized(tenant)
    } else {
        outbox_full(tenant)
    }
}

fn refusal(message: String, reason: &str) -> A2aError {
    A2aError::with_data(
        a2a_protocol_types::error::ErrorCode::InternalError,
        message,
        serde_json::json!({
            "@type": "type.googleapis.com/google.rpc.ErrorInfo",
            "reason": reason,
            "domain": a2a_protocol_extensions::halt::A2A_RUST_ERROR_DOMAIN,
        }),
    )
}

fn reason(error: &A2aError) -> Option<&str> {
    error
        .data
        .as_ref()
        .and_then(|d| d.get("reason"))
        .and_then(serde_json::Value::as_str)
}

/// Whether `error` is an outbox's refusal for its quota ([`outbox_full`]).
#[must_use]
pub fn is_outbox_full(error: &A2aError) -> bool {
    reason(error) == Some(OUTBOX_FULL_REASON)
}

/// Whether `error` is an outbox's refusal of a recording no room will be made
/// for ([`outbox_oversized`]).
#[must_use]
pub fn is_outbox_oversized(error: &A2aError) -> bool {
    reason(error) == Some(OUTBOX_OVERSIZED_REASON)
}

#[cfg(test)]
mod tests {
    use super::{
        Admit, InUse, OutboxQuota, Usage, is_outbox_full, is_outbox_oversized, outbox_full,
        outbox_oversized,
    };

    fn used(rows: u64, bytes: u64) -> Usage {
        Usage { rows, bytes }
    }

    /// What a tenant and the total hold, none of it this recording's.
    fn held(tenant: Usage, total: Usage) -> InUse {
        InUse {
            tenant,
            total,
            ..InUse::default()
        }
    }

    #[test]
    fn a_row_fits_up_to_the_quota_and_not_past_it() {
        let q = OutboxQuota::new(2, 100);
        let h = held(used(1, 50), used(1, 50));
        assert_eq!(q.admit(h, 50, false), Admit::Fits, "to exactly the quota");
        assert_eq!(
            q.admit(held(used(2, 50), used(2, 50)), 1, false),
            Admit::Full,
            "one row past"
        );
        assert_eq!(q.admit(h, 51, false), Admit::Full, "one byte past");
    }

    #[test]
    fn endings_use_the_headroom_and_no_more() {
        let q = OutboxQuota::new(2, 100).with_ending_headroom(1, 10);
        let h = held(used(2, 100), used(2, 100));
        assert_eq!(q.admit(h, 10, false), Admit::Full);
        assert_eq!(q.admit(h, 10, true), Admit::Fits, "to exactly the headroom");
        assert_eq!(
            q.admit(held(used(3, 100), used(3, 100)), 1, true),
            Admit::Full,
            "a row past it"
        );
        assert_eq!(q.admit(h, 11, true), Admit::Full, "a byte past it");
    }

    #[test]
    fn the_total_bounds_every_tenant_together() {
        let q = OutboxQuota::new(10, 1_000).with_total(3, 300);
        // This tenant holds nothing; the others hold the total.
        let h = held(Usage::default(), used(3, 30));
        assert_eq!(q.admit(h, 1, false), Admit::Full, "a row past the total");
        assert_eq!(
            q.admit(held(Usage::default(), used(2, 290)), 11, false),
            Admit::Full,
            "a byte past it"
        );
        assert_eq!(
            q.admit(held(Usage::default(), used(2, 290)), 10, false),
            Admit::Fits,
            "to exactly it"
        );
    }

    #[test]
    fn endings_use_the_total_headroom_and_no_more() {
        let q = OutboxQuota::new(10, 1_000)
            .with_ending_headroom(5, 500)
            .with_total(2, 200)
            .with_total_ending_headroom(1, 10);
        let h = held(Usage::default(), used(2, 200));
        assert_eq!(q.admit(h, 10, false), Admit::Full);
        assert_eq!(
            q.admit(h, 10, true),
            Admit::Fits,
            "to exactly the total headroom"
        );
        assert_eq!(
            q.admit(held(Usage::default(), used(3, 200)), 1, true),
            Admit::Full,
            "a row past it"
        );
        assert_eq!(q.admit(h, 11, true), Admit::Full, "a byte past it");
    }

    #[test]
    fn a_recording_larger_than_a_bound_is_oversized_whatever_else_is_held() {
        let q = OutboxQuota::new(2, 100).with_ending_headroom(1, 10);
        // Into a tenant that holds nothing: refused for good, not admitted.
        assert_eq!(q.admit(InUse::default(), 101, false), Admit::Oversized);
        assert_eq!(
            q.admit(held(used(1, 1), used(1, 1)), 101, false),
            Admit::Oversized
        );
        // An ending may be as large as the quota and its headroom, and no larger.
        assert_eq!(q.admit(InUse::default(), 110, true), Admit::Fits);
        assert_eq!(q.admit(InUse::default(), 111, true), Admit::Oversized);
        // A recording's third row, its first two its own: past the tenant's rows.
        let mine = InUse {
            tenant: used(2, 2),
            total: used(2, 2),
            mine: used(2, 2),
            mine_total: used(2, 2),
        };
        assert_eq!(q.admit(mine, 1, false), Admit::Oversized);
        // Past the total with nothing else held.
        let t = OutboxQuota::new(10, 1_000).with_total(1, 50);
        assert_eq!(t.admit(InUse::default(), 51, false), Admit::Oversized);
        // Rows held by others make it full, not oversized.
        assert_eq!(
            t.admit(held(used(0, 0), used(1, 1)), 49, false),
            Admit::Full
        );
    }

    #[test]
    fn the_refusals_are_told_apart() {
        assert!(is_outbox_full(&outbox_full("t")));
        assert!(!is_outbox_oversized(&outbox_full("t")));
        assert!(is_outbox_oversized(&outbox_oversized("t")));
        assert!(!is_outbox_full(&outbox_oversized("t")));
        let other = a2a_protocol_types::error::A2aError::internal("x");
        assert!(!is_outbox_full(&other) && !is_outbox_oversized(&other));
    }
}
