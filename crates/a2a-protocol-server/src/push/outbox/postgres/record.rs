// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Writing rows into the PostgreSQL outbox: per-tenant advisory locks,
//! per-webhook eviction, and batched `unnest` inserts (`F-005`).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Instant;

use super::PostgresPushOutbox;
use super::lease::LEASE_COMMIT_MARGIN;
use super::tracker::QuotaTracker;
use crate::push::outbox::quota::Admit;
use crate::push::outbox::{NewDelivery, OutboxQuota};

/// How a row being inserted was reserved, when it was.
pub(super) struct Reserve<'a> {
    pub(super) id: &'a str,
    pub(super) log_seq: i64,
    pub(super) hold_secs: f64,
}

/// What [`PostgresPushOutbox::record_in`] wrote inside the transaction.
pub(super) struct RecordOutcome {
    pub(super) dropped: usize,
    pub(super) inserted_rows: u64,
    pub(super) inserted_bytes: u64,
}

/// Outcome of one recording transaction attempt.
pub(super) enum RecordVerdict {
    /// All rows fit and were inserted; caller commits `tx`.
    Recorded(RecordOutcome),
    /// A row exceeded `tenant`'s quota; caller rolls back `tx`.
    Refused(String, Admit),
    /// The replica's pre-allocated global lease neared expiry while waiting on
    /// per-tenant locks; caller rolls back `tx` and retries under the global lock.
    LeaseExpired,
}

/// Whether `make_room` evicted an existing DB row or an earlier staged row from
/// the same recording call.
#[derive(Clone, Copy)]
enum Evicted {
    None,
    FromDb(u64),
    FromStaged(u64),
}

enum PreparedQuota {
    None,
    Tracked(QuotaTracker),
    LeaseExpired,
}

fn apply_eviction(
    evicted: Evicted,
    tenant: &str,
    dropped: &mut usize,
    tracker: Option<&mut QuotaTracker>,
) {
    let (freed, from_staged) = match evicted {
        Evicted::None => return,
        Evicted::FromDb(bytes) => (bytes, false),
        Evicted::FromStaged(bytes) => (bytes, true),
    };
    *dropped += 1;
    if let Some(t) = tracker {
        t.note_evicted(tenant, freed, from_staged);
    }
}

/// What the quota reads: a tenant's use and the total, from the counts
/// alone (X4-4). The large-backlog test checks through `EXPLAIN` that it reads
/// no row of the outbox itself.
#[cfg(test)]
pub(in crate::push::outbox) const USAGE_READ: &str =
    "SELECT COALESCE(SUM(rows) FILTER (WHERE scope = 't:' || $1), 0)::BIGINT,
            COALESCE(SUM(bytes) FILTER (WHERE scope = 't:' || $1), 0)::BIGINT,
            COALESCE(SUM(rows) FILTER (WHERE scope LIKE 's:%'), 0)::BIGINT,
            COALESCE(SUM(bytes) FILTER (WHERE scope LIKE 's:%'), 0)::BIGINT
     FROM a2a_push_outbox_usage
     WHERE scope = 't:' || $1 OR scope LIKE 's:%'";

struct StagedRow<'a> {
    delivery: &'a NewDelivery,
    event: &'a str,
    bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct WebhookKey<'a> {
    tenant: &'a str,
    caller: Option<&'a str>,
    task_id: &'a str,
    config_id: &'a str,
}

impl<'a> WebhookKey<'a> {
    fn of(d: &'a NewDelivery) -> Self {
        Self {
            tenant: &d.tenant,
            caller: d.caller.as_deref(),
            task_id: &d.task_id,
            config_id: &d.config_id,
        }
    }
}

async fn load_existing_ids(
    tx: &mut sqlx::PgConnection,
    deliveries: &[NewDelivery],
) -> Result<HashSet<String>, sqlx::Error> {
    let ids: Vec<&str> = deliveries.iter().map(|d| d.delivery_id.as_str()).collect();
    let existing: Vec<String> =
        sqlx::query_scalar("SELECT delivery_id FROM a2a_push_outbox WHERE delivery_id = ANY($1)")
            .bind(&ids)
            .fetch_all(&mut *tx)
            .await?;
    Ok(existing.into_iter().collect())
}

