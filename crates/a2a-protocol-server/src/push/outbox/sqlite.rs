// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! [`PushOutbox`] in SQLite (feature `sqlite`). Uses DB clock (`julianday('now')`)
//! and atomic `UPDATE ... RETURNING` claims across processes.

use std::sync::Arc;
use std::time::Duration;

use a2a_protocol_types::error::A2aError;
use sqlx::sqlite::SqlitePool;

use super::body::{Body, context};
use super::{ClaimedDelivery, DeadLetterEntry, Held, NewDelivery, OutboxFuture, PushOutbox};
use crate::metrics::{Metrics, NoopMetrics};
use crate::push::PushConfigCipher;

/// Now, in milliseconds since the Unix epoch, by the database's clock: a
/// macro, so each statement is one `&'static str` (`concat!`), never text
/// formatted at run time.
macro_rules! now_ms {
    () => {
        "CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER)"
    };
}

mod admin;
mod record;
use record::Reserve;
#[cfg(test)]
pub(super) use record::USAGE_READ;

const SCHEMA: [&str; 9] = [
    "CREATE TABLE IF NOT EXISTS a2a_push_outbox (
        seq         INTEGER PRIMARY KEY AUTOINCREMENT,
        delivery_id TEXT    NOT NULL UNIQUE,
        tenant      TEXT    NOT NULL,
        caller      TEXT,
        task_id     TEXT    NOT NULL,
        config_id   TEXT    NOT NULL,
        event       TEXT    NOT NULL,
        ends_turn   INTEGER NOT NULL,
        attempts    INTEGER NOT NULL DEFAULT 0,
        recorded_ms INTEGER NOT NULL,
        due_ms      INTEGER NOT NULL,
        owner       TEXT,
        lease_ms    INTEGER,
        armed       INTEGER NOT NULL DEFAULT 1,
        reservation TEXT,
        log_seq     INTEGER,
        hold_ms            INTEGER,
        bytes              INTEGER,
        dead_lettered_ms   INTEGER,
        dead_letter_reason TEXT
    )",
    "CREATE INDEX IF NOT EXISTS a2a_push_outbox_webhook
        ON a2a_push_outbox (tenant, caller, task_id, config_id, seq)",
    "CREATE INDEX IF NOT EXISTS a2a_push_outbox_reservation
        ON a2a_push_outbox (reservation) WHERE reservation IS NOT NULL",
    // What `held` looks for, without reading a backlog of armed rows.
    "CREATE INDEX IF NOT EXISTS a2a_push_outbox_unarmed
        ON a2a_push_outbox (hold_ms) WHERE armed = 0",
    // Read by nothing since the quota's counts (2026-12-04); kept, as an
    // earlier build's table has it.
    "CREATE INDEX IF NOT EXISTS a2a_push_outbox_tenant ON a2a_push_outbox (tenant, bytes)",
    "CREATE INDEX IF NOT EXISTS a2a_push_outbox_due ON a2a_push_outbox (due_ms)",
    "CREATE INDEX IF NOT EXISTS a2a_push_outbox_owner
        ON a2a_push_outbox (owner) WHERE owner IS NOT NULL",
    "CREATE INDEX IF NOT EXISTS a2a_push_outbox_caller
        ON a2a_push_outbox (caller, seq) WHERE caller IS NOT NULL",
    "CREATE INDEX IF NOT EXISTS a2a_push_outbox_tenant_caller
        ON a2a_push_outbox (substr(tenant, instr(tenant, char(31)) + 1), seq)
        WHERE instr(tenant, char(31)) > 0",
];

/// A [`PushOutbox`] in an SQLite database; see the module documentation.
#[derive(Clone)]
pub struct SqlitePushOutbox {
    pub(super) pool: SqlitePool,
    pub(super) body: Body,
    pub(super) metrics: Arc<dyn Metrics>,
    quota: Option<super::OutboxQuota>,
}

fn to_a2a_error(e: &sqlx::Error) -> A2aError {
    crate::sql_error::sql_error(crate::sql_error::Db::Sqlite, "sqlite push outbox", e)
}

/// Milliseconds in `d`, saturating.
fn millis(d: Duration) -> i64 {
    i64::try_from(d.as_millis()).unwrap_or(i64::MAX)
}

impl SqlitePushOutbox {
    /// Opens (or creates) the database at `url` and its table.
    ///
    /// # Errors
    ///
    /// The database cannot be opened, or the table created.
    pub async fn new(url: &str) -> Result<Self, sqlx::Error> {
        Self::from_pool(crate::sqlite_pool::sqlite_pool(url).await?).await
    }

    /// The outbox on `pool`, creating its table with default [`OutboxQuota`](super::OutboxQuota).
    ///
    /// # Errors
    ///
    /// The table cannot be created.
    pub async fn from_pool(pool: SqlitePool) -> Result<Self, sqlx::Error> {
        sqlx::query(SCHEMA[0]).execute(&pool).await?;
        record::add_columns(&pool).await?;
        for statement in SCHEMA.iter().skip(1).copied() {
            sqlx::query(statement).execute(&pool).await?;
        }
        record::add_usage(&pool).await?;
        Ok(Self {
            pool,
            body: Body::default(),
            metrics: Arc::new(NoopMetrics),
            quota: Some(super::OutboxQuota::default()),
        })
    }

