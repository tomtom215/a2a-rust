// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Pre-allocated global quota leases for [`PostgresPushOutbox`] (`F-005`).

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use a2a_protocol_types::error::A2aResult;

use super::record::{RecordVerdict, Reserve};
use super::{PostgresPushOutbox, to_a2a_error};
use crate::push::outbox::body::context;
use crate::push::outbox::quota::refusal_for;
use crate::push::outbox::{NewDelivery, OutboxQuota};
use crate::store::pg_retry;

const LEASE_BLOCK_ROWS: u64 = 1_000;
const LEASE_BLOCK_BYTES: u64 = 4 << 20;
const MIN_LEASE_TOTAL_ROWS: u64 = 10_000;
const MIN_LEASE_TOTAL_BYTES: u64 = 16 << 20;
const LEASE_TTL: Duration = Duration::from_secs(30);
const LEASE_SAFETY_MARGIN: Duration = Duration::from_secs(5);
pub(super) const LEASE_COMMIT_MARGIN: Duration = Duration::from_secs(1);

#[derive(Debug)]
pub(super) struct LeaseGuard {
    state: Arc<LeaseState>,
    generation: u64,
    rows: u64,
    bytes: u64,
    expires_at: Instant,
    settled: bool,
}

impl LeaseGuard {
    pub(super) const fn expires_at(&self) -> Instant {
        self.expires_at
    }

    pub(super) fn settle(mut self, used_rows: u64, used_bytes: u64) {
        self.settled = true;
        self.state.finish(
            self.generation,
            (self.rows, self.bytes),
            (used_rows, used_bytes),
        );
    }
}

impl Drop for LeaseGuard {
    fn drop(&mut self) {
        if !self.settled {
            // Cancelled mid-await: DB commit state is unknown, so decrement
            // in-flight accounting without crediting rows back to the cache.
            self.state.finish(
                self.generation,
                (self.rows, self.bytes),
                (self.rows, self.bytes),
            );
        }
    }
}

#[derive(Debug, Default)]
struct CachedLease {
    generation: u64,
    quota: Option<OutboxQuota>,
    rows: u64,
    bytes: u64,
    in_flight_rows: u64,
    in_flight_bytes: u64,
    has_db_lease: bool,
    expires_at: Option<Instant>,
}

/// Per-replica cached quota lease shared by clones of a [`PostgresPushOutbox`].
#[derive(Debug)]
pub(super) struct LeaseState {
    replica_id: String,
    inner: Mutex<CachedLease>,
    refill_lock: tokio::sync::Mutex<()>,
}

