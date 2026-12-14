// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Steering messages in PostgreSQL (ADR 0036): the table, the statements that
//! hand a message to the replica holding a claim, and the `LISTEN` that tells
//! that replica one arrived.
//!
//! The table is created the first time a replica uses steering, not with the
//! task store's schema: a deployment that never takes steering gets no table,
//! and an older replica, which does not know of it, is not affected.

use std::sync::Arc;

use a2a_protocol_types::error::{A2aError, A2aResult};
use sqlx::postgres::{PgListener, PgPool};
use tokio::sync::{OnceCell, broadcast};

use super::{Handed, PendingSteering};

const CREATE_TABLE_SQL: &str = "CREATE TABLE IF NOT EXISTS a2a_task_steering (
    seq      BIGSERIAL PRIMARY KEY,
    token    TEXT NOT NULL,
    message  TEXT NOT NULL,
    scope    TEXT
)";

/// Additive migration adding `scope` to legacy `a2a_task_steering` tables.
const ADD_SCOPE_COLUMN_SQL: &str =
    "ALTER TABLE a2a_task_steering ADD COLUMN IF NOT EXISTS scope TEXT";

/// Backfills `scope` on legacy rows whose claim still exists in `a2a_task_claims`.
const BACKFILL_SCOPE_SQL: &str = "UPDATE a2a_task_steering s
    SET scope = c.scope
    FROM a2a_task_claims c
    WHERE (s.scope IS NULL OR s.scope = '') AND c.token = s.token";

/// Reads and deletes go by claim.
const CREATE_INDEX_SQL: &str =
    "CREATE INDEX IF NOT EXISTS idx_a2a_task_steering_token ON a2a_task_steering(token, seq)";

/// Expression index locating one caller's queued and orphaned steering rows
/// without scanning unrelated callers.
const CREATE_SCOPE_CALLER_INDEX_SQL: &str = r"CREATE INDEX IF NOT EXISTS idx_a2a_task_steering_scope_caller
    ON a2a_task_steering ((substr(scope, strpos(scope, E'\x1f') + 1)), seq)
    WHERE scope IS NOT NULL AND strpos(scope, E'\x1f') > 0";

/// Partial index covering any legacy pre-migration rows without `scope` so
/// fallback lookups never sequential-scan populated modern tables.
const CREATE_UNSCOPED_INDEX_SQL: &str = "CREATE INDEX IF NOT EXISTS idx_a2a_task_steering_unscoped
    ON a2a_task_steering (token, seq)
    WHERE scope IS NULL OR scope = ''";

const EXPORT_PAGE_SIZE: i64 = 500;

/// The channel a stored message is announced on, with no payload: a signal
/// to look, which a handler that missed it makes up at its next poll.
const CHANNEL: &str = "a2a_steering";

/// How long the listener waits before reconnecting after an error.
const RECONNECT_DELAY: std::time::Duration = std::time::Duration::from_secs(1);

fn failed(what: &str, e: &sqlx::Error) -> A2aError {
    A2aError::internal(format!("turn claims steering {what}: {e}"))
}

/// The table, created once per store: a failure is retried by the next use.
pub(super) async fn ensure(pool: &PgPool, ready: &OnceCell<()>) -> A2aResult<()> {
    ready
        .get_or_try_init(|| async {
            crate::store::pg_schema::apply(
                pool,
                &[
                    CREATE_TABLE_SQL,
                    ADD_SCOPE_COLUMN_SQL,
                    CREATE_INDEX_SQL,
                    CREATE_UNSCOPED_INDEX_SQL,
                    BACKFILL_SCOPE_SQL,
                    CREATE_SCOPE_CALLER_INDEX_SQL,
                ],
            )
            .await
            .map_err(|e| failed("migrate", &e))
        })
        .await?;
    Ok(())
}

