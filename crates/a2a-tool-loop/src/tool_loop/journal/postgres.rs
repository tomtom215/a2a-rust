// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! [`StepJournal`] in PostgreSQL: runs every replica sharing the database can
//! resume, kept across restarts.

use std::sync::Arc;

use a2a_protocol_types::error::{A2aError, A2aResult};
use sqlx::Row;
use sqlx::postgres::{PgPool, PgRow};

use super::{JournalEntry, JournalError, JournalFuture, RunOwner, RunSummary, StepJournal};
use a2a_protocol_server::_internal::pg_retry;
use a2a_protocol_server::metrics::{Metrics, NoopMetrics};

/// Schema initialization for the PostgreSQL step-journal table, including
/// idempotent column migrations (`subject` and `completed`) for existing
/// tables.
const SCHEMA: [&str; 8] = [
    "CREATE TABLE IF NOT EXISTS a2a_run_journal (
        run_key    TEXT PRIMARY KEY,
        revision   BIGINT NOT NULL,
        body       TEXT NOT NULL,
        updated_at BIGINT NOT NULL
    )",
    "ALTER TABLE a2a_run_journal ADD COLUMN IF NOT EXISTS tenant TEXT",
    "ALTER TABLE a2a_run_journal ADD COLUMN IF NOT EXISTS principal TEXT",
    "ALTER TABLE a2a_run_journal ADD COLUMN IF NOT EXISTS task TEXT",
    "ALTER TABLE a2a_run_journal ADD COLUMN IF NOT EXISTS completed BOOLEAN NOT NULL DEFAULT FALSE",
    "CREATE INDEX IF NOT EXISTS idx_a2a_run_journal_principal ON a2a_run_journal(principal, tenant)",
    "CREATE INDEX IF NOT EXISTS idx_a2a_run_journal_principal_key ON a2a_run_journal(principal, run_key)",
    "CREATE INDEX IF NOT EXISTS idx_a2a_run_journal_updated ON a2a_run_journal(completed, updated_at)",
];

const COLUMNS: &str = "run_key, revision, body, updated_at, tenant, principal, task, completed";
const SUMMARY_COLUMNS: &str = "run_key, revision, updated_at, tenant, principal, task, completed";
const SUMMARY_PAGE_SIZE: usize = 500;

/// Checkpoints in a PostgreSQL table, `a2a_run_journal`, created if absent.
///
/// A read runs again once if its connection was lost
/// (`pg_retry::retry`). A write does not: a lost connection does not prove it
/// did not commit, and a second run of a compare-and-set on the revision would
/// then report a conflict for a checkpoint that was written, so a write is
/// run on a connection pinged first (`pg_retry::checked`) and its failure is
/// the caller's to see.
#[derive(Clone)]
pub struct PostgresStepJournal {
    pool: PgPool,
    metrics: Arc<dyn Metrics>,
}

impl std::fmt::Debug for PostgresStepJournal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PostgresStepJournal")
            .finish_non_exhaustive()
    }
}

impl PostgresStepJournal {
    /// Uses `pool`, usually the task store's, and creates the table under the
    /// crate's schema lock, so replicas starting together do not race.
    ///
    /// # Errors
    ///
    /// [`A2aError::internal`] if the table cannot be created.
    pub async fn from_pool(pool: PgPool) -> A2aResult<Self> {
        a2a_protocol_server::_internal::pg_schema::apply(&pool, &SCHEMA)
            .await
            .map_err(|e| A2aError::internal(format!("run journal migrate: {e}")))?;
        Ok(Self {
            pool,
            metrics: Arc::new(NoopMetrics),
        })
    }

    /// Reports a read run again after a lost connection to `metrics`
    /// (`Metrics::on_store_retry`).
    #[must_use]
    pub fn with_metrics(mut self, metrics: Arc<dyn Metrics>) -> Self {
        self.metrics = metrics;
        self
    }
}

fn failed(what: &str, e: &sqlx::Error) -> JournalError {
    JournalError::Store(format!("{what}: {e}"))
}

fn revision_of(r: u64) -> Result<i64, JournalError> {
    i64::try_from(r).map_err(|_| JournalError::Store("a revision past i64".to_owned()))
}

/// The summary metadata a row holds (excluding `body`).
fn summary_of(row: &PgRow) -> RunSummary {
    RunSummary {
        key: row.get(0),
        revision: u64::try_from(row.get::<i64, _>(1)).unwrap_or(0),
        owner: RunOwner::new(row.get(3), row.get(4), row.get(5)),
        completed: row.get(6),
        updated_at_ms: row.get(2),
    }
}

