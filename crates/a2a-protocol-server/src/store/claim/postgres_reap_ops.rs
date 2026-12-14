// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! EPQ-safe transactional PostgreSQL claim operations (`request_cancel`,
//! `sweep_claims`, and `take_abandoned_batch`) that lock `a2a_task_claims`
//! before reading `a2a_replica_heartbeats` in a fresh `READ COMMITTED`
//! snapshot so concurrent `RENEW_SQL` promotions never trigger `EvalPlanQual`
//! snapshot skew.

use std::collections::HashSet;
use std::time::Duration;

use a2a_protocol_types::error::A2aResult;
use sqlx::{Postgres, Transaction};

use super::super::super::{ClaimedAbandoned, ClaimedTasks};
use super::super::{PostgresTurnClaims, failed, millis};
use super::{
    TAKE_ABANDONED_PLAIN_SCOPED_SQL, TAKE_ABANDONED_PLAIN_SQL, TAKE_ABANDONED_TENANT_SCOPED_SQL,
    TAKE_ABANDONED_TENANT_SQL,
};

/// Locked claim row shape shared by [`take_abandoned_batch`] and [`sweep_claims`].
type LockedClaim = (String, String, String, bool, bool);

/// Reads `a2a_replica_heartbeats` in a fresh `READ COMMITTED` snapshot for all
/// `heartbeat_managed` owners among already-locked `rows`. Because callers lock
/// `a2a_task_claims` first, any concurrent `RENEW_SQL` promotion has already
/// committed before this query starts, eliminating `EvalPlanQual` skew.
async fn live_heartbeat_owners(
    tx: &mut Transaction<'_, Postgres>,
    rows: &[LockedClaim],
    grace_ms: i64,
) -> Result<HashSet<String>, sqlx::Error> {
    let mut owners: Vec<&str> = rows
        .iter()
        .filter_map(|(_, _, owner, managed, _)| managed.then_some(owner.as_str()))
        .collect();
    if owners.is_empty() {
        return Ok(HashSet::new());
    }
    owners.sort_unstable();
    owners.dedup();
    let live: Vec<String> = sqlx::query_scalar(
        "SELECT owner FROM a2a_replica_heartbeats
          WHERE owner = ANY($1::text[])
            AND expires_at >= now() - $2 * interval '1 millisecond'",
    )
    .bind(&owners)
    .bind(grace_ms)
    .fetch_all(&mut **tx)
    .await?;
    Ok(live.into_iter().collect())
}

async fn heartbeat_is_live(
    tx: &mut Transaction<'_, Postgres>,
    owner: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM a2a_replica_heartbeats
              WHERE owner = $1 AND expires_at >= now()
         )",
    )
    .bind(owner)
    .fetch_one(&mut **tx)
    .await
}

