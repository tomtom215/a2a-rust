// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! In-transaction quota accounting for [`PostgresPushOutbox`](super::PostgresPushOutbox).

use std::collections::{BTreeMap, BTreeSet};

use crate::push::outbox::OutboxQuota;
use crate::push::outbox::quota::{Admit, InUse, Usage};

/// In-transaction quota snapshot updated incrementally as rows are evicted or
/// staged, avoiding `O(N)` per-row queries against `a2a_push_outbox_usage`.
pub(super) struct QuotaTracker {
    quota: OutboxQuota,
    lease_held: bool,
    tenants: BTreeMap<String, Usage>,
    total: Usage,
    added: BTreeMap<String, Usage>,
    mine_total: Usage,
}

impl QuotaTracker {
    pub(super) async fn load(
        tx: &mut sqlx::PgConnection,
        quota: OutboxQuota,
        tenants: &BTreeSet<&str>,
        lease_held: bool,
    ) -> Result<Self, sqlx::Error> {
        let scopes: Vec<String> = tenants.iter().map(|t| format!("t:{t}")).collect();
        let rows: Vec<(String, i64, i64)> = sqlx::query_as(
            "SELECT scope, rows, bytes FROM a2a_push_outbox_usage WHERE scope = ANY($1)",
        )
        .bind(&scopes)
        .fetch_all(&mut *tx)
        .await?;

        let to_u64 = |n: i64| u64::try_from(n).unwrap_or(0);
        let mut tenant_map = BTreeMap::new();
        for (scope, r, b) in rows {
            if let Some(tenant) = scope.strip_prefix("t:") {
                tenant_map.insert(
                    tenant.to_owned(),
                    Usage {
                        rows: to_u64(r),
                        bytes: to_u64(b),
                    },
                );
            }
        }
        let total = if lease_held {
            Usage::default()
        } else {
            load_global_usage(tx).await?
        };
        Ok(Self {
            quota,
            lease_held,
            tenants: tenant_map,
            total,
            added: BTreeMap::new(),
            mine_total: Usage::default(),
        })
    }

    /// Records the eviction of one row of `bytes` for `tenant`. When
    /// `from_staged` is `true`, the evicted row came from this same recording
    /// call, so `mine` and `mine_total` are decremented as well.
    pub(super) fn note_evicted(&mut self, tenant: &str, bytes: u64, from_staged: bool) {
        if let Some(u) = self.tenants.get_mut(tenant) {
            u.rows = u.rows.saturating_sub(1);
            u.bytes = u.bytes.saturating_sub(bytes);
        }
        if !self.lease_held {
            self.total.rows = self.total.rows.saturating_sub(1);
            self.total.bytes = self.total.bytes.saturating_sub(bytes);
        }
        if from_staged {
            if let Some(m) = self.added.get_mut(tenant) {
                m.rows = m.rows.saturating_sub(1);
                m.bytes = m.bytes.saturating_sub(bytes);
            }
            self.mine_total.rows = self.mine_total.rows.saturating_sub(1);
            self.mine_total.bytes = self.mine_total.bytes.saturating_sub(bytes);
        }
    }

    pub(super) fn check_and_record(&mut self, tenant: &str, bytes: u64, ends_turn: bool) -> Admit {
        let tenant_use = self.tenants.get(tenant).copied().unwrap_or_default();
        let mine = self.added.get(tenant).copied().unwrap_or_default();
        let total_use = if self.lease_held {
            self.mine_total
        } else {
            self.total
        };
        let held = InUse {
            tenant: tenant_use,
            total: total_use,
            mine,
            mine_total: self.mine_total,
        };
        let verdict = self.quota.admit(held, bytes, ends_turn);
        if verdict != Admit::Fits {
            return verdict;
        }
        self.tenants
            .insert(tenant.to_owned(), tenant_use.plus(bytes));
        self.added.insert(tenant.to_owned(), mine.plus(bytes));
        self.mine_total = self.mine_total.plus(bytes);
        if !self.lease_held {
            self.total = self.total.plus(bytes);
        }
        Admit::Fits
    }
}

async fn load_global_usage(tx: &mut sqlx::PgConnection) -> Result<Usage, sqlx::Error> {
    let (t_rows, t_bytes, l_rows, l_bytes): (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT
            COALESCE((SELECT SUM(rows) FROM a2a_push_outbox_usage WHERE scope LIKE 's:%'), 0)::BIGINT,
            COALESCE((SELECT SUM(bytes) FROM a2a_push_outbox_usage WHERE scope LIKE 's:%'), 0)::BIGINT,
            COALESCE((SELECT SUM(rows) FROM a2a_push_outbox_leases WHERE expires_at > now()), 0)::BIGINT,
            COALESCE((SELECT SUM(bytes) FROM a2a_push_outbox_leases WHERE expires_at > now()), 0)::BIGINT",
    )
    .fetch_one(&mut *tx)
    .await?;
    let to_u64 = |n: i64| u64::try_from(n).unwrap_or(0);
    Ok(Usage {
        rows: to_u64(t_rows).saturating_add(to_u64(l_rows)),
        bytes: to_u64(t_bytes).saturating_add(to_u64(l_bytes)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn usage(rows: u64, bytes: u64) -> Usage {
        Usage { rows, bytes }
    }

    #[test]
    fn staged_eviction_decrements_mine_and_avoids_false_oversized() {
        let mut tracker = QuotaTracker {
            quota: OutboxQuota::new(2, 1_000),
            lease_held: true,
            tenants: BTreeMap::new(),
            total: Usage::default(),
            added: BTreeMap::new(),
            mine_total: Usage::default(),
        };
        // Three rows for the same webhook with per_webhook = 1: row 2 evicts
        // row 1 from staged, row 3 evicts row 2 from staged. Final stored count
        // is 1 row (<= quota of 2), so none may be rejected as Oversized.
        assert_eq!(tracker.check_and_record("t", 100, false), Admit::Fits);
        tracker.note_evicted("t", 100, true);
        assert_eq!(tracker.check_and_record("t", 100, false), Admit::Fits);
        tracker.note_evicted("t", 100, true);
        assert_eq!(tracker.check_and_record("t", 100, false), Admit::Fits);
        assert_eq!(tracker.mine_total, usage(1, 100));
        assert_eq!(tracker.tenants.get("t").copied(), Some(usage(1, 100)));
    }

    #[test]
    fn db_eviction_leaves_mine_unchanged() {
        let mut tenants = BTreeMap::new();
        tenants.insert("t".to_owned(), usage(2, 200));
        let mut tracker = QuotaTracker {
            quota: OutboxQuota::new(2, 1_000),
            lease_held: false,
            tenants,
            total: usage(2, 200),
            added: BTreeMap::new(),
            mine_total: Usage::default(),
        };
        tracker.note_evicted("t", 100, false);
        assert_eq!(tracker.check_and_record("t", 100, false), Admit::Fits);
        tracker.note_evicted("t", 100, false);
        assert_eq!(tracker.check_and_record("t", 100, false), Admit::Fits);
        assert_eq!(tracker.mine_total, usage(2, 200));
        assert_eq!(tracker.check_and_record("t", 100, false), Admit::Oversized);
    }
}
