// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Writing rows into the PostgreSQL outbox: the bound per webhook, the
//! quota, the insert, and how a reserved row is marked.

use std::collections::BTreeMap;

use super::PostgresPushOutbox;
use crate::push::outbox::NewDelivery;
use crate::push::outbox::OutboxQuota;
use crate::push::outbox::quota::{Admit, InUse, Usage};

/// How a row being inserted was reserved, when it was.
pub(super) struct Reserve<'a> {
    pub(super) id: &'a str,
    pub(super) log_seq: i64,
    pub(super) hold_secs: f64,
}

/// What the quota reads: a tenant's use and the total, from the counts
/// alone (X4-4). The large-backlog test checks through `EXPLAIN` that it reads
/// no row of the outbox itself.
pub(in crate::push::outbox) const USAGE_READ: &str =
    "SELECT COALESCE(SUM(rows) FILTER (WHERE scope = 't:' || $1), 0)::BIGINT,
            COALESCE(SUM(bytes) FILTER (WHERE scope = 't:' || $1), 0)::BIGINT,
            COALESCE(SUM(rows) FILTER (WHERE scope LIKE 's:%'), 0)::BIGINT,
            COALESCE(SUM(bytes) FILTER (WHERE scope LIKE 's:%'), 0)::BIGINT
     FROM a2a_push_outbox_usage
     WHERE scope = 't:' || $1 OR scope LIKE 's:%'";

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

    /// Takes the transaction-scoped advisory lock every recorder that checks
    /// the quota takes, before it changes a row: a second recorder waits for
    /// this transaction to end and then reads, in statements of its own, what
    /// it committed (X4-4). Rows removed meanwhile only leave more room than
    /// was read. One lock for every tenant, where until 2026-12-04 each tenant
    /// had its own: the total is one bound, so two tenants' recorders may not
    /// both read room for its last row. Taken first, so a recorder never waits
    /// for it holding a count's row lock (a row it removed takes one).
    pub(super) async fn lock_quota(tx: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('a2a_push_outbox_quota', 0))")
            .execute(&mut *tx)
            .await
            .map(|_| ())
    }

    /// What `tenant`'s rows hold and what every tenant's hold, this
    /// transaction's included, from the counts the table's triggers keep in
    /// the transaction that changes a row (`schema.rs`), under
    /// [`lock_quota`](Self::lock_quota).
    async fn usage(
        tx: &mut sqlx::PgConnection,
        tenant: &str,
    ) -> Result<(Usage, Usage), sqlx::Error> {
        let (rows, bytes, total_rows, total_bytes): (i64, i64, i64, i64) =
            sqlx::query_as(USAGE_READ)
                .bind(tenant)
                .fetch_one(&mut *tx)
                .await?;
        let count = |n: i64| u64::try_from(n).unwrap_or(0);
        Ok((
            Usage {
                rows: count(rows),
                bytes: count(bytes),
            },
            Usage {
                rows: count(total_rows),
                bytes: count(total_bytes),
            },
        ))
    }

    /// Makes room under `per_webhook` for one more row of `d`'s webhook: how many
    /// rows it dropped, or `None` when there is nothing to drop and `d` does not
    /// end a turn, so `d` is the row not kept.
    pub(super) async fn make_room(
        tx: &mut sqlx::PgConnection,
        d: &NewDelivery,
        per_webhook: usize,
    ) -> Result<Option<usize>, sqlx::Error> {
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
        if usize::try_from(waiting).unwrap_or(usize::MAX) < per_webhook.max(1) {
            return Ok(Some(0));
        }
        let removed = sqlx::query(
            "DELETE FROM a2a_push_outbox WHERE seq = (
                SELECT seq FROM a2a_push_outbox
                WHERE tenant = $1 AND caller IS NOT DISTINCT FROM $2
                  AND task_id = $3 AND config_id = $4 AND NOT ends_turn
                  AND armed AND dead_lettered_at IS NULL
                  AND (lease_until IS NULL OR lease_until <= now())
                ORDER BY seq LIMIT 1)",
        )
        .bind(&d.tenant)
        .bind(&d.caller)
        .bind(&d.task_id)
        .bind(&d.config_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if removed == 0 && !d.ends_turn {
            return Ok(None);
        }
        Ok(Some(usize::try_from(removed).unwrap_or(0)))
    }

    /// Inserts one row of `d` with its stored `event` and its size, reserved
    /// under `reserve` if given.
    async fn insert_row(
        tx: &mut sqlx::PgConnection,
        d: &NewDelivery,
        event: &str,
        reserve: Option<&Reserve<'_>>,
        bytes: u64,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO a2a_push_outbox
                (delivery_id, tenant, caller, task_id, config_id, event, ends_turn,
                 armed, reservation, log_seq, hold_until, bytes)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10,
                     CASE WHEN $11::float8 IS NULL THEN NULL
                          ELSE now() + make_interval(secs => $11::float8) END, $12)
             ON CONFLICT (delivery_id) DO NOTHING",
        )
        .bind(&d.delivery_id)
        .bind(&d.tenant)
        .bind(&d.caller)
        .bind(&d.task_id)
        .bind(&d.config_id)
        .bind(event)
        .bind(d.ends_turn)
        .bind(reserve.is_none())
        .bind(reserve.map(|r| r.id))
        .bind(reserve.map(|r| r.log_seq))
        .bind(reserve.map(|r| r.hold_secs))
        .bind(i64::try_from(bytes).unwrap_or(i64::MAX))
        .execute(tx)
        .await?;
        Ok(())
    }

    /// Records `deliveries` with their stored `bodies` inside `tx`, under
    /// `quota`: how many rows were dropped, or the tenant of a row that does
    /// not fit and whether it ever could, and then the caller rolls `tx` back.
    pub(super) async fn record_in(
        tx: &mut sqlx::PgConnection,
        deliveries: &[NewDelivery],
        bodies: &[String],
        per_webhook: usize,
        reserve: Option<&Reserve<'_>>,
        quota: Option<OutboxQuota>,
    ) -> Result<Result<usize, (String, Admit)>, sqlx::Error> {
        let (mut dropped, mut added) = (0, BTreeMap::<String, Usage>::new());
        let mut mine_total = Usage::default();
        if quota.is_some() {
            Self::lock_quota(tx).await?;
        }
        for (d, event) in deliveries.iter().zip(bodies) {
            // Recorded already (an id is a row's identity): left as it is.
            let present: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM a2a_push_outbox WHERE delivery_id = $1")
                    .bind(&d.delivery_id)
                    .fetch_one(&mut *tx)
                    .await?;
            if present > 0 {
                continue;
            }
            let Some(made) = Self::make_room(&mut *tx, d, per_webhook).await? else {
                // Nothing to drop, and this row does not end a turn: it is the one dropped.
                dropped += 1;
                continue;
            };
            dropped += made;
            let bytes = u64::try_from(event.len()).unwrap_or(u64::MAX);
            if let Some(quota) = quota {
                let mine = added.get(&d.tenant).copied().unwrap_or_default();
                let (tenant, total) = Self::usage(tx, &d.tenant).await?;
                let held = InUse {
                    tenant,
                    total,
                    mine,
                    mine_total,
                };
                let verdict = quota.admit(held, bytes, d.ends_turn);
                if verdict != Admit::Fits {
                    return Ok(Err((d.tenant.clone(), verdict)));
                }
                added.insert(d.tenant.clone(), mine.plus(bytes));
                mine_total = mine_total.plus(bytes);
            }
            Self::insert_row(&mut *tx, d, event, reserve, bytes).await?;
        }
        Ok(Ok(dropped))
    }

    /// Atomically quarantines an undecryptable / corrupt poison-pill row so it
    /// is never re-claimed and never head-of-line blocks subsequent deliveries
    /// for the same webhook (F-008).
    pub(super) async fn quarantine(&self, seq: i64, task_id: &str, reason: &str) {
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
                    task_id = %task_id,
                    reason = %reason,
                    "push outbox: poison-pill row dead-lettered"
                );
            }
            Err(_err) => {
                trace_warn!(
                    seq,
                    task_id = %task_id,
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