async fn db_webhook_count<'a>(
    tx: &mut sqlx::PgConnection,
    d: &'a NewDelivery,
    key: &WebhookKey<'a>,
    db_counts: &mut HashMap<WebhookKey<'a>, usize>,
) -> Result<usize, sqlx::Error> {
    if let Some(&count) = db_counts.get(key) {
        return Ok(count);
    }
    let waiting: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM a2a_push_outbox
         WHERE tenant = $1 AND caller IS NOT DISTINCT FROM $2
           AND task_id = $3 AND config_id = $4
           AND dead_lettered_at IS NULL",
    )
    .bind(&d.tenant)
    .bind(&d.caller)
    .bind(&d.task_id)
    .bind(&d.config_id)
    .fetch_one(&mut *tx)
    .await?;
    let count = usize::try_from(waiting).unwrap_or(usize::MAX);
    db_counts.insert(key.clone(), count);
    Ok(count)
}

impl PostgresPushOutbox {
    /// Bounds each tenant's rows, and every tenant's together, by `quota`
    /// (X4-4).
    #[must_use]
    pub const fn with_quota(mut self, quota: OutboxQuota) -> Self {
        self.quota = Some(quota);
        self
    }

    /// Bounds no tenant's rows: [`PushOutbox::quota`](crate::push::PushOutbox::quota)
    /// answers `None`.
    #[must_use]
    pub const fn without_quota(mut self) -> Self {
        self.quota = None;
        self
    }

