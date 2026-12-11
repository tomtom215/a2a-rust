// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Writing rows into the SQLite outbox: the bound per webhook, the quota, the insert, and how a reserved row is marked.

use std::collections::BTreeMap;

use super::SqlitePushOutbox;
use crate::push::outbox::NewDelivery;
use crate::push::outbox::OutboxQuota;
use crate::push::outbox::quota::{Admit, InUse, Usage};

/// The columns of the two-phase record (audit H14) and of the quota (X4-4),
/// added to a table an earlier build of this outbox created without them.
/// `SQLite` has no `ADD COLUMN IF NOT EXISTS`, so each is looked for first.
const ADDED_COLUMNS: [(&str, &str); 7] = [
    (
        "armed",
        "ALTER TABLE a2a_push_outbox ADD COLUMN armed INTEGER NOT NULL DEFAULT 1",
    ),
    (
        "reservation",
        "ALTER TABLE a2a_push_outbox ADD COLUMN reservation TEXT",
    ),
    (
        "log_seq",
        "ALTER TABLE a2a_push_outbox ADD COLUMN log_seq INTEGER",
    ),
    (
        "hold_ms",
        "ALTER TABLE a2a_push_outbox ADD COLUMN hold_ms INTEGER",
    ),
    // `NULL` in a row an earlier build wrote: counted as its body's length.
    (
        "bytes",
        "ALTER TABLE a2a_push_outbox ADD COLUMN bytes INTEGER",
    ),
    (
        "dead_lettered_ms",
        "ALTER TABLE a2a_push_outbox ADD COLUMN dead_lettered_ms INTEGER",
    ),
    (
        "dead_letter_reason",
        "ALTER TABLE a2a_push_outbox ADD COLUMN dead_letter_reason TEXT",
    ),
];

/// Adds to the table the columns of [`ADDED_COLUMNS`] it lacks.
pub(super) async fn add_columns(pool: &sqlx::SqlitePool) -> Result<(), sqlx::Error> {
    for (column, alter) in ADDED_COLUMNS {
        let present: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pragma_table_info('a2a_push_outbox') WHERE name = ?1",
        )
        .bind(column)
        .fetch_one(pool)
        .await?;
        if present == 0 {
            sqlx::query(alter).execute(pool).await?;
        }
    }
    Ok(())
}

/// A row's stored size: its `bytes`, or for a row an earlier build wrote, its
/// body's length.
macro_rules! row_bytes {
    ($row:literal) => {
        concat!(
            "COALESCE(",
            $row,
            ".bytes, length(CAST(",
            $row,
            ".event AS BLOB)))"
        )
    };
}

/// Adds `$sign` rows of `$row` (`NEW` or `OLD`) to the counts of its tenant
/// (`t:tenant`) and of the total (`*`).
macro_rules! count {
    ($row:literal, $sign:literal) => {
        concat!(
            "INSERT INTO a2a_push_outbox_usage (scope, rows, bytes) VALUES ('*', ",
            $sign,
            ", ",
            $sign,
            " * ",
            row_bytes!($row),
            "), ('t:' || ",
            $row,
            ".tenant, ",
            $sign,
            ", ",
            $sign,
            " * ",
            row_bytes!($row),
            ") ON CONFLICT (scope) DO UPDATE ",
            "SET rows = rows + excluded.rows, bytes = bytes + excluded.bytes;"
        )
    };
}

/// The counts the quota reads (X4-4), kept by triggers in the transaction
/// that changes a row, so they never differ from the rows, a replica of an
/// earlier build included.
const USAGE: [&str; 4] = [
    concat!(
        "CREATE TRIGGER a2a_push_outbox_usage_insert AFTER INSERT ON a2a_push_outbox ",
        "WHEN NEW.dead_lettered_ms IS NULL BEGIN ",
        count!("NEW", "1"),
        " END"
    ),
    concat!(
        "CREATE TRIGGER a2a_push_outbox_usage_delete AFTER DELETE ON a2a_push_outbox ",
        "WHEN OLD.dead_lettered_ms IS NULL BEGIN ",
        count!("OLD", "-1"),
        " END"
    ),
    concat!(
        "CREATE TRIGGER a2a_push_outbox_usage_update_old ",
        "AFTER UPDATE OF tenant, bytes, event, dead_lettered_ms ON a2a_push_outbox ",
        "WHEN OLD.dead_lettered_ms IS NULL BEGIN ",
        count!("OLD", "-1"),
        " END"
    ),
    concat!(
        "CREATE TRIGGER a2a_push_outbox_usage_update_new ",
        "AFTER UPDATE OF tenant, bytes, event, dead_lettered_ms ON a2a_push_outbox ",
        "WHEN NEW.dead_lettered_ms IS NULL BEGIN ",
        count!("NEW", "1"),
        " END"
    ),
];

