// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! [`PushOutbox`] in PostgreSQL (feature `postgres`), shared by every replica
//! that opens it.
//!
//! The clock is the database's (`now()`), so replicas whose clocks disagree
//! agree on what is due and whose lease has run out (audit E-F16, E-F17). A
//! claim is one `UPDATE` over a `FOR UPDATE SKIP LOCKED` selection: two
//! replicas claiming at once take different rows, and neither waits for the
//! other. A webhook's later row is not claimable while an earlier one exists,
//! locked or not, so its events go out in order from whichever replica.
//!
//! Every statement runs under `store::pg_retry`: a claim and a record are
//! `checked` (a second run could claim or record twice), the rest `retry`.

use std::sync::Arc;
use std::time::Duration;

use a2a_protocol_types::error::A2aError;
use sqlx::Row as _;
use sqlx::postgres::PgPool;

use super::body::{Body, context};
use super::{ClaimedDelivery, DeadLetterEntry, Held, NewDelivery, OutboxFuture, PushOutbox};
use crate::metrics::{Metrics, NoopMetrics};
use crate::push::PushConfigCipher;
use crate::store::pg_retry;

mod admin;
mod lease;
mod record;
use record::Reserve;
#[cfg(test)]
pub(super) use record::USAGE_READ;
mod schema;
use schema::SCHEMA;
mod tracker;

/// A [`PushOutbox`] in a PostgreSQL database; see the module documentation.
#[derive(Clone)]
pub struct PostgresPushOutbox {
    pub(super) pool: PgPool,
    pub(super) body: Body,
    pub(super) metrics: Arc<dyn Metrics>,
    pub(super) quota: Option<super::OutboxQuota>,
    lease: Arc<lease::LeaseState>,
}

impl std::fmt::Debug for PostgresPushOutbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PostgresPushOutbox")
            .field("body", &self.body)
            .finish_non_exhaustive()
    }
}

fn to_a2a_error(e: &sqlx::Error) -> A2aError {
    crate::sql_error::sql_error(crate::sql_error::Db::Postgres, "postgres push outbox", e)
}

const fn seconds(d: Duration) -> f64 {
    d.as_secs_f64()
}

impl PostgresPushOutbox {
    /// Opens a pool of [`DEFAULT_POOL_SIZE`](crate::store::DEFAULT_POOL_SIZE)
    /// connections to `url`, with the task stores' options
    /// (`store::pg_retry`), and creates the table under the crate's schema
    /// lock.
    ///
    /// # Errors
    ///
    /// The database cannot be reached, or the table created.
    pub async fn new(url: &str) -> Result<Self, sqlx::Error> {
        // sqlx's default pool size, 10: `DEFAULT_POOL_SIZE`, as every store's.
        let pool = pg_retry::pool_options().connect(url).await?;
        Self::from_pool(pool).await
    }

    /// The outbox on `pool`, creating its table, keeping
    /// [`OutboxQuota::default`](super::OutboxQuota) per tenant unless told
    /// otherwise ([`with_quota`](Self::with_quota)). The pool should have the
    /// task stores' options (`pg_retry::pool_options`), as
    /// [`new`](Self::new)'s does, or a ping before every statement.
    ///
    /// # Errors
    ///
    /// The table cannot be created.
    pub async fn from_pool(pool: PgPool) -> Result<Self, sqlx::Error> {
        crate::store::pg_schema::apply(&pool, &SCHEMA).await?;
        Ok(Self {
            pool,
            body: Body::default(),
            metrics: Arc::new(NoopMetrics),
            quota: Some(super::OutboxQuota::default()),
            lease: Arc::new(lease::LeaseState::new()),
        })
    }

    /// Seals every event body with `cipher`; see
    /// [`SqlitePushOutbox::with_cipher`](super::SqlitePushOutbox).
    #[must_use]
    pub fn with_cipher(mut self, cipher: Arc<dyn PushConfigCipher>) -> Self {
        self.body = Body::with_cipher(cipher);
        self
    }

