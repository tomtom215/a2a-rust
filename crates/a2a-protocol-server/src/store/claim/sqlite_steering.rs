// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Steering messages in SQLite (ADR 0036): the table, and the statements that
//! hand a message to the replica holding a claim. Processes share the file
//! only on one host, and SQLite has no notification, so a handler finds a
//! message at its next look, every turn-claim renewal interval.

use a2a_protocol_types::error::{A2aError, A2aResult};
use sqlx::sqlite::SqlitePool;
use tokio::sync::OnceCell;

use super::{Handed, PendingSteering};

const CREATE_TABLE_SQL: &str = "CREATE TABLE IF NOT EXISTS a2a_task_steering (
    seq      INTEGER PRIMARY KEY AUTOINCREMENT,
    token    TEXT NOT NULL,
    message  TEXT NOT NULL,
    scope    TEXT
)";

/// Backfills `scope` on legacy rows whose claim still exists in `a2a_task_claims`.
const BACKFILL_SCOPE_SQL: &str = "UPDATE a2a_task_steering
    SET scope = (SELECT c.scope FROM a2a_task_claims c WHERE c.token = a2a_task_steering.token)
    WHERE (scope IS NULL OR scope = '')
      AND EXISTS (SELECT 1 FROM a2a_task_claims c WHERE c.token = a2a_task_steering.token)";

/// Reads and deletes go by claim.
const CREATE_INDEX_SQL: &str =
    "CREATE INDEX IF NOT EXISTS idx_a2a_task_steering_token ON a2a_task_steering(token, seq)";

/// Expression index locating one caller's queued and orphaned steering rows
/// without scanning unrelated callers.
const CREATE_SCOPE_CALLER_INDEX_SQL: &str =
    "CREATE INDEX IF NOT EXISTS idx_a2a_task_steering_scope_caller
    ON a2a_task_steering (substr(scope, instr(scope, char(31)) + 1), seq)
    WHERE scope IS NOT NULL AND instr(scope, char(31)) > 0";

/// Partial index covering any legacy pre-migration rows without `scope` so
/// fallback lookups never sequential-scan populated modern tables.
const CREATE_UNSCOPED_INDEX_SQL: &str = "CREATE INDEX IF NOT EXISTS idx_a2a_task_steering_unscoped
    ON a2a_task_steering (token, seq)
    WHERE scope IS NULL OR scope = ''";

const EXPORT_PAGE_SIZE: i64 = 500;

fn failed(what: &str, e: &sqlx::Error) -> A2aError {
    A2aError::internal(format!("turn claims steering {what}: {e}"))
}

async fn has_scope_column(pool: &SqlitePool) -> Result<bool, sqlx::Error> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pragma_table_info('a2a_task_steering') WHERE name = 'scope'",
    )
    .fetch_one(pool)
    .await?;
    Ok(count > 0)
}

async fn ensure_scope_column(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    if has_scope_column(pool).await? {
        return Ok(());
    }
    match sqlx::query("ALTER TABLE a2a_task_steering ADD COLUMN scope TEXT")
        .execute(pool)
        .await
    {
        Ok(_) => Ok(()),
        Err(_) if has_scope_column(pool).await? => Ok(()),
        Err(e) => Err(e),
    }
}

/// The table, created once per store: a failure is retried by the next use.
pub(super) async fn ensure(pool: &SqlitePool, ready: &OnceCell<()>) -> A2aResult<()> {
    ready
        .get_or_try_init(|| async {
            sqlx::query(CREATE_TABLE_SQL)
                .execute(pool)
                .await
                .map_err(|e| failed("migrate", &e))?;
            ensure_scope_column(pool)
                .await
                .map_err(|e| failed("migrate", &e))?;
            for statement in [
                CREATE_INDEX_SQL,
                CREATE_UNSCOPED_INDEX_SQL,
                BACKFILL_SCOPE_SQL,
                CREATE_SCOPE_CALLER_INDEX_SQL,
            ] {
                sqlx::query(statement)
                    .execute(pool)
                    .await
                    .map_err(|e| failed("migrate", &e))?;
            }
            Ok::<(), A2aError>(())
        })
        .await?;
    Ok(())
}

/// Ensures an already-existing legacy `a2a_task_steering` table has the
/// `scope` column and caller index before GDPR erasure/export reads it,
/// without creating the table for deployments that never use steering.
async fn ensure_if_exists(pool: &SqlitePool, ready: &OnceCell<()>) -> A2aResult<bool> {
    if ready.initialized() {
        return Ok(true);
    }
    let exists: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'a2a_task_steering'",
    )
    .fetch_one(pool)
    .await
    .map_err(|e| failed("check table", &e))?;
    if exists == 0 {
        return Ok(false);
    }
    ensure(pool, ready).await?;
    Ok(true)
}