/// Ensures an already-existing legacy `a2a_task_steering` table has the
/// `scope` column and caller index before GDPR erasure/export reads it,
/// without creating the table for deployments that never use steering.
async fn ensure_if_exists(
    pool: &PgPool,
    metrics: &dyn crate::metrics::Metrics,
    ready: &OnceCell<()>,
) -> A2aResult<bool> {
    if ready.initialized() {
        return Ok(true);
    }
    let exists: bool = crate::store::pg_retry::retry(metrics, || {
        sqlx::query_scalar(
            "SELECT to_regclass(format('%I.%I', current_schema(), 'a2a_task_steering')) IS NOT NULL",
        )
        .fetch_one(pool)
    })
    .await
    .map_err(|e| failed("check table", &e))?;
    if !exists {
        return Ok(false);
    }
    ensure(pool, ready).await?;
    Ok(true)
}

/// Locks the claim on `(scope, task_id)` `FOR SHARE` so any concurrent
/// `RENEW_SQL` promotion (`FOR NO KEY UPDATE`) commits before we check
/// `a2a_replica_heartbeats` in a fresh snapshot, while remaining compatible
/// with fenced writes (`FOR KEY SHARE`) and concurrent steering sends.
async fn lock_live_claim(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &str,
    task_id: &str,
) -> Result<Option<String>, sqlx::Error> {
    let claim: Option<(String, String, bool, bool)> = sqlx::query_as(
        "SELECT token, owner, heartbeat_managed, (expires_at > now())
           FROM a2a_task_claims
          WHERE scope = $1 AND task_id = $2
            FOR SHARE",
    )
    .bind(scope)
    .bind(task_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((token, owner, managed, direct_live)) = claim else {
        return Ok(None);
    };
    let live = if managed {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (
                 SELECT 1 FROM a2a_replica_heartbeats
                  WHERE owner = $1 AND expires_at > now()
             )",
        )
        .bind(&owner)
        .fetch_one(&mut **tx)
        .await?
    } else {
        direct_live
    };
    Ok(live.then_some(token))
}

/// Stores `message` for the live claim on `task_id`, unless that claim's queue
/// holds `capacity` messages. The claim is locked `FOR SHARE` until the
/// transaction ends, so a release or a takeover waits for it and no message
/// is stored for a claim that ended first; the queue is counted under an
/// advisory lock on the claim's token, so concurrent senders cannot together
/// go past `capacity`.
pub(super) async fn hand(
    pool: &PgPool,
    metrics: &dyn crate::metrics::Metrics,
    scope: &str,
    task_id: &str,
    message: &str,
    capacity: usize,
) -> A2aResult<Handed> {
    let mut tx = crate::store::pg_retry::retry(metrics, || pool.begin())
        .await
        .map_err(|e| failed("hand", &e))?;
    let Some(token) = lock_live_claim(&mut tx, scope, task_id)
        .await
        .map_err(|e| failed("hand", &e))?
    else {
        return Ok(Handed::NoClaim);
    };
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(&token)
        .execute(&mut *tx)
        .await
        .map_err(|e| failed("hand", &e))?;
    let capacity = i64::try_from(capacity).unwrap_or(i64::MAX);
    let stored: Option<(i64,)> = sqlx::query_as(
        "INSERT INTO a2a_task_steering (token, scope, message)
         SELECT $1::text, $2::text, $3::text
         WHERE (SELECT count(*) FROM a2a_task_steering WHERE token = $1::text) < $4::bigint
         RETURNING seq",
    )
    .bind(&token)
    .bind(scope)
    .bind(message)
    .bind(capacity)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| failed("hand", &e))?;
    if stored.is_none() {
        return Ok(Handed::Full);
    }
    sqlx::query("SELECT pg_notify($1, '')")
        .bind(CHANNEL)
        .execute(&mut *tx)
        .await
        .map_err(|e| failed("hand", &e))?;
    tx.commit().await.map_err(|e| failed("hand", &e))?;
    Ok(Handed::Queued)
}