    /// Reports a statement run again after a lost connection to `metrics`
    /// (`Metrics::on_store_retry`).
    #[must_use]
    pub fn with_metrics(mut self, metrics: Arc<dyn Metrics>) -> Self {
        self.metrics = metrics;
        self
    }

    /// The reservations `rows` name, their events opened; one that does not open
    /// is left in place and said so.
    async fn read_held(&self, rows: &[sqlx::postgres::PgRow]) -> Vec<Held> {
        let mut held = Vec::with_capacity(rows.len());
        for row in rows {
            let (tenant, caller, task_id, delivery_id): (String, Option<String>, String, String) = (
                row.get("tenant"),
                row.get("caller"),
                row.get("task_id"),
                row.get("delivery_id"),
            );
            let ctx = context(&tenant, caller.as_deref(), &task_id, &delivery_id);
            let seq: i64 = row.get("seq");
            let event = match self.body.decode(row.get::<&str, _>("event"), &ctx).await {
                Ok(event) => event,
                Err(super::body::DecodeError::Poison(err)) => {
                    self.quarantine(seq, &task_id, &err.to_string()).await;
                    continue;
                }
                Err(_err) => {
                    trace_warn!(
                        task_id = %task_id,
                        error = %_err,
                        "push outbox: a reserved row's event could not be read; it is left"
                    );
                    continue;
                }
            };
            held.push(Held {
                reservation: row.get("reservation"),
                tenant,
                caller,
                task_id,
                log_seq: u64::try_from(row.get::<i64, _>("log_seq")).unwrap_or(0),
                event,
            });
        }
        held
    }

    /// Releases a newly claimed row's lease immediately when decoding failed
    /// with a transient error or configuration mismatch.
    async fn release_claim(&self, seq: i64, owner: &str, _task_id: &str) {
        let res = pg_retry::retry(self.metrics.as_ref(), || {
            sqlx::query(
                "UPDATE a2a_push_outbox
                 SET owner = NULL, lease_until = NULL
                 WHERE seq = $1 AND owner = $2",
            )
            .bind(seq)
            .bind(owner)
            .execute(&self.pool)
        })
        .await;
        if let Err(_err) = res {
            trace_warn!(
                seq,
                task_id = %_task_id,
                error = %_err,
                "push outbox: failed to release lease on unreadable row"
            );
        }
    }

    /// One claimed row, read; `None`, said so, for a row whose event does
    /// not open.
    async fn read(&self, row: &sqlx::postgres::PgRow, owner: &str) -> Option<ClaimedDelivery> {
        let (tenant, caller, task_id, delivery_id): (String, Option<String>, String, String) = (
            row.get("tenant"),
            row.get("caller"),
            row.get("task_id"),
            row.get("delivery_id"),
        );
        let ctx = context(&tenant, caller.as_deref(), &task_id, &delivery_id);
        let seq: i64 = row.get("seq");
        let event = match self.body.decode(row.get::<&str, _>("event"), &ctx).await {
            Ok(event) => event,
            Err(super::body::DecodeError::Poison(err)) => {
                self.quarantine(seq, &task_id, &err.to_string()).await;
                return None;
            }
            Err(
                super::body::DecodeError::ConfigMismatch(_err)
                | super::body::DecodeError::Transient(_err),
            ) => {
                trace_warn!(
                    task_id = %task_id,
                    error = %_err,
                    "push outbox: a row's event could not be read; releasing lease"
                );
                self.release_claim(seq, owner, &task_id).await;
                return None;
            }
        };
        Some(ClaimedDelivery {
            seq,
            attempts: u32::try_from(row.get::<i32, _>("attempts")).unwrap_or(0),
            age: Duration::try_from_secs_f64(row.get::<f64, _>("age_secs")).unwrap_or_default(),
            delivery: NewDelivery {
                delivery_id,
                tenant,
                caller,
                task_id,
                config_id: row.get("config_id"),
                event,
                ends_turn: row.get("ends_turn"),
            },
        })
    }
}