/// Stores `message` for the live claim on `task_id`, unless that claim's queue
/// holds `capacity` messages. One statement, so the claim is read and the
/// message stored under one write lock: the queue cannot go past `capacity`,
/// and nothing is stored for a claim that was released first.
pub(super) async fn hand(
    pool: &SqlitePool,
    scope: &str,
    task_id: &str,
    message: &str,
    capacity: usize,
    now_ms: i64,
) -> A2aResult<Handed> {
    let capacity = i64::try_from(capacity).unwrap_or(i64::MAX);
    let stored: Option<(i64,)> = sqlx::query_as(
        "INSERT INTO a2a_task_steering (token, scope, message)
         SELECT c.token, c.scope, ?3 FROM a2a_task_claims c
         WHERE c.scope = ?1 AND c.task_id = ?2 AND c.expires_at_ms > ?4
           AND (SELECT count(*) FROM a2a_task_steering s WHERE s.token = c.token) < ?5
         RETURNING seq",
    )
    .bind(scope)
    .bind(task_id)
    .bind(message)
    .bind(now_ms)
    .bind(capacity)
    .fetch_optional(pool)
    .await
    .map_err(|e| failed("hand", &e))?;
    if stored.is_some() {
        return Ok(Handed::Queued);
    }
    // Nothing was stored: either no live claim, or a queue at capacity.
    let live: Option<(i64,)> = sqlx::query_as(
        "SELECT 1 FROM a2a_task_claims
         WHERE scope = ?1 AND task_id = ?2 AND expires_at_ms > ?3",
    )
    .bind(scope)
    .bind(task_id)
    .bind(now_ms)
    .fetch_optional(pool)
    .await
    .map_err(|e| failed("hand", &e))?;
    Ok(if live.is_some() {
        Handed::Full
    } else {
        Handed::NoClaim
    })
}

/// What is stored for the live claims among `tokens` that `owner` holds.
pub(super) async fn peek(
    pool: &SqlitePool,
    owner: &str,
    tokens: &[String],
    limit: usize,
    now_ms: i64,
) -> A2aResult<Vec<PendingSteering>> {
    let wanted = serde_json::to_string(tokens)
        .map_err(|e| A2aError::internal(format!("turn claims steering peek: {e}")))?;
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let rows: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT s.seq, s.token, s.message
         FROM a2a_task_steering s JOIN a2a_task_claims c ON c.token = s.token
         WHERE c.owner = ?1 AND c.expires_at_ms > ?3
           AND c.token IN (SELECT value FROM json_each(?2))
         ORDER BY s.seq LIMIT ?4",
    )
    .bind(owner)
    .bind(wanted)
    .bind(now_ms)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(|e| failed("peek", &e))?;
    Ok(rows
        .into_iter()
        .map(|(seq, token, message)| PendingSteering {
            seq,
            token,
            message,
        })
        .collect())
}

/// Deletes the messages `seqs` names.
pub(super) async fn ack(pool: &SqlitePool, seqs: &[i64]) -> A2aResult<()> {
    let names = serde_json::to_string(seqs)
        .map_err(|e| A2aError::internal(format!("turn claims steering ack: {e}")))?;
    sqlx::query("DELETE FROM a2a_task_steering WHERE seq IN (SELECT value FROM json_each(?1))")
        .bind(names)
        .execute(pool)
        .await
        .map_err(|e| failed("ack", &e))?;
    Ok(())
}

/// Deletes what is stored for `token`, a claim that ended.
pub(super) async fn forget(pool: &SqlitePool, token: &str) -> A2aResult<()> {
    sqlx::query("DELETE FROM a2a_task_steering WHERE token = ?1")
        .bind(token)
        .execute(pool)
        .await
        .map_err(|e| failed("release", &e))?;
    Ok(())
}

/// Deletes what is stored for claims that no longer exist.
pub(super) async fn sweep(pool: &SqlitePool) -> A2aResult<u64> {
    let done = sqlx::query(
        "DELETE FROM a2a_task_steering
         WHERE NOT EXISTS (SELECT 1 FROM a2a_task_claims c WHERE c.token = a2a_task_steering.token)",
    )
    .execute(pool)
    .await
    .map_err(|e| failed("sweep", &e))?;
    Ok(done.rows_affected())
}

