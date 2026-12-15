// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What the lapsed-lease listings answer
//! ([`LeaseStore::lapsed_leases`](super::LeaseStore::lapsed_leases) and
//! [`LeaseStore::lapsed_grants`](super::LeaseStore::lapsed_grants)).

use std::collections::HashMap;

/// What [`LeaseStore::lapsed_many`](super::LeaseStore::lapsed_many) answers: whether each lease that exists
/// has lapsed, by `(tenant, task)`.
pub type LapsedLeases = HashMap<(String, String), bool>;

/// What [`LeaseStore::lapsed_grants`](super::LeaseStore::lapsed_grants) answers: each lapsed
/// lease with the generation of its grant, when the store keeps one.
pub type LapsedGrants = Vec<(LapsedLease, Option<u64>)>;

/// A lapsed lease, as [`LeaseStore::lapsed_leases`](super::LeaseStore::lapsed_leases) lists it, and the place
/// in that list a later page starts after.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LapsedLease {
    /// The partition the lease is kept under: the tenant, and the caller
    /// when callers are isolated.
    pub tenant: String,
    /// The task the lease is on.
    pub task_id: String,
    /// When it lapsed: the deadline, in milliseconds since the Unix epoch.
    pub deadline_ms: i64,
}

/// The rows a SQL store's lapsed-lease statement reads, as leases with
/// their generations.
#[cfg(any(feature = "sqlite", feature = "postgres"))]
#[must_use]
pub fn lapsed_rows(rows: Vec<(String, String, i64, i64)>) -> Vec<(LapsedLease, Option<u64>)> {
    rows.into_iter()
        .map(|(tenant, task_id, deadline_ms, generation)| {
            let lease = LapsedLease {
                tenant,
                task_id,
                deadline_ms,
            };
            (lease, u64::try_from(generation).ok())
        })
        .collect()
}

/// One lease entry returned by [`LeaseStore::list_leases`](super::LeaseStore::list_leases)
/// for operator inspection (`GET /admin/v1/leases`, `a2a leases`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LeaseInfo {
    /// Partition key (`tenant`, or tenant + caller when callers are isolated).
    pub tenant: String,
    /// Task identifier holding the lease.
    pub task_id: String,
    /// Configured lease TTL in milliseconds.
    pub ttl_ms: i64,
    /// Effective deadline in Unix milliseconds (including any parent lease group).
    pub deadline_ms: i64,
    /// Monotonic grant generation.
    pub generation: u64,
    /// Parent lease group identifier, if granted under a lease group.
    pub group_id: Option<String>,
    /// Whether the lease is currently lapsed or marked expired.
    pub lapsed: bool,
}

impl LeaseInfo {
    /// Builds a [`LeaseInfo`] entry for operator inspection.
    #[must_use]
    pub const fn new(
        tenant: String,
        task_id: String,
        ttl_ms: i64,
        deadline_ms: i64,
        generation: u64,
        group_id: Option<String>,
        lapsed: bool,
    ) -> Self {
        Self {
            tenant,
            task_id,
            ttl_ms,
            deadline_ms,
            generation,
            group_id,
            lapsed,
        }
    }
}

impl LapsedLease {
    /// Where this lease sorts in [`LeaseStore::lapsed_leases`](super::LeaseStore::lapsed_leases)'s order: the
    /// most recently lapsed first, then by tenant and task.
    #[must_use]
    pub fn order_key(&self) -> (std::cmp::Reverse<i64>, &str, &str) {
        (
            std::cmp::Reverse(self.deadline_ms),
            &self.tenant,
            &self.task_id,
        )
    }
}