async fn request_cancel_in_tx(
    mut tx: Transaction<'_, Postgres>,
    scope: &str,
    task_id: &str,
) -> Result<bool, sqlx::Error> {
    let row: Option<(String, bool, bool)> = sqlx::query_as(
        "SELECT owner, heartbeat_managed, (expires_at >= now())
           FROM a2a_task_claims
          WHERE scope = $1 AND task_id = $2
            FOR NO KEY UPDATE",
    )
    .bind(scope)
    .bind(task_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((owner, managed, direct_live)) = row else {
        return Ok(false);
    };
    let live = if managed {
        heartbeat_is_live(&mut tx, &owner).await?
    } else {
        direct_live
    };
    if !live {
        return Ok(false);
    }
    let done = sqlx::query(
        "UPDATE a2a_task_claims SET cancel_requested = TRUE
          WHERE scope = $1 AND task_id = $2",
    )
    .bind(scope)
    .bind(task_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(done.rows_affected() > 0)
}

/// Marks a live claim (direct or heartbeat-managed) for cancellation. Locks the
/// claim row `FOR NO KEY UPDATE` before reading `a2a_replica_heartbeats` in a
/// fresh snapshot so a concurrent `RENEW_SQL` promotion cannot cause EPQ to
/// miss the newly inserted heartbeat row.
pub(in crate::store::claim::postgres) async fn request_cancel(
    store: &PostgresTurnClaims,
    scope: &str,
    task_id: &str,
) -> A2aResult<bool> {
    let pool = &store.pool;
    crate::store::pg_retry::retry(&*store.metrics, || async move {
        let tx = pool.begin().await?;
        request_cancel_in_tx(tx, scope, task_id).await
    })
    .await
    .map_err(|e| failed("cancel", &e))
}

async fn sweep_candidates(
    tx: &mut Transaction<'_, Postgres>,
    older_ms: i64,
) -> Result<Vec<(String, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT c.scope, c.task_id
           FROM a2a_task_claims c
          WHERE CASE WHEN c.heartbeat_managed THEN NOT EXISTS (
                SELECT 1 FROM a2a_replica_heartbeats h
                 WHERE h.owner = c.owner
                   AND h.expires_at >= now() - $1 * interval '1 millisecond'
            ) ELSE c.expires_at < now() - $1 * interval '1 millisecond' END
          ORDER BY c.scope, c.task_id",
    )
    .bind(older_ms)
    .fetch_all(&mut **tx)
    .await
}

async fn lock_sweep_candidates(
    tx: &mut Transaction<'_, Postgres>,
    candidates: &[(String, String)],
    older_ms: i64,
) -> Result<Vec<LockedClaim>, sqlx::Error> {
    let scopes: Vec<&str> = candidates.iter().map(|(s, _)| s.as_str()).collect();
    let task_ids: Vec<&str> = candidates.iter().map(|(_, t)| t.as_str()).collect();
    sqlx::query_as(
        "SELECT c.scope, c.task_id, c.owner, c.heartbeat_managed,
                (c.expires_at < now() - $1 * interval '1 millisecond')
           FROM a2a_task_claims c
           JOIN unnest($2::text[], $3::text[]) AS u(scope, task_id)
             ON c.scope = u.scope AND c.task_id = u.task_id
          ORDER BY c.scope, c.task_id
            FOR UPDATE OF c SKIP LOCKED",
    )
    .bind(older_ms)
    .bind(&scopes)
    .bind(&task_ids)
    .fetch_all(&mut **tx)
    .await
}

async fn sweep_claims_in_tx(
    mut tx: Transaction<'_, Postgres>,
    older_ms: i64,
) -> Result<u64, sqlx::Error> {
    let candidates = sweep_candidates(&mut tx, older_ms).await?;
    if candidates.is_empty() {
        return Ok(0);
    }
    let locked = lock_sweep_candidates(&mut tx, &candidates, older_ms).await?;
    if locked.is_empty() {
        return Ok(0);
    }
    let live_owners = live_heartbeat_owners(&mut tx, &locked, older_ms).await?;
    let (mut del_scopes, mut del_tasks) = (Vec::new(), Vec::new());
    for (scope, task_id, owner, managed, direct_expired) in &locked {
        let expired = if *managed {
            !live_owners.contains(owner.as_str())
        } else {
            *direct_expired
        };
        if expired {
            del_scopes.push(scope.as_str());
            del_tasks.push(task_id.as_str());
        }
    }
    if del_scopes.is_empty() {
        return Ok(0);
    }
    let done = sqlx::query(
        "DELETE FROM a2a_task_claims c
          USING unnest($1::text[], $2::text[]) AS u(scope, task_id)
          WHERE c.scope = u.scope AND c.task_id = u.task_id",
    )
    .bind(&del_scopes)
    .bind(&del_tasks)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(done.rows_affected())
}

/// Deletes expired claims (direct or heartbeat-managed) without triggering EPQ
/// skew against concurrent `RENEW_SQL` promotions.
pub(in crate::store::claim::postgres) async fn sweep_claims(
    store: &PostgresTurnClaims,
    older_ms: i64,
) -> A2aResult<u64> {
    let pool = store.renewal_pool();
    crate::store::pg_retry::retry(&*store.metrics, || async move {
        let tx = pool.begin().await?;
        sweep_claims_in_tx(tx, older_ms).await
    })
    .await
    .map_err(|e| failed("sweep", &e))
}

async fn lock_conflicted_claims(
    tx: &mut Transaction<'_, Postgres>,
    conflicted: &[(String, String)],
) -> Result<Vec<LockedClaim>, sqlx::Error> {
    let scopes: Vec<&str> = conflicted.iter().map(|(s, _)| s.as_str()).collect();
    let task_ids: Vec<&str> = conflicted.iter().map(|(_, t)| t.as_str()).collect();
    // `SKIP LOCKED` prevents AB-BA deadlocks against fenced writes
    // (`a2a_task_claims` -> `tasks`) while `take_abandoned_batch` holds
    // `FOR UPDATE OF t`, and skips claims being actively promoted by `RENEW_SQL`.
    sqlx::query_as(
        "SELECT c.scope, c.task_id, c.owner, c.heartbeat_managed, (c.expires_at >= now())
           FROM a2a_task_claims c
           JOIN unnest($1::text[], $2::text[]) AS u(scope, task_id)
             ON c.scope = u.scope AND c.task_id = u.task_id
          ORDER BY c.scope, c.task_id
            FOR UPDATE OF c SKIP LOCKED",
    )
    .bind(&scopes)
    .bind(&task_ids)
    .fetch_all(&mut **tx)
    .await
}

/// Locks conflicted existing claim rows `FOR UPDATE OF c SKIP LOCKED`, verifies
/// liveness against `a2a_replica_heartbeats` in a fresh snapshot, and takes
/// over confirmed-expired rows.
async fn take_over_conflicted(
    tx: &mut Transaction<'_, Postgres>,
    conflicted: &[(String, String)],
    owner: &str,
    ttl_ms: i64,
    batch_nonce: &str,
) -> Result<Vec<ClaimedAbandoned>, sqlx::Error> {
    let locked = lock_conflicted_claims(tx, conflicted).await?;
    if locked.is_empty() {
        return Ok(Vec::new());
    }
    let live_owners = live_heartbeat_owners(tx, &locked, 0).await?;
    let (mut up_scopes, mut up_tasks, mut up_tokens) = (Vec::new(), Vec::new(), Vec::new());
    for (scope, task_id, row_owner, managed, direct_live) in &locked {
        let live = if *managed {
            live_owners.contains(row_owner.as_str())
        } else {
            *direct_live
        };
        if !live {
            up_scopes.push(scope.as_str());
            up_tasks.push(task_id.as_str());
            up_tokens.push(format!("{batch_nonce}:u:{}", up_tokens.len() + 1));
        }
    }
    if up_scopes.is_empty() {
        return Ok(Vec::new());
    }
    let updated: Vec<(String, String, String)> = sqlx::query_as(
        "UPDATE a2a_task_claims c
            SET owner = $1,
                token = u.token,
                cancel_requested = FALSE,
                expires_at = now() + $2 * interval '1 millisecond',
                heartbeat_managed = FALSE
           FROM unnest($3::text[], $4::text[], $5::text[]) AS u(scope, task_id, token)
          WHERE c.scope = u.scope AND c.task_id = u.task_id
         RETURNING c.scope, c.task_id, c.token",
    )
    .bind(owner)
    .bind(ttl_ms)
    .bind(&up_scopes)
    .bind(&up_tasks)
    .bind(&up_tokens)
    .fetch_all(&mut **tx)
    .await?;
    Ok(updated
        .into_iter()
        .map(|(scope, task_id, token)| ClaimedAbandoned {
            scope,
            task_id,
            token,
        })
        .collect())
}

async fn finish_abandoned_batch(
    mut tx: Transaction<'_, Postgres>,
    rows: Vec<(String, String, Option<String>)>,
    owner: &str,
    ttl_ms: i64,
    batch_nonce: &str,
) -> A2aResult<Vec<ClaimedAbandoned>> {
    let mut claimed = Vec::with_capacity(rows.len());
    let mut conflicted = Vec::new();
    for (scope, task_id, token) in rows {
        match token {
            Some(token) => claimed.push(ClaimedAbandoned {
                scope,
                task_id,
                token,
            }),
            None => conflicted.push((scope, task_id)),
        }
    }
    if !conflicted.is_empty() {
        let taken = take_over_conflicted(&mut tx, &conflicted, owner, ttl_ms, batch_nonce)
            .await
            .map_err(|e| failed("take_abandoned_batch", &e))?;
        claimed.extend(taken);
    }
    tx.commit()
        .await
        .map_err(|e| failed("take_abandoned_batch", &e))?;
    Ok(claimed)
}

/// Atomically selects and claims up to `limit` abandoned tasks using
/// `FOR UPDATE OF t SKIP LOCKED` so concurrent replicas never double-reap.
pub(in crate::store::claim::postgres) async fn take_abandoned_batch(
    store: &PostgresTurnClaims,
    owner: &str,
    ttl: Duration,
    quiet: Duration,
    hand_off_window: Duration,
    exclude_task_ids: &[String],
    limit: usize,
) -> A2aResult<Vec<ClaimedAbandoned>> {
    let Some(tasks) = store.tasks else {
        return Ok(Vec::new());
    };
    let sql = match tasks {
        ClaimedTasks::Plain => TAKE_ABANDONED_PLAIN_SQL,
        ClaimedTasks::Tenant => TAKE_ABANDONED_TENANT_SQL,
    };
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let batch_nonce = uuid::Uuid::new_v4().to_string();
    let ttl_ms = millis(ttl);
    // Checked, not retried: a dropped socket after commit would re-run and
    // leave the first batch's newly claimed tokens orphaned until TTL.
    let mut tx = crate::store::pg_retry::checked(store.pool.begin())
        .await
        .map_err(|e| failed("take_abandoned_batch", &e))?;
    let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(sql)
        .bind(millis(quiet))
        .bind(limit)
        .bind(millis(hand_off_window))
        .bind(owner)
        .bind(ttl_ms)
        .bind(exclude_task_ids)
        .bind(&batch_nonce)
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| failed("take_abandoned_batch", &e))?;
    finish_abandoned_batch(tx, rows, owner, ttl_ms, &batch_nonce).await
}