/// What is stored for the live claims among `tokens` that `owner` holds.
pub(super) async fn peek(
    pool: &PgPool,
    metrics: &dyn crate::metrics::Metrics,
    owner: &str,
    tokens: &[String],
    limit: usize,
) -> A2aResult<Vec<PendingSteering>> {
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let rows: Vec<(i64, String, String)> = crate::store::pg_retry::retry(metrics, || {
        sqlx::query_as(
            "SELECT s.seq, s.token, s.message
             FROM a2a_task_steering s JOIN a2a_task_claims c ON c.token = s.token
             WHERE c.owner = $1 AND c.token = ANY($2)
               AND CASE WHEN c.heartbeat_managed THEN EXISTS (
                   SELECT 1 FROM a2a_replica_heartbeats h
                    WHERE h.owner = c.owner AND h.expires_at > now()
               ) ELSE c.expires_at > now() END
             ORDER BY s.seq LIMIT $3",
        )
        .bind(owner)
        .bind(tokens)
        .bind(limit)
        .fetch_all(pool)
    })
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
pub(super) async fn ack(
    pool: &PgPool,
    metrics: &dyn crate::metrics::Metrics,
    seqs: &[i64],
) -> A2aResult<()> {
    crate::store::pg_retry::retry(metrics, || {
        sqlx::query("DELETE FROM a2a_task_steering WHERE seq = ANY($1)")
            .bind(seqs)
            .execute(pool)
    })
    .await
    .map_err(|e| failed("ack", &e))?;
    Ok(())
}

/// Deletes what is stored for `token`, a claim that ended.
pub(super) async fn forget(
    pool: &PgPool,
    metrics: &dyn crate::metrics::Metrics,
    token: &str,
) -> A2aResult<()> {
    crate::store::pg_retry::retry(metrics, || {
        sqlx::query("DELETE FROM a2a_task_steering WHERE token = $1")
            .bind(token)
            .execute(pool)
    })
    .await
    .map_err(|e| failed("release", &e))?;
    Ok(())
}

/// Deletes what is stored for claims that no longer exist: a replica that
/// died holding one, or a message that arrived as its claim ended.
pub(super) async fn sweep(pool: &PgPool, metrics: &dyn crate::metrics::Metrics) -> A2aResult<u64> {
    let done = crate::store::pg_retry::retry(metrics, || {
        sqlx::query(
            "DELETE FROM a2a_task_steering s
             WHERE NOT EXISTS (SELECT 1 FROM a2a_task_claims c WHERE c.token = s.token)",
        )
        .execute(pool)
    })
    .await
    .map_err(|e| failed("sweep", &e))?;
    Ok(done.rows_affected())
}

/// Permanently removes every claim and queued (or orphaned) steering message in
/// `caller`'s isolated partitions (GDPR Art. 17) without touching other callers'
/// orphaned steering rows.
pub(super) async fn erase_caller(
    pool: &PgPool,
    metrics: &dyn crate::metrics::Metrics,
    ready: &OnceCell<()>,
    caller: &str,
) -> A2aResult<u64> {
    if caller.is_empty() {
        return Ok(0);
    }
    let has_steering = ensure_if_exists(pool, metrics, ready).await?;
    let mut tx = crate::store::pg_retry::retry(metrics, || pool.begin())
        .await
        .map_err(|e| failed("erase_caller", &e))?;
    let mut removed = 0u64;
    if has_steering {
        // Delete all steering rows attributed to `caller` via `scope` (both
        // live and orphaned), using `idx_a2a_task_steering_scope_caller`.
        removed += sqlx::query(
            r"DELETE FROM a2a_task_steering
               WHERE scope IS NOT NULL
                 AND strpos(scope, E'\x1f') > 0
                 AND substr(scope, strpos(scope, E'\x1f') + 1) = $1",
        )
        .bind(caller)
        .execute(&mut *tx)
        .await
        .map_err(|e| failed("erase_caller", &e))?
        .rows_affected();
        // Also delete any legacy pre-migration rows with NULL/empty `scope`
        // whose live claim still belongs to `caller`.
        removed += sqlx::query(
            r"DELETE FROM a2a_task_steering
               WHERE (scope IS NULL OR scope = '')
                 AND token IN (
                     SELECT token FROM a2a_task_claims
                     WHERE strpos(scope, E'\x1f') > 0
                       AND substr(scope, strpos(scope, E'\x1f') + 1) = $1
                 )",
        )
        .bind(caller)
        .execute(&mut *tx)
        .await
        .map_err(|e| failed("erase_caller", &e))?
        .rows_affected();
    }
    removed += sqlx::query(
        r"DELETE FROM a2a_task_claims
           WHERE strpos(scope, E'\x1f') > 0
             AND substr(scope, strpos(scope, E'\x1f') + 1) = $1",
    )
    .bind(caller)
    .execute(&mut *tx)
    .await
    .map_err(|e| failed("erase_caller", &e))?
    .rows_affected();
    tx.commit().await.map_err(|e| failed("erase_caller", &e))?;
    Ok(removed)
}

/// Exports all turn claims and queued/orphaned steering messages attributed to
/// `caller`'s isolated partitions (GDPR Art. 15 / 20), paginated via caller
/// expression indexes.
pub(super) async fn export_caller(
    pool: &PgPool,
    metrics: &dyn crate::metrics::Metrics,
    ready: &OnceCell<()>,
    caller: &str,
) -> A2aResult<crate::store::caller_keys::CallerTurnClaimExport> {
    if caller.is_empty() {
        return Ok(crate::store::caller_keys::CallerTurnClaimExport::default());
    }
    let has_steering = ensure_if_exists(pool, metrics, ready).await?;
    let claims = export_claims_pages(pool, metrics, caller).await?;
    let steering_messages = if has_steering {
        export_steering_pages(pool, metrics, caller).await?
    } else {
        Vec::new()
    };
    Ok(crate::store::caller_keys::CallerTurnClaimExport {
        claims,
        steering_messages,
    })
}

async fn export_claims_pages(
    pool: &PgPool,
    metrics: &dyn crate::metrics::Metrics,
    caller: &str,
) -> A2aResult<Vec<crate::store::caller_keys::ExportedTurnClaim>> {
    use crate::store::caller_keys::{ExportedTurnClaim, partition_tenant};

    let mut claims = Vec::new();
    let mut claim_cursor: Option<(String, String)> = None;
    loop {
        let rows: Vec<(String, String, String, bool)> = match &claim_cursor {
            None => {
                crate::store::pg_retry::retry(metrics, || {
                    sqlx::query_as(
                        r"SELECT scope, task_id, owner, cancel_requested
                           FROM a2a_task_claims
                           WHERE strpos(scope, E'\x1f') > 0
                             AND substr(scope, strpos(scope, E'\x1f') + 1) = $1
                           ORDER BY scope ASC, task_id ASC
                           LIMIT $2",
                    )
                    .bind(caller)
                    .bind(EXPORT_PAGE_SIZE)
                    .fetch_all(pool)
                })
                .await
            }
            Some((after_scope, after_task)) => {
                let after_scope = after_scope.as_str();
                let after_task = after_task.as_str();
                crate::store::pg_retry::retry(metrics, || {
                    sqlx::query_as(
                        r"SELECT scope, task_id, owner, cancel_requested
                           FROM a2a_task_claims
                           WHERE strpos(scope, E'\x1f') > 0
                             AND substr(scope, strpos(scope, E'\x1f') + 1) = $1
                             AND (scope, task_id) > ($2, $3)
                           ORDER BY scope ASC, task_id ASC
                           LIMIT $4",
                    )
                    .bind(caller)
                    .bind(after_scope)
                    .bind(after_task)
                    .bind(EXPORT_PAGE_SIZE)
                    .fetch_all(pool)
                })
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
                cancel_requested,
            });
        }
        if i64::try_from(page_len).unwrap_or(i64::MAX) < EXPORT_PAGE_SIZE {
            break;
        }
    }
    Ok(claims)
}