    /// Takes the transaction-scoped global advisory lock used for replica
    /// lease refills and exact global admission when total headroom is tight.
    pub(super) async fn lock_quota(tx: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('a2a_push_outbox_quota', 0))")
            .execute(&mut *tx)
            .await
            .map(|_| ())
    }

    /// Takes per-tenant transaction-scoped advisory locks in deterministic
    /// sorted order so concurrent writers for different tenants never serialize
    /// (`F-005`).
    async fn lock_tenants(
        tx: &mut sqlx::PgConnection,
        tenants: &BTreeSet<&str>,
    ) -> Result<(), sqlx::Error> {
        if tenants.is_empty() {
            return Ok(());
        }
        let ordered: Vec<&str> = tenants.iter().copied().collect();
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended('a2a_push_outbox:' || t, 0))
             FROM unnest($1::text[]) AS t",
        )
        .bind(&ordered)
        .execute(&mut *tx)
        .await
        .map(|_| ())
    }

    async fn make_room<'a>(
        tx: &mut sqlx::PgConnection,
        d: &'a NewDelivery,
        per_webhook: usize,
        reserve: Option<&Reserve<'_>>,
        db_counts: &mut HashMap<WebhookKey<'a>, usize>,
        staged: &mut Vec<StagedRow<'a>>,
    ) -> Result<Option<Evicted>, sqlx::Error> {
        if per_webhook == usize::MAX {
            return Ok(Some(Evicted::None));
        }
        let key = WebhookKey::of(d);
        let db_count = db_webhook_count(tx, d, &key, db_counts).await?;
        let staged_count = staged
            .iter()
            .filter(|row| WebhookKey::of(row.delivery) == key)
            .count();
        if db_count.saturating_add(staged_count) < per_webhook.max(1) {
            return Ok(Some(Evicted::None));
        }
        if db_count > 0 {
            let deleted: Option<i64> = sqlx::query_scalar(
                "DELETE FROM a2a_push_outbox WHERE seq = (
                    SELECT seq FROM a2a_push_outbox
                    WHERE tenant = $1 AND caller IS NOT DISTINCT FROM $2
                      AND task_id = $3 AND config_id = $4 AND NOT ends_turn
                      AND armed AND dead_lettered_at IS NULL
                      AND (lease_until IS NULL OR lease_until <= now())
                    ORDER BY seq LIMIT 1)
                 RETURNING COALESCE(bytes, octet_length(event))::BIGINT",
            )
            .bind(&d.tenant)
            .bind(&d.caller)
            .bind(&d.task_id)
            .bind(&d.config_id)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(freed) = deleted {
                db_counts.insert(key, db_count - 1);
                return Ok(Some(Evicted::FromDb(u64::try_from(freed).unwrap_or(0))));
            }
        }
        if reserve.is_none()
            && let Some(pos) = staged
                .iter()
                .position(|row| WebhookKey::of(row.delivery) == key && !row.delivery.ends_turn)
        {
            let evicted = staged.remove(pos);
            return Ok(Some(Evicted::FromStaged(evicted.bytes)));
        }
        Ok(d.ends_turn.then_some(Evicted::None))
    }

    async fn insert_batch(
        tx: &mut sqlx::PgConnection,
        staged: &[StagedRow<'_>],
        reserve: Option<&Reserve<'_>>,
    ) -> Result<(), sqlx::Error> {
        if staged.is_empty() {
            return Ok(());
        }
        let n = staged.len();
        let (mut delivery_ids, mut tenants, mut callers, mut task_ids) = (
            Vec::with_capacity(n),
            Vec::with_capacity(n),
            Vec::with_capacity(n),
            Vec::with_capacity(n),
        );
        let (mut config_ids, mut events, mut ends_turns, mut bytes) = (
            Vec::with_capacity(n),
            Vec::with_capacity(n),
            Vec::with_capacity(n),
            Vec::with_capacity(n),
        );
        for row in staged {
            delivery_ids.push(row.delivery.delivery_id.as_str());
            tenants.push(row.delivery.tenant.as_str());
            callers.push(row.delivery.caller.as_deref());
            task_ids.push(row.delivery.task_id.as_str());
            config_ids.push(row.delivery.config_id.as_str());
            events.push(row.event);
            ends_turns.push(row.delivery.ends_turn);
            bytes.push(i64::try_from(row.bytes).unwrap_or(i64::MAX));
        }
        sqlx::query(
            "INSERT INTO a2a_push_outbox
                (delivery_id, tenant, caller, task_id, config_id, event, ends_turn,
                 armed, reservation, log_seq, hold_until, bytes)
             SELECT u.delivery_id, u.tenant, u.caller, u.task_id, u.config_id, u.event,
                    u.ends_turn, $8, $9, $10,
                    CASE WHEN $11::float8 IS NULL THEN NULL
                         ELSE now() + make_interval(secs => $11::float8) END,
                    u.bytes
             FROM unnest($1::text[], $2::text[], $3::text[], $4::text[],
                         $5::text[], $6::text[], $7::bool[], $12::bigint[])
                  WITH ORDINALITY AS u(delivery_id, tenant, caller, task_id, config_id,
                                       event, ends_turn, bytes, ord)
             ORDER BY u.ord
             ON CONFLICT (delivery_id) DO NOTHING",
        )
        .bind(&delivery_ids)
        .bind(&tenants)
        .bind(&callers)
        .bind(&task_ids)
        .bind(&config_ids)
        .bind(&events)
        .bind(&ends_turns)
        .bind(reserve.is_none())
        .bind(reserve.map(|r| r.id))
        .bind(reserve.map(|r| r.log_seq))
        .bind(reserve.map(|r| r.hold_secs))
        .bind(&bytes)
        .execute(tx)
        .await?;
        Ok(())
    }

    async fn prepare_quota_tracker(
        tx: &mut sqlx::PgConnection,
        tenants: &BTreeSet<&str>,
        quota: Option<OutboxQuota>,
        lease_expires_at: Option<Instant>,
    ) -> Result<PreparedQuota, sqlx::Error> {
        let Some(q) = quota else {
            return Ok(PreparedQuota::None);
        };
        let lease_held = lease_expires_at.is_some();
        if !lease_held {
            Self::lock_quota(tx).await?;
        }
        Self::lock_tenants(tx, tenants).await?;
        if lease_expires_at
            .is_some_and(|exp| crate::deadline::std_from_now(LEASE_COMMIT_MARGIN) >= exp)
        {
            return Ok(PreparedQuota::LeaseExpired);
        }
        QuotaTracker::load(tx, q, tenants, lease_held)
            .await
            .map(PreparedQuota::Tracked)
    }

    /// Records `deliveries` with their stored `bodies` inside `tx`, under
    /// `quota`: returns dropped/inserted counts, or a refusal/lease-expiry
    /// signal (the caller rolls `tx` back).
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn record_in(
        tx: &mut sqlx::PgConnection,
        deliveries: &[NewDelivery],
        bodies: &[String],
        per_webhook: usize,
        reserve: Option<&Reserve<'_>>,
        quota: Option<OutboxQuota>,
        lease_expires_at: Option<Instant>,
    ) -> Result<RecordVerdict, sqlx::Error> {
        let tenants: BTreeSet<&str> = deliveries.iter().map(|d| d.tenant.as_str()).collect();
        let prepared = Self::prepare_quota_tracker(tx, &tenants, quota, lease_expires_at).await?;
        let mut tracker = match prepared {
            PreparedQuota::None => None,
            PreparedQuota::Tracked(t) => Some(t),
            PreparedQuota::LeaseExpired => return Ok(RecordVerdict::LeaseExpired),
        };
        let mut seen = load_existing_ids(tx, deliveries).await?;
        let mut db_counts: HashMap<WebhookKey<'_>, usize> = HashMap::new();
        let mut staged: Vec<StagedRow<'_>> = Vec::with_capacity(deliveries.len());
        let mut dropped = 0usize;

        for (d, event) in deliveries.iter().zip(bodies) {
            if !seen.insert(d.delivery_id.clone()) {
                continue;
            }
            let Some(evicted) = Self::make_room(
                &mut *tx,
                d,
                per_webhook,
                reserve,
                &mut db_counts,
                &mut staged,
            )
            .await?
            else {
                dropped += 1;
                continue;
            };
            apply_eviction(evicted, &d.tenant, &mut dropped, tracker.as_mut());
            let bytes = u64::try_from(event.len()).unwrap_or(u64::MAX);
            if let Some(t) = tracker.as_mut() {
                let verdict = t.check_and_record(&d.tenant, bytes, d.ends_turn);
                if verdict != Admit::Fits {
                    return Ok(RecordVerdict::Refused(d.tenant.clone(), verdict));
                }
            }
            staged.push(StagedRow {
                delivery: d,
                event,
                bytes,
            });
        }

        let inserted_rows = u64::try_from(staged.len()).unwrap_or(u64::MAX);
        let inserted_bytes = staged
            .iter()
            .fold(0u64, |acc, r| acc.saturating_add(r.bytes));
        Self::insert_batch(&mut *tx, &staged, reserve).await?;
        Ok(RecordVerdict::Recorded(RecordOutcome {
            dropped,
            inserted_rows,
            inserted_bytes,
        }))
    }

    /// Atomically quarantines an undecryptable / corrupt poison-pill row so it
    /// is never re-claimed and never head-of-line blocks subsequent deliveries
    /// for the same webhook (F-008).
    pub(super) async fn quarantine(&self, seq: i64, _task_id: &str, reason: &str) {
        let res = crate::store::pg_retry::retry(self.metrics.as_ref(), || {
            sqlx::query(
                "UPDATE a2a_push_outbox
                 SET dead_lettered_at = now(),
                     dead_letter_reason = $2,
                     owner = NULL,
                     lease_until = NULL
                 WHERE seq = $1 AND dead_lettered_at IS NULL",
            )
            .bind(seq)
            .bind(reason)
            .execute(&self.pool)
        })
        .await;
        match res {
            Ok(done) => {
                if done.rows_affected() > 0 {
                    self.metrics
                        .on_push_delivery(crate::metrics::push_outcome::DEAD_LETTERED);
                }
                trace_warn!(
                    seq,
                    task_id = %_task_id,
                    reason = %reason,
                    "push outbox: poison-pill row dead-lettered"
                );
            }
            Err(_err) => {
                trace_warn!(
                    seq,
                    task_id = %_task_id,
                    error = %_err,
                    "push outbox: failed to dead-letter poison-pill row"
                );
            }
        }
    }

    /// Number of rows currently quarantined in the dead-letter state.
    ///
    /// # Errors
    ///
    /// Returns an error if the count query fails.
    pub async fn dead_lettered(&self) -> a2a_protocol_types::error::A2aResult<usize> {
        let n: i64 = crate::store::pg_retry::retry(self.metrics.as_ref(), || {
            sqlx::query_scalar(
                "SELECT COUNT(*) FROM a2a_push_outbox WHERE dead_lettered_at IS NOT NULL",
            )
            .fetch_one(&self.pool)
        })
        .await
        .map_err(|e| super::to_a2a_error(&e))?;
        Ok(usize::try_from(n).unwrap_or(usize::MAX))
    }
}