/// The key and the entry a row holds.
fn entry_of(row: &PgRow) -> (String, JournalEntry) {
    let entry = JournalEntry::new(
        u64::try_from(row.get::<i64, _>(1)).unwrap_or(0),
        RunOwner::new(row.get(4), row.get(5), row.get(6)),
        row.get(7),
        row.get(3),
        row.get(2),
    );
    (row.get(0), entry)
}

impl StepJournal for PostgresStepJournal {
    fn load<'a>(&'a self, key: &'a str) -> JournalFuture<'a, Option<JournalEntry>> {
        Box::pin(async move {
            let sql = format!("SELECT {COLUMNS} FROM a2a_run_journal WHERE run_key = $1");
            let row = pg_retry::retry(self.metrics.as_ref(), || {
                sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(key)
                    .fetch_optional(&self.pool)
            })
            .await
            .map_err(|e| failed("load", &e))?;
            Ok(row.map(|r| entry_of(&r).1))
        })
    }

    fn save<'a>(&'a self, key: &'a str, entry: &'a JournalEntry) -> JournalFuture<'a, ()> {
        Box::pin(async move {
            let revision = revision_of(entry.revision)?;
            let owner = &entry.owner;
            let written = if revision == 1 {
                pg_retry::checked(
                    sqlx::query(
                        "INSERT INTO a2a_run_journal
                            (run_key, revision, body, updated_at, tenant, principal, task, completed)
                         VALUES ($1, 1, $2, $3, $4, $5, $6, $7) ON CONFLICT (run_key) DO NOTHING",
                    )
                    .bind(key)
                    .bind(&entry.body)
                    .bind(entry.updated_at_ms)
                    .bind(&owner.tenant)
                    .bind(&owner.principal)
                    .bind(&owner.task)
                    .bind(entry.completed)
                    .execute(&self.pool),
                )
                .await
            } else {
                pg_retry::checked(
                    sqlx::query(
                        "UPDATE a2a_run_journal SET revision = $2, body = $3, updated_at = $4,
                            tenant = $5, principal = $6, task = $7, completed = $8
                         WHERE run_key = $1 AND revision = $9",
                    )
                    .bind(key)
                    .bind(revision)
                    .bind(&entry.body)
                    .bind(entry.updated_at_ms)
                    .bind(&owner.tenant)
                    .bind(&owner.principal)
                    .bind(&owner.task)
                    .bind(entry.completed)
                    .bind(revision - 1)
                    .execute(&self.pool),
                )
                .await
            }
            .map_err(|e| failed("save", &e))?;
            if written.rows_affected() == 1 {
                Ok(())
            } else {
                Err(JournalError::Conflict)
            }
        })
    }

    fn clear<'a>(&'a self, key: &'a str, revision: u64) -> JournalFuture<'a, ()> {
        Box::pin(async move {
            let revision = revision_of(revision)?;
            // Checked, not retried; and only at the revision given, so a stale
            // run's delete cannot remove a newer run's checkpoint (N04).
            let done = pg_retry::checked(
                sqlx::query("DELETE FROM a2a_run_journal WHERE run_key = $1 AND revision = $2")
                    .bind(key)
                    .bind(revision)
                    .execute(&self.pool),
            )
            .await
            .map_err(|e| failed("clear", &e))?;
            if done.rows_affected() == 1 {
                return Ok(());
            }
            let other: Option<i64> = pg_retry::retry(self.metrics.as_ref(), || {
                sqlx::query_scalar("SELECT revision FROM a2a_run_journal WHERE run_key = $1")
                    .bind(key)
                    .fetch_optional(&self.pool)
            })
            .await
            .map_err(|e| failed("clear", &e))?;
            other.map_or(Ok(()), |_| Err(JournalError::Conflict))
        })
    }

    fn sweep(&self, completed_before_ms: i64, unfinished_before_ms: i64) -> JournalFuture<'_, u64> {
        Box::pin(async move {
            // Retried: a second run of a cutoff delete deletes nothing more.
            let done = pg_retry::retry(self.metrics.as_ref(), || {
                sqlx::query(
                    "DELETE FROM a2a_run_journal
                     WHERE (completed AND updated_at < $1) OR (NOT completed AND updated_at < $2)",
                )
                .bind(completed_before_ms)
                .bind(unfinished_before_ms)
                .execute(&self.pool)
            })
            .await
            .map_err(|e| failed("sweep", &e))?;
            Ok(done.rows_affected())
        })
    }

    fn runs_of<'a>(
        &'a self,
        principal: &'a str,
        tenant: Option<&'a str>,
    ) -> JournalFuture<'a, Vec<RunSummary>> {
        Box::pin(async move {
            let mut out = Vec::new();
            let mut after_key: Option<String> = None;
            loop {
                let page = self
                    .runs_of_page(principal, tenant, after_key.as_deref(), SUMMARY_PAGE_SIZE)
                    .await?;
                let page_len = page.len();
                if let Some(last) = page.last() {
                    after_key = Some(last.key.clone());
                }
                out.extend(page);
                if page_len < SUMMARY_PAGE_SIZE {
                    break;
                }
            }
            Ok(out)
        })
    }

    fn runs_of_page<'a>(
        &'a self,
        principal: &'a str,
        tenant: Option<&'a str>,
        after_key: Option<&'a str>,
        limit: usize,
    ) -> JournalFuture<'a, Vec<RunSummary>> {
        Box::pin(async move {
            if limit == 0 {
                return Ok(Vec::new());
            }
            let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
            let rows = match after_key {
                None => {
                    let sql = format!(
                        "SELECT {SUMMARY_COLUMNS} FROM a2a_run_journal
                         WHERE principal = $1 AND ($2::TEXT IS NULL OR tenant = $2)
                         ORDER BY run_key ASC LIMIT $3"
                    );
                    pg_retry::retry(self.metrics.as_ref(), || {
                        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                            .bind(principal)
                            .bind(tenant)
                            .bind(limit_i64)
                            .fetch_all(&self.pool)
                    })
                    .await
                }
                Some(last_key) => {
                    let sql = format!(
                        "SELECT {SUMMARY_COLUMNS} FROM a2a_run_journal
                         WHERE principal = $1 AND ($2::TEXT IS NULL OR tenant = $2)
                           AND run_key > $3
                         ORDER BY run_key ASC LIMIT $4"
                    );
                    pg_retry::retry(self.metrics.as_ref(), || {
                        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                            .bind(principal)
                            .bind(tenant)
                            .bind(last_key)
                            .bind(limit_i64)
                            .fetch_all(&self.pool)
                    })
                    .await
                }
            }
            .map_err(|e| failed("runs_of_page", &e))?;
            Ok(rows.iter().map(summary_of).collect())
        })
    }

    fn erase<'a>(&'a self, principal: &'a str, tenant: Option<&'a str>) -> JournalFuture<'a, u64> {
        Box::pin(async move {
            // Retried: a second run of the delete deletes nothing more.
            let done = pg_retry::retry(self.metrics.as_ref(), || {
                sqlx::query(
                    "DELETE FROM a2a_run_journal
                     WHERE principal = $1 AND ($2::TEXT IS NULL OR tenant = $2)",
                )
                .bind(principal)
                .bind(tenant)
                .execute(&self.pool)
            })
            .await
            .map_err(|e| failed("erase", &e))?;
            Ok(done.rows_affected())
        })
    }

    fn entries_of<'a>(
        &'a self,
        principal: &'a str,
        tenant: Option<&'a str>,
    ) -> JournalFuture<'a, Vec<(String, JournalEntry)>> {
        const PAGE_SIZE: i64 = 500;
        Box::pin(async move {
            let mut out = Vec::new();
            let mut after_key: Option<String> = None;
            loop {
                let rows = match after_key.as_deref() {
                    None => {
                        let sql = format!(
                            "SELECT {COLUMNS} FROM a2a_run_journal
                             WHERE principal = $1 AND ($2::TEXT IS NULL OR tenant = $2)
                             ORDER BY run_key ASC LIMIT $3"
                        );
                        pg_retry::retry(self.metrics.as_ref(), || {
                            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                                .bind(principal)
                                .bind(tenant)
                                .bind(PAGE_SIZE)
                                .fetch_all(&self.pool)
                        })
                        .await
                    }
                    Some(last_key) => {
                        let sql = format!(
                            "SELECT {COLUMNS} FROM a2a_run_journal
                             WHERE principal = $1 AND ($2::TEXT IS NULL OR tenant = $2)
                               AND run_key > $3
                             ORDER BY run_key ASC LIMIT $4"
                        );
                        pg_retry::retry(self.metrics.as_ref(), || {
                            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                                .bind(principal)
                                .bind(tenant)
                                .bind(last_key)
                                .bind(PAGE_SIZE)
                                .fetch_all(&self.pool)
                        })
                        .await
                    }
                }
                .map_err(|e| failed("entries_of", &e))?;
                if rows.is_empty() {
                    break;
                }
                let page_len = rows.len();
                for r in &rows {
                    let (key, entry) = entry_of(r);
                    after_key = Some(key.clone());
                    out.push((key, entry));
                }
                if i64::try_from(page_len).unwrap_or(i64::MAX) < PAGE_SIZE {
                    break;
                }
            }
            Ok(out)
        })
    }
}