async fn export_steering_pages(
    pool: &PgPool,
    metrics: &dyn crate::metrics::Metrics,
    caller: &str,
) -> A2aResult<Vec<crate::store::caller_keys::ExportedSteeringMessage>> {
    use crate::store::caller_keys::{ExportedSteeringMessage, partition_tenant};

    let mut steering_messages = Vec::new();
    let mut after_seq = i64::MIN;
    loop {
        let rows: Vec<(i64, String, Option<String>, String)> =
            crate::store::pg_retry::retry(metrics, || {
                sqlx::query_as(
                    r"SELECT s.seq, s.scope, c.task_id, s.message
                       FROM a2a_task_steering s
                       LEFT JOIN a2a_task_claims c ON c.token = s.token
                       WHERE s.scope IS NOT NULL
                         AND strpos(s.scope, E'\x1f') > 0
                         AND substr(s.scope, strpos(s.scope, E'\x1f') + 1) = $1
                         AND s.seq > $2
                       ORDER BY s.seq ASC
                       LIMIT $3",
                )
                .bind(caller)
                .bind(after_seq)
                .bind(EXPORT_PAGE_SIZE)
                .fetch_all(pool)
            })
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
        let rows: Vec<(i64, String, String, String)> =
            crate::store::pg_retry::retry(metrics, || {
                sqlx::query_as(
                    r"SELECT s.seq, c.scope, c.task_id, s.message
                       FROM a2a_task_steering s
                       JOIN a2a_task_claims c ON c.token = s.token
                       WHERE (s.scope IS NULL OR s.scope = '')
                         AND strpos(c.scope, E'\x1f') > 0
                         AND substr(c.scope, strpos(c.scope, E'\x1f') + 1) = $1
                         AND s.seq > $2
                       ORDER BY s.seq ASC
                       LIMIT $3",
                )
                .bind(caller)
                .bind(legacy_after_seq)
                .bind(EXPORT_PAGE_SIZE)
                .fetch_all(pool)
            })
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

/// The listener's task, aborted when the last store clone is dropped.
#[derive(Debug)]
pub(super) struct Listener(tokio::task::JoinHandle<()>);

impl Drop for Listener {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A signal for each notification on the channel, from a listener started the
/// first time this is asked for; a signal is also sent after the listener
/// reconnects, since notifications sent while it was away are lost.
pub(super) fn signals(
    pool: &PgPool,
    slot: &std::sync::OnceLock<(broadcast::Sender<()>, Arc<Listener>)>,
) -> Option<broadcast::Receiver<()>> {
    tokio::runtime::Handle::try_current().ok()?;
    let (sender, _) = slot.get_or_init(|| {
        let sender = broadcast::channel(16).0;
        let task = tokio::spawn(listen(pool.clone(), sender.clone()));
        (sender, Arc::new(Listener(task)))
    });
    Some(sender.subscribe())
}

async fn listen(pool: PgPool, signals: broadcast::Sender<()>) {
    loop {
        let mut listener = match PgListener::connect_with(&pool).await {
            Ok(listener) => listener,
            Err(_e) => {
                trace_warn!(error = %_e, "steering listener: cannot connect; retrying");
                tokio::time::sleep(RECONNECT_DELAY).await;
                continue;
            }
        };
        if let Err(_e) = listener.listen(CHANNEL).await {
            trace_warn!(error = %_e, "steering listener: LISTEN failed; retrying");
            tokio::time::sleep(RECONNECT_DELAY).await;
            continue;
        }
        // Whatever was stored before this LISTEN took effect is looked at now.
        let _ = signals.send(());
        loop {
            match listener.try_recv().await {
                // A notification, or a connection lost and re-established:
                // either way, look.
                Ok(_) => {
                    let _ = signals.send(());
                }
                Err(_e) => {
                    trace_warn!(error = %_e, "steering listener: receive failed; reconnecting");
                    tokio::time::sleep(RECONNECT_DELAY).await;
                    break;
                }
            }
        }
    }
}
