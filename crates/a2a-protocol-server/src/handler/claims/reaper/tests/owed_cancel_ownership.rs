// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Who owns an unattended `CancelTask`'s claim while it runs (FUP-03). The
//! claim it takes before its hook records that the task's ending is owed;
//! it is not proof that the cancel still owns the task when it writes. A
//! hook can outlast the claim's time to live, and a claim the store did not
//! renew can be taken by another owner meanwhile. The claim is renewed
//! while the cancel holds it, as a turn's is, and the cancel's status write
//! is fenced by it, so a stale canceller changes nothing a new owner holds.

#![cfg(feature = "sqlite")]

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::params::CancelTaskParams;
use a2a_protocol_types::task::{TaskId, TaskState};

use super::remove_sqlite;
use super::repair::{Rig, rig_with};
use crate::builder::RequestHandlerBuilder;
use crate::executor::AgentExecutor;
use crate::request_context::RequestContext;
use crate::store::{TaskStore, TurnClaimStore};
use crate::streaming::EventQueueWriter;

/// The handler's claims live this long, renewed every second.
const HANDLER_TTL: Duration = Duration::from_secs(3);

/// A cancel hook that takes as long as `wait`, then tries to claim the task
/// for another owner: `took` says whether it could.
struct Slow {
    claims: Arc<dyn TurnClaimStore>,
    wait: Duration,
    took: Arc<AtomicBool>,
}

impl AgentExecutor for Slow {
    fn execute<'a>(
        &'a self,
        _ctx: &'a RequestContext,
        _queue: &'a dyn EventQueueWriter,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }
    fn cancel<'a>(
        &'a self,
        ctx: &'a RequestContext,
        _queue: &'a dyn EventQueueWriter,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            tokio::time::sleep(self.wait).await;
            let took = self
                .claims
                .claim(
                    "",
                    &ctx.task_id.0,
                    "another-replica",
                    &uuid::Uuid::new_v4().to_string(),
                    Duration::from_secs(60),
                )
                .await?;
            self.took.store(took, Ordering::SeqCst);
            Ok(())
        })
    }
}

fn slow(rig: &Rig) -> (crate::RequestHandler, Arc<AtomicBool>) {
    let took = Arc::new(AtomicBool::new(false));
    let handler = RequestHandlerBuilder::new(Slow {
        claims: Arc::clone(&rig.claims_store),
        // Past the time to live, and past the four fifths after which an
        // unproven claim is given up.
        wait: HANDLER_TTL + Duration::from_millis(1300),
        took: Arc::clone(&took),
    })
    .without_agent_card()
    .with_task_store_arc(Arc::clone(&rig.store) as Arc<dyn TaskStore>)
    .with_turn_claim_timing(HANDLER_TTL, Duration::from_secs(1))
    .build()
    .expect("builds");
    (handler, took)
}

async fn stored(rig: &Rig) -> TaskState {
    rig.store
        .inner
        .get(&TaskId::new(rig.id.as_str()))
        .await
        .unwrap()
        .unwrap()
        .status
        .state
}

/// A hook slower than the claim's time to live: the claim is renewed while
/// the cancel holds it, so no other owner takes the task meanwhile, and the
/// cancel ends it and tells its ending once. Until FUP-03 the claim was
/// never renewed, went stale during the hook, and another owner took it.
#[tokio::test]
async fn a_slow_hook_keeps_the_cancels_claim() {
    let rig = rig_with(TaskState::Working, false).await;
    let (h, took) = slow(&rig);
    let answer = h
        .on_cancel_task(CancelTaskParams::new(rig.id.clone()), None)
        .await;
    assert!(!took.load(Ordering::SeqCst), "another owner took the claim");
    assert_eq!(
        answer.map(|t| t.status.state).ok(),
        Some(TaskState::Canceled)
    );
    assert_eq!(rig.ending().await.len(), 1, "told once");
    assert!(rig.claim_free().await);
    remove_sqlite(&rig.path);
}