impl LeaseState {
    pub(super) fn new() -> Self {
        Self {
            replica_id: uuid::Uuid::new_v4().to_string(),
            inner: Mutex::new(CachedLease::default()),
            refill_lock: tokio::sync::Mutex::new(()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, CachedLease> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn has_db_lease(&self) -> bool {
        self.lock().has_db_lease
    }

    fn mark_db_lease(&self, has_db_lease: bool) {
        self.lock().has_db_lease = has_db_lease;
    }

    fn clear_cache(&self) {
        let mut guard = self.lock();
        guard.generation = guard.generation.wrapping_add(1);
        guard.rows = 0;
        guard.bytes = 0;
        guard.expires_at = None;
    }

    /// Freezes local cached allowance and bumps generation so no concurrent
    /// `try_take` or returning task can alter the cache while refilling, then
    /// returns the exact upper bound on uncommitted in-flight leased writes.
    fn freeze_and_snapshot_in_flight(&self) -> (u64, u64) {
        let mut guard = self.lock();
        guard.generation = guard.generation.wrapping_add(1);
        guard.rows = 0;
        guard.bytes = 0;
        guard.expires_at = None;
        (guard.in_flight_rows, guard.in_flight_bytes)
    }

    fn try_take(self: &Arc<Self>, quota: OutboxQuota, rows: u64, bytes: u64) -> Option<LeaseGuard> {
        let mut guard = self.lock();
        let Some(expires_at) = guard
            .expires_at
            .filter(|exp| crate::deadline::std_from_now(LEASE_SAFETY_MARGIN) < *exp)
        else {
            guard.rows = 0;
            guard.bytes = 0;
            guard.expires_at = None;
            return None;
        };
        if guard.quota != Some(quota) {
            guard.rows = 0;
            guard.bytes = 0;
            guard.expires_at = None;
            return None;
        }
        if guard.rows < rows || guard.bytes < bytes {
            return None;
        }
        guard.rows -= rows;
        guard.bytes -= bytes;
        guard.in_flight_rows = guard.in_flight_rows.saturating_add(rows);
        guard.in_flight_bytes = guard.in_flight_bytes.saturating_add(bytes);
        let generation = guard.generation;
        drop(guard);
        Some(LeaseGuard {
            state: Arc::clone(self),
            generation,
            rows,
            bytes,
            expires_at,
            settled: false,
        })
    }

    fn install(
        self: &Arc<Self>,
        quota: OutboxQuota,
        granted: (u64, u64),
        taken: (u64, u64),
        expires_at: Instant,
    ) -> LeaseGuard {
        let mut guard = self.lock();
        guard.generation = guard.generation.wrapping_add(1);
        guard.quota = Some(quota);
        guard.rows = granted.0.saturating_sub(taken.0);
        guard.bytes = granted.1.saturating_sub(taken.1);
        guard.in_flight_rows = guard.in_flight_rows.saturating_add(taken.0);
        guard.in_flight_bytes = guard.in_flight_bytes.saturating_add(taken.1);
        guard.has_db_lease = true;
        guard.expires_at = Some(expires_at);
        let generation = guard.generation;
        drop(guard);
        LeaseGuard {
            state: Arc::clone(self),
            generation,
            rows: taken.0,
            bytes: taken.1,
            expires_at,
            settled: false,
        }
    }

    fn finish(&self, generation: u64, reserved: (u64, u64), used: (u64, u64)) {
        let mut guard = self.lock();
        guard.in_flight_rows = guard.in_flight_rows.saturating_sub(reserved.0);
        guard.in_flight_bytes = guard.in_flight_bytes.saturating_sub(reserved.1);
        if guard.generation == generation {
            let unused_rows = reserved.0.saturating_sub(used.0);
            let unused_bytes = reserved.1.saturating_sub(used.1);
            guard.rows = guard.rows.saturating_add(unused_rows);
            guard.bytes = guard.bytes.saturating_add(unused_bytes);
        }
    }
}

async fn read_reserved_totals(
    tx: &mut sqlx::PgConnection,
    replica_id: &str,
) -> Result<(u64, u64), sqlx::Error> {
    let (u_rows, u_bytes, o_rows, o_bytes): (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT
            COALESCE((SELECT SUM(rows) FROM a2a_push_outbox_usage WHERE scope LIKE 's:%'), 0)::BIGINT,
            COALESCE((SELECT SUM(bytes) FROM a2a_push_outbox_usage WHERE scope LIKE 's:%'), 0)::BIGINT,
            COALESCE((SELECT SUM(rows) FROM a2a_push_outbox_leases
                      WHERE replica_id <> $1 AND expires_at > now()), 0)::BIGINT,
            COALESCE((SELECT SUM(bytes) FROM a2a_push_outbox_leases
                      WHERE replica_id <> $1 AND expires_at > now()), 0)::BIGINT",
    )
    .bind(replica_id)
    .fetch_one(&mut *tx)
    .await?;
    let to_u64 = |n: i64| u64::try_from(n).unwrap_or(0);
    Ok((
        to_u64(u_rows).saturating_add(to_u64(o_rows)),
        to_u64(u_bytes).saturating_add(to_u64(o_bytes)),
    ))
}

async fn shrink_or_delete_db_lease(
    tx: &mut sqlx::PgConnection,
    replica_id: &str,
    in_flight: (u64, u64),
) -> Result<bool, sqlx::Error> {
    if in_flight == (0, 0) {
        sqlx::query("DELETE FROM a2a_push_outbox_leases WHERE replica_id = $1")
            .bind(replica_id)
            .execute(&mut *tx)
            .await?;
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO a2a_push_outbox_leases (replica_id, rows, bytes, expires_at)
         VALUES ($1, $2, $3, clock_timestamp() + make_interval(secs => $4::float8))
         ON CONFLICT (replica_id) DO UPDATE
            SET rows = EXCLUDED.rows,
                bytes = EXCLUDED.bytes,
                expires_at = GREATEST(a2a_push_outbox_leases.expires_at, EXCLUDED.expires_at)",
    )
    .bind(replica_id)
    .bind(i64::try_from(in_flight.0).unwrap_or(i64::MAX))
    .bind(i64::try_from(in_flight.1).unwrap_or(i64::MAX))
    .bind(LEASE_SAFETY_MARGIN.as_secs_f64())
    .execute(&mut *tx)
    .await?;
    Ok(true)
}

async fn upsert_db_lease(
    tx: &mut sqlx::PgConnection,
    replica_id: &str,
    db_rows: u64,
    db_bytes: u64,
) -> Result<Instant, sqlx::Error> {
    let started = Instant::now();
    sqlx::query(
        "INSERT INTO a2a_push_outbox_leases (replica_id, rows, bytes, expires_at)
         VALUES ($1, $2, $3, clock_timestamp() + make_interval(secs => $4::float8))
         ON CONFLICT (replica_id) DO UPDATE
            SET rows = EXCLUDED.rows, bytes = EXCLUDED.bytes, expires_at = EXCLUDED.expires_at",
    )
    .bind(replica_id)
    .bind(i64::try_from(db_rows).unwrap_or(i64::MAX))
    .bind(i64::try_from(db_bytes).unwrap_or(i64::MAX))
    .bind(LEASE_TTL.as_secs_f64())
    .execute(&mut *tx)
    .await?;
    Ok(started + LEASE_TTL)
}

const fn lease_eligible(quota: OutboxQuota) -> bool {
    quota.total_rows >= MIN_LEASE_TOTAL_ROWS && quota.total_bytes >= MIN_LEASE_TOTAL_BYTES
}

impl PostgresPushOutbox {
    /// Encodes `deliveries` and returns their bodies plus total byte length.
    async fn encode_bodies(&self, deliveries: &[NewDelivery]) -> A2aResult<(Vec<String>, u64)> {
        let mut bodies = Vec::with_capacity(deliveries.len());
        let mut total_bytes = 0u64;
        for d in deliveries {
            let ctx = context(&d.tenant, d.caller.as_deref(), &d.task_id, &d.delivery_id);
            let encoded = self.body.encode(&d.event, &ctx).await?;
            total_bytes =
                total_bytes.saturating_add(u64::try_from(encoded.len()).unwrap_or(u64::MAX));
            bodies.push(encoded);
        }
        Ok((bodies, total_bytes))
    }

    async fn run_record_tx(
        &self,
        deliveries: &[NewDelivery],
        bodies: &[String],
        per_webhook: usize,
        reserve: Option<&Reserve<'_>>,
        lease_expires_at: Option<Instant>,
    ) -> Result<RecordVerdict, sqlx::Error> {
        pg_retry::checked(async {
            let mut tx = self.pool.begin().await?;
            let verdict = Self::record_in(
                &mut tx,
                deliveries,
                bodies,
                per_webhook,
                reserve,
                self.quota,
                lease_expires_at,
            )
            .await?;
            if matches!(verdict, RecordVerdict::Recorded(_)) {
                tx.commit().await?;
            }
            Ok(verdict)
        })
        .await
    }

    /// Records `deliveries` in one transaction, reserved when `reserve` is
    /// given; returns how many rows were dropped for the per-webhook bound.
    pub(super) async fn insert(
        &self,
        deliveries: Vec<NewDelivery>,
        per_webhook: usize,
        reserve: Option<Reserve<'_>>,
    ) -> A2aResult<usize> {
        if deliveries.is_empty() {
            return Ok(0);
        }
        let (bodies, need_bytes) = self.encode_bodies(&deliveries).await?;
        let need_rows = u64::try_from(deliveries.len()).unwrap_or(u64::MAX);
        let mut lease_res = match self.quota {
            Some(quota) => self
                .acquire_quota_lease(quota, need_rows, need_bytes)
                .await
                .map_err(|e| to_a2a_error(&e))?,
            None => None,
        };
        loop {
            let exp = lease_res.as_ref().map(LeaseGuard::expires_at);
            match self
                .run_record_tx(&deliveries, &bodies, per_webhook, reserve.as_ref(), exp)
                .await
            {
                Ok(RecordVerdict::Recorded(outcome)) => {
                    if let Some(res) = lease_res {
                        res.settle(outcome.inserted_rows, outcome.inserted_bytes);
                    }
                    return Ok(outcome.dropped);
                }
                Ok(RecordVerdict::Refused(tenant, verdict)) => {
                    if let Some(res) = lease_res {
                        res.settle(0, 0);
                    }
                    return Err(refusal_for(&tenant, verdict));
                }
                Ok(RecordVerdict::LeaseExpired) => {
                    if let Some(res) = lease_res.take() {
                        res.settle(0, 0);
                    }
                    self.lease.clear_cache();
                }
                Err(err) => {
                    if let Some(res) = lease_res {
                        res.settle(need_rows, need_bytes);
                    }
                    return Err(to_a2a_error(&err));
                }
            }
        }
    }

    async fn acquire_quota_lease(
        &self,
        quota: OutboxQuota,
        need_rows: u64,
        need_bytes: u64,
    ) -> Result<Option<LeaseGuard>, sqlx::Error> {
        if !lease_eligible(quota) {
            if self.lease.has_db_lease() {
                let _refill = self.lease.refill_lock.lock().await;
                self.release_stale_db_lease().await?;
            }
            return Ok(None);
        }
        if let Some(res) = self.lease.try_take(quota, need_rows, need_bytes) {
            return Ok(Some(res));
        }
        let _refill = self.lease.refill_lock.lock().await;
        if let Some(res) = self.lease.try_take(quota, need_rows, need_bytes) {
            return Ok(Some(res));
        }
        self.refill_quota_lease(quota, need_rows, need_bytes).await
    }

    async fn release_stale_db_lease(&self) -> Result<(), sqlx::Error> {
        let in_flight = self.lease.freeze_and_snapshot_in_flight();
        let kept = pg_retry::checked(async {
            let mut tx = self.pool.begin().await?;
            Self::lock_quota(&mut tx).await?;
            let kept =
                shrink_or_delete_db_lease(&mut tx, &self.lease.replica_id, in_flight).await?;
            tx.commit().await?;
            Ok::<_, sqlx::Error>(kept)
        })
        .await?;
        self.lease.mark_db_lease(kept);
        Ok(())
    }

    async fn refill_quota_lease(
        &self,
        quota: OutboxQuota,
        need_rows: u64,
        need_bytes: u64,
    ) -> Result<Option<LeaseGuard>, sqlx::Error> {
        let in_flight = self.lease.freeze_and_snapshot_in_flight();
        let want_rows = LEASE_BLOCK_ROWS.max(need_rows);
        let want_bytes = LEASE_BLOCK_BYTES.max(need_bytes);
        let db_rows = in_flight.0.saturating_add(want_rows);
        let db_bytes = in_flight.1.saturating_add(want_bytes);
        let granted = pg_retry::checked(async {
            let mut tx = self.pool.begin().await?;
            Self::lock_quota(&mut tx).await?;
            sqlx::query("DELETE FROM a2a_push_outbox_leases WHERE expires_at <= now()")
                .execute(&mut *tx)
                .await?;
            let (reserved_rows, reserved_bytes) =
                read_reserved_totals(&mut tx, &self.lease.replica_id).await?;
            let free_rows = quota.total_rows.saturating_sub(reserved_rows);
            let free_bytes = quota.total_bytes.saturating_sub(reserved_bytes);
            let can_lease = free_rows >= db_rows.saturating_add(want_rows)
                && free_bytes >= db_bytes.saturating_add(want_bytes)
                && i64::try_from(db_rows).is_ok()
                && i64::try_from(db_bytes).is_ok();
            if !can_lease {
                let kept =
                    shrink_or_delete_db_lease(&mut tx, &self.lease.replica_id, in_flight).await?;
                tx.commit().await?;
                return Ok::<_, sqlx::Error>(Err(kept));
            }
            let expires_at =
                upsert_db_lease(&mut tx, &self.lease.replica_id, db_rows, db_bytes).await?;
            tx.commit().await?;
            Ok(Ok(expires_at))
        })
        .await?;
        match granted {
            Ok(expires_at) => Ok(Some(self.lease.install(
                quota,
                (want_rows, want_bytes),
                (need_rows, need_bytes),
                expires_at,
            ))),
            Err(kept_db_lease) => {
                self.lease.mark_db_lease(kept_db_lease);
                Ok(None)
            }
        }
    }
}

#[cfg(test)]
#[path = "lease_tests.rs"]
mod tests;