/// Permanently removes every claim and queued (or orphaned) steering message in
/// `caller`'s isolated partitions with `PRAGMA secure_delete = ON` and
/// post-commit `PRAGMA wal_checkpoint(TRUNCATE)` (GDPR Art. 17) without
/// touching other callers' orphaned steering rows.
pub(super) async fn erase_caller(
    pool: &SqlitePool,
    ready: &OnceCell<()>,
    caller: &str,
) -> A2aResult<u64> {
    if caller.is_empty() {
        return Ok(0);
    }
    let has_steering = ensure_if_exists(pool, ready).await?;
    let mut conn = crate::sqlite_pool::acquire_secure_delete(pool)
        .await
        .map_err(|e| failed("erase_caller", &e))?;
    let mut tx = crate::sqlite_pool::begin_immediate_on(&mut conn)
        .await
        .map_err(|e| failed("erase_caller", &e))?;
    let mut removed = 0u64;
    if has_steering {
        // Delete all steering rows attributed to `caller` via `scope` (both
        // live and orphaned), using `idx_a2a_task_steering_scope_caller`.
        removed += sqlx::query(
            "DELETE FROM a2a_task_steering
             WHERE scope IS NOT NULL
               AND instr(scope, char(31)) > 0
               AND substr(scope, instr(scope, char(31)) + 1) = ?1",
        )
        .bind(caller)
        .execute(&mut *tx)
        .await
        .map_err(|e| failed("erase_caller", &e))?
        .rows_affected();
        // Also delete any legacy pre-migration rows with NULL/empty `scope`
        // whose live claim still belongs to `caller`.
        removed += sqlx::query(
            "DELETE FROM a2a_task_steering
             WHERE (scope IS NULL OR scope = '')
               AND token IN (
                   SELECT token FROM a2a_task_claims
                   WHERE instr(scope, char(31)) > 0
                     AND substr(scope, instr(scope, char(31)) + 1) = ?1
               )",
        )
        .bind(caller)
        .execute(&mut *tx)
        .await
        .map_err(|e| failed("erase_caller", &e))?
        .rows_affected();
    }
    removed += sqlx::query(
        "DELETE FROM a2a_task_claims
         WHERE instr(scope, char(31)) > 0
           AND substr(scope, instr(scope, char(31)) + 1) = ?1",
    )
    .bind(caller)
    .execute(&mut *tx)
    .await
    .map_err(|e| failed("erase_caller", &e))?
    .rows_affected();
    tx.commit().await.map_err(|e| failed("erase_caller", &e))?;
    crate::sqlite_pool::checkpoint_truncate(&mut conn).await;
    Ok(removed)
}

/// Exports all turn claims and queued/orphaned steering messages attributed to
/// `caller`'s isolated partitions (GDPR Art. 15 / 20), paginated via caller
/// expression indexes.
pub(super) async fn export_caller(
    pool: &SqlitePool,
    ready: &OnceCell<()>,
    caller: &str,
) -> A2aResult<crate::store::caller_keys::CallerTurnClaimExport> {
    if caller.is_empty() {
        return Ok(crate::store::caller_keys::CallerTurnClaimExport::default());
    }
    let has_steering = ensure_if_exists(pool, ready).await?;
    let claims = export_claims_pages(pool, caller).await?;
    let steering_messages = if has_steering {
        export_steering_pages(pool, caller).await?
    } else {
        Vec::new()
    };
    Ok(crate::store::caller_keys::CallerTurnClaimExport {
        claims,
        steering_messages,
    })
}