/// Makes the counts and their triggers, once, from the rows there then. The
/// write lock (`BEGIN IMMEDIATE`) keeps every writer out until it commits.
pub(super) async fn add_usage(pool: &sqlx::SqlitePool) -> Result<(), sqlx::Error> {
    let mut tx = crate::sqlite_pool::begin_immediate(pool).await?;
    let up_to_date: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master
         WHERE type = 'trigger' AND name = 'a2a_push_outbox_usage_update_new'",
    )
    .fetch_one(&mut *tx)
    .await?;
    if up_to_date == 0 {
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS a2a_push_outbox_usage (
                scope TEXT    PRIMARY KEY,
                rows  INTEGER NOT NULL,
                bytes INTEGER NOT NULL
            )",
        )
        .execute(&mut *tx)
        .await?;
        for drop_stmt in [
            "DROP TRIGGER IF EXISTS a2a_push_outbox_usage_insert",
            "DROP TRIGGER IF EXISTS a2a_push_outbox_usage_delete",
            "DROP TRIGGER IF EXISTS a2a_push_outbox_usage_update",
            "DROP TRIGGER IF EXISTS a2a_push_outbox_usage_update_old",
            "DROP TRIGGER IF EXISTS a2a_push_outbox_usage_update_new",
        ] {
            sqlx::query(drop_stmt).execute(&mut *tx).await?;
        }
        sqlx::query("DELETE FROM a2a_push_outbox_usage")
            .execute(&mut *tx)
            .await?;
        for statement in USAGE {
            sqlx::query(statement).execute(&mut *tx).await?;
        }
        sqlx::query(concat!(
            "INSERT INTO a2a_push_outbox_usage (scope, rows, bytes)
             SELECT '*', COUNT(*), COALESCE(SUM(",
            row_bytes!("o"),
            "), 0) FROM a2a_push_outbox o WHERE o.dead_lettered_ms IS NULL
             UNION ALL
             SELECT 't:' || o.tenant, COUNT(*), COALESCE(SUM(",
            row_bytes!("o"),
            "), 0) FROM a2a_push_outbox o WHERE o.dead_lettered_ms IS NULL GROUP BY o.tenant"
        ))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}

/// How a row being inserted was reserved, when it was.
pub(super) struct Reserve<'a> {
    pub(super) id: &'a str,
    pub(super) log_seq: i64,
    pub(super) hold_ms: i64,
}

/// What the quota reads: a tenant's use and the total, from the counts
/// alone (X4-4). The large-backlog test checks through `EXPLAIN` that it reads
/// no row of the outbox itself.
pub(in crate::push::outbox) const USAGE_READ: &str =
    "SELECT COALESCE(SUM(CASE WHEN scope = '*' THEN 0 ELSE rows END), 0),
            COALESCE(SUM(CASE WHEN scope = '*' THEN 0 ELSE bytes END), 0),
            COALESCE(SUM(CASE WHEN scope = '*' THEN rows ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN scope = '*' THEN bytes ELSE 0 END), 0)
     FROM a2a_push_outbox_usage WHERE scope IN ('*', 't:' || ?1)";

impl std::fmt::Debug for SqlitePushOutbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlitePushOutbox")
            .field("body", &self.body)
            .finish_non_exhaustive()
    }
}

impl SqlitePushOutbox {
    /// Reports poison-pill dead-letter outcomes to `metrics`.
    #[must_use]
    pub fn with_metrics(mut self, metrics: std::sync::Arc<dyn crate::metrics::Metrics>) -> Self {
        self.metrics = metrics;
        self
    }

