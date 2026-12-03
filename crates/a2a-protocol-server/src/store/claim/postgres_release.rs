// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! `PostgresTurnClaims::release_unless_ended` (ENG07-D7).

use a2a_protocol_types::error::A2aResult;

use super::super::{ClaimRelease, ClaimedTasks};
use super::{PostgresTurnClaims, failed, steering};

/// `release_unless_ended`'s first statement: the claim row, locked. A
/// turn's fenced write locks it `FOR KEY SHARE` (`fence_sql!`), so it either
/// committed before this lock is granted, and the task read next is ended,
/// or waits for this transaction, finds the claim gone, and is refused.
const LOCK_CLAIM_SQL: &str =
    "SELECT scope, task_id FROM a2a_task_claims WHERE token = $1 FOR UPDATE";
const TASK_ENDED_PLAIN_SQL: &str = "SELECT EXISTS (SELECT 1 FROM tasks
    WHERE $1 = '' AND id = $2
      AND state IN ('TASK_STATE_COMPLETED', 'TASK_STATE_FAILED',
                    'TASK_STATE_CANCELED', 'TASK_STATE_REJECTED'))";
const TASK_ENDED_TENANT_SQL: &str = "SELECT EXISTS (SELECT 1 FROM tenant_tasks
    WHERE tenant_id = $1 AND id = $2
      AND state IN ('TASK_STATE_COMPLETED', 'TASK_STATE_FAILED',
                    'TASK_STATE_CANCELED', 'TASK_STATE_REJECTED'))";

/// Deletes the claim `token` names unless its task is stored ended.
pub(super) async fn unless_ended(
    store: &PostgresTurnClaims,
    token: &str,
) -> A2aResult<ClaimRelease> {
    let Some(tasks) = store.tasks else {
        return Ok(ClaimRelease::Unsupported);
    };
    let ended_sql = match tasks {
        ClaimedTasks::Plain => TASK_ENDED_PLAIN_SQL,
        ClaimedTasks::Tenant => TASK_ENDED_TENANT_SQL,
    };
    // Retried: a transaction that did not begin did nothing.
    let mut tx = crate::store::pg_retry::retry(&crate::metrics::NoopMetrics, || store.pool.begin())
        .await
        .map_err(|e| failed("release", &e))?;
    let claim: Option<(String, String)> = sqlx::query_as(LOCK_CLAIM_SQL)
        .bind(token)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| failed("release", &e))?;
    let Some((scope, task_id)) = claim else {
        return Ok(ClaimRelease::Released);
    };
    let ended: bool = sqlx::query_scalar(ended_sql)
        .bind(&scope)
        .bind(&task_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| failed("release", &e))?;
    if ended {
        tx.commit().await.map_err(|e| failed("release", &e))?;
        return Ok(ClaimRelease::KeptEnded);
    }
    sqlx::query("DELETE FROM a2a_task_claims WHERE token = $1")
        .bind(token)
        .execute(&mut *tx)
        .await
        .map_err(|e| failed("release", &e))?;
    tx.commit().await.map_err(|e| failed("release", &e))?;
    if store.steering_ready.initialized() {
        steering::forget(&store.pool, &*store.metrics, token).await?;
    }
    Ok(ClaimRelease::Released)
}