async fn export_claims_pages(
    pool: &SqlitePool,
    caller: &str,
) -> A2aResult<Vec<crate::store::caller_keys::ExportedTurnClaim>> {
    use crate::store::caller_keys::{ExportedTurnClaim, partition_tenant};

    let mut claims = Vec::new();
    let mut claim_cursor: Option<(String, String)> = None;
    loop {
        let rows: Vec<(String, String, String, i64)> = match &claim_cursor {
            None => {
                sqlx::query_as(
                    "SELECT scope, task_id, owner, cancel_requested
                     FROM a2a_task_claims
                     WHERE instr(scope, char(31)) > 0
                       AND substr(scope, instr(scope, char(31)) + 1) = ?1
                     ORDER BY scope ASC, task_id ASC
                     LIMIT ?2",
                )
                .bind(caller)
                .bind(EXPORT_PAGE_SIZE)
                .fetch_all(pool)
                .await
            }
            Some((after_scope, after_task)) => {
                sqlx::query_as(
                    "SELECT scope, task_id, owner, cancel_requested
                     FROM a2a_task_claims
                     WHERE instr(scope, char(31)) > 0
                       AND substr(scope, instr(scope, char(31)) + 1) = ?1
                       AND (scope, task_id) > (?2, ?3)
                     ORDER BY scope ASC, task_id ASC
                     LIMIT ?4",
                )
                .bind(caller)
                .bind(after_scope.as_str())
                .bind(after_task.as_str())
                .bind(EXPORT_PAGE_SIZE)
                .fetch_all(pool)
                .await
            }
        }
        .map_err(|e| failed("export_caller", &e))?;
        if rows.is_empty() {
            break;
        }
        let page_len = rows.len();
        for (scope, task_id, owner, cancel_requested) in rows {
            let tenant = partition_tenant(&scope, caller)
                .unwrap_or(&scope)
                .to_owned();
            claim_cursor = Some((scope, task_id.clone()));
            claims.push(ExportedTurnClaim {
                tenant,
                task_id,
                owner,
                cancel_requested: cancel_requested != 0,
            });
        }
        if i64::try_from(page_len).unwrap_or(i64::MAX) < EXPORT_PAGE_SIZE {
            break;
        }
    }
    Ok(claims)
}

async fn export_steering_pages(
    pool: &SqlitePool,
    caller: &str,
) -> A2aResult<Vec<crate::store::caller_keys::ExportedSteeringMessage>> {
    use crate::store::caller_keys::{ExportedSteeringMessage, partition_tenant};

    let mut steering_messages = Vec::new();
    let mut after_seq = i64::MIN;
    loop {
        let rows: Vec<(i64, String, Option<String>, String)> = sqlx::query_as(
            "SELECT s.seq, s.scope, c.task_id, s.message
             FROM a2a_task_steering s
             LEFT JOIN a2a_task_claims c ON c.token = s.token
             WHERE s.scope IS NOT NULL
               AND instr(s.scope, char(31)) > 0
               AND substr(s.scope, instr(s.scope, char(31)) + 1) = ?1
               AND s.seq > ?2
             ORDER BY s.seq ASC
             LIMIT ?3",
        )
        .bind(caller)
        .bind(after_seq)
        .bind(EXPORT_PAGE_SIZE)
        .fetch_all(pool)
        .await
        .map_err(|e| failed("export_caller", &e))?;
        if rows.is_empty() {
            break;
        }
        let page_len = rows.len();
        for (seq, scope, task_id, message) in rows {
            after_seq = seq;
            let tenant = partition_tenant(&scope, caller)
                .unwrap_or(&scope)
                .to_owned();
            steering_messages.push(ExportedSteeringMessage {
                seq,
                tenant,
                task_id,
                message,
            });
        }
        if i64::try_from(page_len).unwrap_or(i64::MAX) < EXPORT_PAGE_SIZE {
            break;
        }
    }
    // Include any legacy pre-migration rows with NULL/empty `scope` whose
    // live claim belongs to `caller` (rolling-upgrade safety).
    let mut legacy_after_seq = i64::MIN;
    loop {
        let rows: Vec<(i64, String, String, String)> = sqlx::query_as(
            "SELECT s.seq, c.scope, c.task_id, s.message
             FROM a2a_task_steering s
             JOIN a2a_task_claims c ON c.token = s.token
             WHERE (s.scope IS NULL OR s.scope = '')
               AND instr(c.scope, char(31)) > 0
               AND substr(c.scope, instr(c.scope, char(31)) + 1) = ?1
               AND s.seq > ?2
             ORDER BY s.seq ASC
             LIMIT ?3",
        )
        .bind(caller)
        .bind(legacy_after_seq)
        .bind(EXPORT_PAGE_SIZE)
        .fetch_all(pool)
        .await
        .map_err(|e| failed("export_caller", &e))?;
        if rows.is_empty() {
            break;
        }
        let page_len = rows.len();
        for (seq, scope, task_id, message) in rows {
            legacy_after_seq = seq;
            let tenant = partition_tenant(&scope, caller)
                .unwrap_or(&scope)
                .to_owned();
            steering_messages.push(ExportedSteeringMessage {
                seq,
                tenant,
                task_id: Some(task_id),
                message,
            });
        }
        if i64::try_from(page_len).unwrap_or(i64::MAX) < EXPORT_PAGE_SIZE {
            break;
        }
    }
    steering_messages.sort_by_key(|m| m.seq);
    Ok(steering_messages)
}