    /// Atomically quarantines an undecryptable / corrupt poison-pill row so it
    /// is never re-claimed and never head-of-line blocks subsequent deliveries
    /// for the same webhook (F-008).
    pub(super) async fn quarantine(&self, seq: i64, _task_id: &str, reason: &str) {
        let res = sqlx::query(concat!(
            "UPDATE a2a_push_outbox
             SET dead_lettered_ms = ",
            now_ms!(),
            ", dead_letter_reason = ?2, owner = NULL, lease_ms = NULL
             WHERE seq = ?1 AND dead_lettered_ms IS NULL"
        ))
        .bind(seq)
        .bind(reason)
        .execute(&self.pool)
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
        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM a2a_push_outbox WHERE dead_lettered_ms IS NOT NULL",
        )
        .fetch_one(&self.pool)
        .await
        .map_err(|e| super::to_a2a_error(&e))?;
        Ok(usize::try_from(n).unwrap_or(usize::MAX))
    }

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

    /// What `tenant`'s rows hold and what every tenant's hold, this
    /// transaction's included, from the counts the triggers keep
    /// ([`add_usage`]). The transaction holds the write lock (`BEGIN
    /// IMMEDIATE`), so no other recorder writes between this read and the
    /// insert.
    async fn usage(
        tx: &mut sqlx::SqliteConnection,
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

    /// Makes room under `per_webhook` for one more row of `d`'s webhook: how
    /// many rows it dropped, or `None` when there is nothing to drop and `d`
    /// does not end a turn, so `d` is the row not kept.
    pub(super) async fn make_room(
        tx: &mut sqlx::SqliteConnection,
        d: &NewDelivery,
        per_webhook: usize,
    ) -> Result<Option<usize>, sqlx::Error> {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM a2a_push_outbox
             WHERE tenant = ?1 AND caller IS ?2 AND task_id = ?3 AND config_id = ?4
               AND dead_lettered_ms IS NULL",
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
        let removed = sqlx::query(concat!(
            "DELETE FROM a2a_push_outbox WHERE seq = (
                SELECT seq FROM a2a_push_outbox
                WHERE tenant = ?1 AND caller IS ?2 AND task_id = ?3 AND config_id = ?4
                  AND ends_turn = 0 AND armed = 1 AND dead_lettered_ms IS NULL
                  AND (lease_ms IS NULL OR lease_ms <= ",
            now_ms!(),
            ")
                ORDER BY seq LIMIT 1)"
        ))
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

    /// Records one delivery inside `tx`, reserved when `reserve` is given,
    /// under `quota` with what this recording added so far, per tenant and in
    /// total; whether a row was dropped, or the tenant of a row that does not
    /// fit and whether it ever could.
    pub(super) async fn record_one(
        tx: &mut sqlx::SqliteConnection,
        d: &NewDelivery,
        event: &str,
        per_webhook: usize,
        reserve: Option<&Reserve<'_>>,
        quota: Option<(OutboxQuota, &mut BTreeMap<String, Usage>, &mut Usage)>,
    ) -> Result<Result<usize, (String, Admit)>, sqlx::Error> {
        // Recorded already (an id is a row's identity): left as it is.
        let present: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM a2a_push_outbox WHERE delivery_id = ?1")
                .bind(&d.delivery_id)
                .fetch_one(&mut *tx)
                .await?;
        if present > 0 {
            return Ok(Ok(0));
        }
        let Some(dropped) = Self::make_room(tx, d, per_webhook).await? else {
            return Ok(Ok(1));
        };
        let bytes = u64::try_from(event.len()).unwrap_or(u64::MAX);
        if let Some((quota, added, mine_total)) = quota {
            let mine = added.get(&d.tenant).copied().unwrap_or_default();
            let (tenant, total) = Self::usage(tx, &d.tenant).await?;
            let held = InUse {
                tenant,
                total,
                mine,
                mine_total: *mine_total,
            };
            let verdict = quota.admit(held, bytes, d.ends_turn);
            if verdict != Admit::Fits {
                return Ok(Err((d.tenant.clone(), verdict)));
            }
            added.insert(d.tenant.clone(), mine.plus(bytes));
            *mine_total = mine_total.plus(bytes);
        }
        sqlx::query(concat!(
            "INSERT INTO a2a_push_outbox
                (delivery_id, tenant, caller, task_id, config_id, event, ends_turn,
                 armed, reservation, log_seq, hold_ms, bytes, recorded_ms, due_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10,
                     CASE WHEN ?11 IS NULL THEN NULL ELSE ",
            now_ms!(),
            " + ?11 END, ?12, ",
            now_ms!(),
            ", ",
            now_ms!(),
            ") ON CONFLICT (delivery_id) DO NOTHING"
        ))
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
        .bind(reserve.map(|r| r.hold_ms))
        .bind(i64::try_from(bytes).unwrap_or(i64::MAX))
        .execute(&mut *tx)
        .await?;
        Ok(Ok(dropped))
    }
}