/// Partition-scoped counterpart to [`take_abandoned_batch`]: excludes
/// `(scope, task_id)` pairs so an active local turn in one partition never
/// blocks reaping an abandoned colliding `task_id` in another partition.
pub(in crate::store::claim::postgres) async fn take_abandoned_batch_scoped(
    store: &PostgresTurnClaims,
    owner: &str,
    ttl: Duration,
    quiet: Duration,
    hand_off_window: Duration,
    exclude_scoped: &[(String, String)],
    limit: usize,
) -> A2aResult<Vec<ClaimedAbandoned>> {
    let Some(tasks) = store.tasks else {
        return Ok(Vec::new());
    };
    let sql = match tasks {
        ClaimedTasks::Plain => TAKE_ABANDONED_PLAIN_SCOPED_SQL,
        ClaimedTasks::Tenant => TAKE_ABANDONED_TENANT_SCOPED_SQL,
    };
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let batch_nonce = uuid::Uuid::new_v4().to_string();
    let ttl_ms = millis(ttl);
    let excluded_partitions: Vec<&str> = exclude_scoped.iter().map(|(s, _)| s.as_str()).collect();
    let excluded_task_ids: Vec<&str> = exclude_scoped.iter().map(|(_, id)| id.as_str()).collect();
    let mut tx = crate::store::pg_retry::checked(store.pool.begin())
        .await
        .map_err(|e| failed("take_abandoned_batch_scoped", &e))?;
    let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(sql)
        .bind(millis(quiet))
        .bind(limit)
        .bind(millis(hand_off_window))
        .bind(owner)
        .bind(ttl_ms)
        .bind(&excluded_partitions)
        .bind(&excluded_task_ids)
        .bind(&batch_nonce)
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| failed("take_abandoned_batch_scoped", &e))?;
    finish_abandoned_batch(tx, rows, owner, ttl_ms, &batch_nonce).await
}