    /// Seals every event body with `cipher`, as the push-config stores seal
    /// configs (`PushConfigCipher`): an event can carry what the task store
    /// encrypts. A store that seals refuses a body it did not seal.
    #[must_use]
    pub fn with_cipher(mut self, cipher: Arc<dyn PushConfigCipher>) -> Self {
        self.body = Body::with_cipher(cipher);
        self
    }
}

impl SqlitePushOutbox {
    /// Records `deliveries` in one transaction, reserved when `reserve` is
    /// given; how many were dropped for the bound.
    async fn insert(
        &self,
        deliveries: Vec<NewDelivery>,
        per_webhook: usize,
        reserve: Option<Reserve<'_>>,
    ) -> a2a_protocol_types::error::A2aResult<usize> {
        let mut bodies = Vec::with_capacity(deliveries.len());
        for d in &deliveries {
            let ctx = context(&d.tenant, d.caller.as_deref(), &d.task_id, &d.delivery_id);
            bodies.push(self.body.encode(&d.event, &ctx).await?);
        }
        // BEGIN IMMEDIATE: the write lock is taken at the start, waiting under the
        // busy timeout. A deferred transaction reads first (`record_one`
        // checks a delivery id) and then upgrades to write, which fails at
        // once with `SQLITE_BUSY` while another connection writes, or with
        // `SQLITE_BUSY_SNAPSHOT` once it has committed: the outbox refused
        // rows it could have taken (2026-11-29).
        let mut tx = crate::sqlite_pool::begin_immediate(&self.pool)
            .await
            .map_err(|e| to_a2a_error(&e))?;
        let (mut dropped, mut added) = (0, std::collections::BTreeMap::new());
        let mut mine_total = super::quota::Usage::default();
        for (d, event) in deliveries.iter().zip(&bodies) {
            let quota = self.quota.map(|q| (q, &mut added, &mut mine_total));
            match Self::record_one(&mut tx, d, event, per_webhook, reserve.as_ref(), quota)
                .await
                .map_err(|e| to_a2a_error(&e))?
            {
                Ok(n) => dropped += n,
                // Rolled back as `tx` drops: nothing of the recording is kept.
                Err((tenant, verdict)) => return Err(super::quota::refusal_for(&tenant, verdict)),
            }
        }
        tx.commit().await.map_err(|e| to_a2a_error(&e))?;
        Ok(dropped)
    }
}

impl PushOutbox for SqlitePushOutbox {
    /// A database file outlives the process; one in memory does not.
    fn durability(&self) -> crate::store::Durability {
        if self.is_process_local() {
            crate::store::Durability::Volatile
        } else {
            crate::store::Durability::Persistent
        }
    }