impl PushOutbox for PostgresPushOutbox {
    /// The database outlives the process, and every replica reads it.
    fn durability(&self) -> crate::store::Durability {
        crate::store::Durability::Persistent
    }

    fn quota(&self) -> Option<super::OutboxQuota> {
        self.quota
    }

    fn record(&self, deliveries: Vec<NewDelivery>, per_webhook: usize) -> OutboxFuture<'_, usize> {
        Box::pin(self.insert(deliveries, per_webhook, None))
    }

    fn supports_reservations(&self) -> bool {
        true
    }

    fn reserve<'a>(
        &'a self,
        reservation: &'a str,
        log_seq: u64,
        deliveries: Vec<NewDelivery>,
        per_webhook: usize,
        hold: Duration,
    ) -> OutboxFuture<'a, usize> {
        Box::pin(self.insert(
            deliveries,
            per_webhook,
            Some(Reserve {
                id: reservation,
                log_seq: i64::try_from(log_seq).unwrap_or(i64::MAX),
                hold_secs: seconds(hold),
            }),
        ))
    }

    fn arm<'a>(&'a self, reservation: &'a str) -> OutboxFuture<'a, usize> {
        Box::pin(async move {
            // Idempotent: a second run matches the same rows.
            let armed = pg_retry::retry(self.metrics.as_ref(), || {
                sqlx::query("UPDATE a2a_push_outbox SET armed = TRUE WHERE reservation = $1")
                    .bind(reservation)
                    .execute(&self.pool)
            })
            .await
            .map_err(|e| to_a2a_error(&e))?
            .rows_affected();
            Ok(usize::try_from(armed).unwrap_or(usize::MAX))
        })
    }

    fn extend_hold<'a>(&'a self, reservation: &'a str, hold: Duration) -> OutboxFuture<'a, usize> {
        Box::pin(async move {
            // Idempotent: a second run moves the same rows to a later time.
            let extended = pg_retry::retry(self.metrics.as_ref(), || {
                sqlx::query(
                    "UPDATE a2a_push_outbox
                     SET hold_until = now() + make_interval(secs => $2::float8)
                     WHERE reservation = $1 AND NOT armed",
                )
                .bind(reservation)
                .bind(seconds(hold))
                .execute(&self.pool)
            })
            .await
            .map_err(|e| to_a2a_error(&e))?
            .rows_affected();
            Ok(usize::try_from(extended).unwrap_or(usize::MAX))
        })
    }

    fn release<'a>(&'a self, reservation: &'a str) -> OutboxFuture<'a, ()> {
        Box::pin(async move {
            pg_retry::retry(self.metrics.as_ref(), || {
                sqlx::query("DELETE FROM a2a_push_outbox WHERE reservation = $1 AND NOT armed")
                    .bind(reservation)
                    .execute(&self.pool)
            })
            .await
            .map_err(|e| to_a2a_error(&e))?;
            Ok(())
        })
    }

    fn held(&self, limit: usize) -> OutboxFuture<'_, Vec<Held>> {
        Box::pin(async move {
            let rows = pg_retry::retry(self.metrics.as_ref(), || {
                sqlx::query(
                    "SELECT seq, delivery_id, tenant, caller, task_id, event, log_seq, reservation
                     FROM a2a_push_outbox
                     WHERE seq IN (
                        SELECT MIN(seq) FROM a2a_push_outbox
                        WHERE NOT armed AND dead_lettered_at IS NULL AND hold_until <= now()
                        GROUP BY reservation ORDER BY MIN(seq) LIMIT $1)
                     ORDER BY seq",
                )
                .bind(i64::try_from(limit).unwrap_or(i64::MAX))
                .fetch_all(&self.pool)
            })
            .await
            .map_err(|e| to_a2a_error(&e))?;
            Ok(self.read_held(&rows).await)
        })
    }

    fn held_for_task<'a>(
        &'a self,
        tenant: &'a str,
        caller: Option<&'a str>,
        task_id: &'a str,
    ) -> OutboxFuture<'a, Vec<Held>> {
        Box::pin(async move {
            let rows = pg_retry::retry(self.metrics.as_ref(), || {
                sqlx::query(
                    "SELECT seq, delivery_id, tenant, caller, task_id, event, log_seq, reservation
                     FROM a2a_push_outbox
                     WHERE seq IN (
                        SELECT MIN(seq) FROM a2a_push_outbox
                        WHERE NOT armed AND dead_lettered_at IS NULL AND tenant = $1
                          AND caller IS NOT DISTINCT FROM $2 AND task_id = $3
                        GROUP BY reservation)
                     ORDER BY seq",
                )
                .bind(tenant)
                .bind(caller)
                .bind(task_id)
                .fetch_all(&self.pool)
            })
            .await
            .map_err(|e| to_a2a_error(&e))?;
            Ok(self.read_held(&rows).await)
        })
    }

    fn supports_renewal(&self) -> bool {
        true
    }

    fn renew<'a>(&'a self, owner: &'a str, lease: Duration) -> OutboxFuture<'a, usize> {
        Box::pin(async move {
            // Idempotent: a second run sets the same end.
            let renewed = pg_retry::retry(self.metrics.as_ref(), || {
                sqlx::query(
                    "UPDATE a2a_push_outbox
                     SET lease_until = now() + make_interval(secs => $2)
                     WHERE owner = $1 AND lease_until > now()",
                )
                .bind(owner)
                .bind(seconds(lease))
                .execute(&self.pool)
            })
            .await
            .map_err(|e| to_a2a_error(&e))?
            .rows_affected();
            Ok(usize::try_from(renewed).unwrap_or(usize::MAX))
        })
    }

    fn renew_seqs<'a>(
        &'a self,
        owner: &'a str,
        seqs: &'a [i64],
        lease: Duration,
    ) -> OutboxFuture<'a, usize> {
        Box::pin(async move {
            if seqs.is_empty() {
                return Ok(0);
            }
            let renewed = pg_retry::retry(self.metrics.as_ref(), || {
                sqlx::query(
                    "UPDATE a2a_push_outbox
                     SET lease_until = now() + make_interval(secs => $2)
                     WHERE owner = $1 AND seq = ANY($3) AND lease_until > now()",
                )
                .bind(owner)
                .bind(seconds(lease))
                .bind(seqs)
                .execute(&self.pool)
            })
            .await
            .map_err(|e| to_a2a_error(&e))?
            .rows_affected();
            Ok(usize::try_from(renewed).unwrap_or(usize::MAX))
        })
    }

    fn claim<'a>(
        &'a self,
        owner: &'a str,
        max: usize,
        lease: Duration,
    ) -> OutboxFuture<'a, Vec<ClaimedDelivery>> {
        Box::pin(async move {
            if max == 0 {
                return Ok(Vec::new());
            }
            let rows = pg_retry::checked(
                sqlx::query(
                    "WITH active AS (
                        SELECT tenant, COUNT(*) AS cnt
                        FROM a2a_push_outbox
                        WHERE dead_lettered_at IS NULL
                          AND lease_until > now()
                        GROUP BY tenant
                     ),
                     eligible AS MATERIALIZED (
                        SELECT o.seq,
                               COALESCE(a.cnt, 0)
                                 + ROW_NUMBER() OVER (PARTITION BY o.tenant ORDER BY o.seq) AS rn
                        FROM a2a_push_outbox o
                        LEFT JOIN active a ON a.tenant = o.tenant
                        WHERE o.due_at <= now() AND o.armed
                          AND o.dead_lettered_at IS NULL
                          AND (o.lease_until IS NULL OR o.lease_until <= now())
                          AND NOT EXISTS (
                            SELECT 1 FROM a2a_push_outbox e
                            WHERE e.tenant = o.tenant
                              AND e.caller IS NOT DISTINCT FROM o.caller
                              AND e.task_id = o.task_id AND e.config_id = o.config_id
                              AND e.dead_lettered_at IS NULL
                              AND e.seq < o.seq)
                     ),
                     picked AS (
                        SELECT t.seq
                        FROM a2a_push_outbox t
                        JOIN eligible e ON e.seq = t.seq
                        WHERE t.due_at <= now() AND t.armed
                          AND t.dead_lettered_at IS NULL
                          AND (t.lease_until IS NULL OR t.lease_until <= now())
                        ORDER BY e.rn, t.seq
                        LIMIT $3
                        FOR UPDATE OF t SKIP LOCKED
                     )
                     UPDATE a2a_push_outbox
                     SET owner = $1, lease_until = now() + make_interval(secs => $2)
                     FROM picked
                     WHERE a2a_push_outbox.seq = picked.seq
                     RETURNING a2a_push_outbox.seq, delivery_id, tenant, caller, task_id,
                               config_id, event, ends_turn, attempts,
                               EXTRACT(EPOCH FROM now() - recorded_at)::float8 AS age_secs",
                )
                .bind(owner)
                .bind(seconds(lease))
                .bind(i64::try_from(max).unwrap_or(i64::MAX))
                .fetch_all(&self.pool),
            )
            .await
            .map_err(|e| to_a2a_error(&e))?;
            let mut claimed = Vec::with_capacity(rows.len());
            for row in &rows {
                if let Some(read) = self.read(row, owner).await {
                    claimed.push(read);
                }
            }
            claimed.sort_by_key(|c| c.seq);
            Ok(claimed)
        })
    }

    fn complete(&self, seq: i64) -> OutboxFuture<'_, ()> {
        Box::pin(async move {
            pg_retry::retry(self.metrics.as_ref(), || {
                sqlx::query("DELETE FROM a2a_push_outbox WHERE seq = $1")
                    .bind(seq)
                    .execute(&self.pool)
            })
            .await
            .map_err(|e| to_a2a_error(&e))?;
            Ok(())
        })
    }

    fn retry_after<'a>(
        &'a self,
        seq: i64,
        owner: &'a str,
        after: Duration,
    ) -> OutboxFuture<'a, ()> {
        Box::pin(async move {
            // A second run finds the row released and changes nothing.
            pg_retry::retry(self.metrics.as_ref(), || {
                sqlx::query(
                    "UPDATE a2a_push_outbox
                     SET attempts = attempts + 1,
                         due_at = now() + make_interval(secs => $3),
                         owner = NULL, lease_until = NULL
                     WHERE seq = $1 AND owner = $2",
                )
                .bind(seq)
                .bind(owner)
                .bind(seconds(after))
                .execute(&self.pool)
            })
            .await
            .map_err(|e| to_a2a_error(&e))?;
            Ok(())
        })
    }

    fn pending(&self) -> OutboxFuture<'_, usize> {
        Box::pin(async move {
            let n: i64 = pg_retry::retry(self.metrics.as_ref(), || {
                sqlx::query_scalar(
                    "SELECT COUNT(*) FROM a2a_push_outbox WHERE dead_lettered_at IS NULL",
                )
                .fetch_one(&self.pool)
            })
            .await
            .map_err(|e| to_a2a_error(&e))?;
            Ok(usize::try_from(n).unwrap_or(usize::MAX))
        })
    }

    fn seals_content(&self) -> bool {
        self.body.is_sealed()
    }

    fn list_dead_letter(&self, limit: usize) -> OutboxFuture<'_, Vec<DeadLetterEntry>> {
        Box::pin(self.list_dead_letter_impl(limit))
    }

    fn replay_dead_letter(&self, seq: i64) -> OutboxFuture<'_, bool> {
        Box::pin(self.replay_dead_letter_impl(seq))
    }

    fn purge_dead_letter(&self, seq: i64) -> OutboxFuture<'_, bool> {
        Box::pin(self.purge_dead_letter_impl(seq))
    }

    fn erase_caller<'a>(&'a self, caller: &'a str) -> OutboxFuture<'a, u64> {
        Box::pin(self.erase_caller_impl(caller))
    }

    fn export_caller<'a>(&'a self, caller: &'a str) -> OutboxFuture<'a, Vec<NewDelivery>> {
        Box::pin(self.export_caller_impl(caller))
    }
}