/// A cancel hook that stands for a pause of the cancelling replica long
/// enough for its claim to expire and be taken: it deletes the claim row
/// from the store, as an expiry and a takeover do, and claims the task for
/// another owner.
struct TakenOver {
    claims: Arc<dyn TurnClaimStore>,
    row: Row,
}

/// Where the claim row lives.
enum Row {
    /// The SQLite file at this URL.
    Sqlite(String),
    /// The PostgreSQL schema of this name, at `A2A_TEST_POSTGRES_URL`.
    #[cfg(feature = "postgres")]
    Postgres(String),
}

impl Row {
    async fn delete(&self, task_id: &str) {
        match self {
            Self::Sqlite(url) => {
                let pool = sqlx::SqlitePool::connect(url).await.unwrap();
                sqlx::query("DELETE FROM a2a_task_claims WHERE task_id = ?1")
                    .bind(task_id)
                    .execute(&pool)
                    .await
                    .unwrap();
                pool.close().await;
            }
            #[cfg(feature = "postgres")]
            Self::Postgres(schema) => {
                let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
                let pool = sqlx::PgPool::connect(&url).await.unwrap();
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "DELETE FROM {schema}.a2a_task_claims WHERE task_id = $1"
                )))
                .bind(task_id)
                .execute(&pool)
                .await
                .unwrap();
                pool.close().await;
            }
        }
    }
}

impl AgentExecutor for TakenOver {
    fn execute<'a>(
        &'a self,
        _ctx: &'a RequestContext,
        _queue: &'a dyn EventQueueWriter,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }
    fn cancel<'a>(
        &'a self,
        ctx: &'a RequestContext,
        _queue: &'a dyn EventQueueWriter,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            self.row.delete(&ctx.task_id.0).await;
            assert!(
                self.claims
                    .claim(
                        "",
                        &ctx.task_id.0,
                        "another-replica",
                        &uuid::Uuid::new_v4().to_string(),
                        Duration::from_secs(60),
                    )
                    .await?
            );
            Ok(())
        })
    }
}

/// The cancel's claim was taken by another owner while its hook ran. The
/// stale canceller's write is fenced by the claim it no longer holds: the
/// store refuses it, the task is as the new owner has it, nothing is told,
/// and the new owner's claim stays. Until FUP-03 the write was not fenced,
/// and `canceled` was written over the new owner's turn.
async fn a_cancel_whose_claim_was_taken_over_changes_nothing_on(rig: &Rig, row: Row) {
    let h = RequestHandlerBuilder::new(TakenOver {
        claims: Arc::clone(&rig.claims_store),
        row,
    })
    .without_agent_card()
    .with_task_store_arc(Arc::clone(&rig.store) as Arc<dyn TaskStore>)
    .with_turn_claim_timing(HANDLER_TTL, Duration::from_secs(1))
    .build()
    .expect("builds");
    let answer = h
        .on_cancel_task(CancelTaskParams::new(rig.id.clone()), None)
        .await;
    assert!(answer.is_err(), "{answer:?}");
    assert_eq!(stored(rig).await, TaskState::Working);
    assert!(rig.ending().await.is_empty(), "nothing told");
    assert!(!rig.claim_free().await, "the new owner's claim stays");
}

#[tokio::test]
async fn a_cancel_whose_claim_was_taken_over_changes_nothing() {
    let rig = rig_with(TaskState::Working, false).await;
    let row = Row::Sqlite(format!("sqlite:{}", rig.path.display()));
    a_cancel_whose_claim_was_taken_over_changes_nothing_on(&rig, row).await;
    remove_sqlite(&rig.path);
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_cancel_whose_claim_was_taken_over_changes_nothing() {
    let (rig, schema) = super::repair_cases::pg_rig_with(TaskState::Working, false).await;
    a_cancel_whose_claim_was_taken_over_changes_nothing_on(&rig, Row::Postgres(schema.clone()))
        .await;
    super::repair_cases::drop_pg_schema(&schema).await;
}