    fn is_process_local(&self) -> bool {
        crate::sqlite_pool::is_in_memory(&self.pool)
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
                hold_ms: millis(hold),
            }),
        ))
    }

    fn arm<'a>(&'a self, reservation: &'a str) -> OutboxFuture<'a, usize> {
        Box::pin(async move {
            let armed = sqlx::query("UPDATE a2a_push_outbox SET armed = 1 WHERE reservation = ?1")
                .bind(reservation)
                .execute(&self.pool)
                .await
                .map_err(|e| to_a2a_error(&e))?
                .rows_affected();
            Ok(usize::try_from(armed).unwrap_or(usize::MAX))
        })
    }

    fn extend_hold<'a>(&'a self, reservation: &'a str, hold: Duration) -> OutboxFuture<'a, usize> {
        Box::pin(async move {
            let extended = sqlx::query(concat!(
                "UPDATE a2a_push_outbox SET hold_ms = ",
                now_ms!(),
                " + ?2 WHERE reservation = ?1 AND armed = 0"
            ))
            .bind(reservation)
            .bind(millis(hold))
            .execute(&self.pool)
            .await
            .map_err(|e| to_a2a_error(&e))?
            .rows_affected();
            Ok(usize::try_from(extended).unwrap_or(usize::MAX))
        })
    }

    fn release<'a>(&'a self, reservation: &'a str) -> OutboxFuture<'a, ()> {
        Box::pin(async move {
            sqlx::query("DELETE FROM a2a_push_outbox WHERE reservation = ?1 AND armed = 0")
                .bind(reservation)
                .execute(&self.pool)
                .await
                .map_err(|e| to_a2a_error(&e))?;
            Ok(())
        })
    }

    fn held(&self, limit: usize) -> OutboxFuture<'_, Vec<Held>> {
        Box::pin(async move {
            let rows = sqlx::query(concat!(
                "SELECT seq, delivery_id, tenant, caller, task_id, event, log_seq, reservation
                 FROM a2a_push_outbox
                 WHERE seq IN (
                    SELECT MIN(seq) FROM a2a_push_outbox
                    WHERE armed = 0 AND dead_lettered_ms IS NULL AND hold_ms <= ",
                now_ms!(),
                "
                    GROUP BY reservation ORDER BY MIN(seq) LIMIT ?1)
                 ORDER BY seq"
            ))
            .bind(i64::try_from(limit).unwrap_or(i64::MAX))
            .fetch_all(&self.pool)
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
            let rows = sqlx::query(
                "SELECT seq, delivery_id, tenant, caller, task_id, event, log_seq, reservation
                 FROM a2a_push_outbox
                 WHERE seq IN (
                    SELECT MIN(seq) FROM a2a_push_outbox
                    WHERE armed = 0 AND dead_lettered_ms IS NULL
                      AND tenant = ?1 AND caller IS ?2 AND task_id = ?3
                    GROUP BY reservation)
                 ORDER BY seq",
            )
            .bind(tenant)
            .bind(caller)
            .bind(task_id)
            .fetch_all(&self.pool)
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
            let renewed = sqlx::query(concat!(
                "UPDATE a2a_push_outbox SET lease_ms = ",
                now_ms!(),
                " + ?2 WHERE owner = ?1 AND lease_ms > ",
                now_ms!()
            ))
            .bind(owner)
            .bind(millis(lease))
            .execute(&self.pool)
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
            let mut unique = seqs.to_vec();
            unique.sort_unstable();
            unique.dedup();
            let lease_ms = millis(lease);
            let mut renewed = 0usize;
            for chunk in unique.chunks(500) {
                let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(concat!(
                    "UPDATE a2a_push_outbox SET lease_ms = ",
                    now_ms!(),
                    " + "
                ));
                qb.push_bind(lease_ms);
                qb.push(" WHERE owner = ");
                qb.push_bind(owner);
                qb.push(concat!(" AND lease_ms > ", now_ms!(), " AND seq IN ("));
                let mut sep = qb.separated(", ");
                for seq in chunk {
                    sep.push_bind(*seq);
                }
                sep.push_unseparated(")");
                let done = qb
                    .build()
                    .execute(&self.pool)
                    .await
                    .map_err(|e| to_a2a_error(&e))?
                    .rows_affected();
                renewed = renewed.saturating_add(usize::try_from(done).unwrap_or(usize::MAX));
            }
            Ok(renewed)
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
            let rows = sqlx::query(concat!(
                "WITH active AS (
                    SELECT tenant, COUNT(*) AS cnt
                    FROM a2a_push_outbox
                    WHERE dead_lettered_ms IS NULL
                      AND lease_ms > ",
                now_ms!(),
                "
                    GROUP BY tenant
                 ),
                 eligible AS (
                    SELECT o.seq,
                           COALESCE(a.cnt, 0)
                             + ROW_NUMBER() OVER (PARTITION BY o.tenant ORDER BY o.seq) AS rn
                    FROM a2a_push_outbox o
                    LEFT JOIN active a ON a.tenant = o.tenant
                    WHERE o.due_ms <= ",
                now_ms!(),
                "
                      AND o.armed = 1
                      AND o.dead_lettered_ms IS NULL
                      AND (o.lease_ms IS NULL OR o.lease_ms <= ",
                now_ms!(),
                ")
                      AND NOT EXISTS (
                        SELECT 1 FROM a2a_push_outbox e
                        WHERE e.tenant = o.tenant AND e.caller IS o.caller
                          AND e.task_id = o.task_id AND e.config_id = o.config_id
                          AND e.dead_lettered_ms IS NULL
                          AND e.seq < o.seq)
                 )
                 UPDATE a2a_push_outbox SET owner = ?1, lease_ms = ",
                now_ms!(),
                " + ?2
                 WHERE seq IN (
                    SELECT seq FROM eligible
                    ORDER BY rn, seq
                    LIMIT ?3)
                 RETURNING seq, delivery_id, tenant, caller, task_id, config_id, event,
                           ends_turn, attempts, ",
                now_ms!(),
                " - recorded_ms AS age_ms"
            ))
            .bind(owner)
            .bind(millis(lease))
            .bind(i64::try_from(max).unwrap_or(i64::MAX))
            .fetch_all(&self.pool)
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
            sqlx::query("DELETE FROM a2a_push_outbox WHERE seq = ?1")
                .bind(seq)
                .execute(&self.pool)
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
            sqlx::query(concat!(
                "UPDATE a2a_push_outbox
                 SET attempts = attempts + 1, due_ms = ",
                now_ms!(),
                " + ?3, owner = NULL, lease_ms = NULL
                 WHERE seq = ?1 AND owner = ?2"
            ))
            .bind(seq)
            .bind(owner)
            .bind(millis(after))
            .execute(&self.pool)
            .await
            .map_err(|e| to_a2a_error(&e))?;
            Ok(())
        })
    }

    fn pending(&self) -> OutboxFuture<'_, usize> {
        Box::pin(async move {
            let n: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM a2a_push_outbox WHERE dead_lettered_ms IS NULL",
            )
            .fetch_one(&self.pool)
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
