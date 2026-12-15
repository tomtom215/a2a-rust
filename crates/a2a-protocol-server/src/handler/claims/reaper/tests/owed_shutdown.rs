// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Shutdown frees this replica's turn claims so another replica can take
//! the tasks at once (`release_turn_claims`). A turn that had stored its
//! task's ending, and not yet appended it, used to have its append refused
//! (the fence needs the claim row) with the row that recorded the debt gone
//! (ENG07-D7, found by ENG-07's lifecycle trace, 2026-11-29). Shutdown then
//! left an owed-ending claim after the release, which left a window: a
//! process killed between the two lost it (the review of 2026-11-29). Now a
//! store that can decide releases a claim unless its task is stored ended,
//! in one step (`release_unless_ended`), and only a store that cannot
//! (in-memory claims, process-local) takes the two steps.

#![cfg(feature = "sqlite")]

use std::time::Duration;

use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
use a2a_protocol_types::task::{TaskId, TaskState, TaskStatus};

use super::repair::{Fault, Rig, rig_with};
#[cfg(feature = "postgres")]
use super::repair_cases::{drop_pg_schema, pg_rig_with};
use super::{remove_sqlite, task};
use crate::agent_executor;
use crate::builder::RequestHandlerBuilder;
use crate::handler::claims::TurnAttempt;
use crate::store::tenant::TenantContext;
use crate::store::{EventLog, TaskRepository, TaskStore};

struct Idle;
agent_executor!(Idle, |_ctx, _queue| async { Ok(()) });

const HANDLER_TTL: Duration = Duration::from_secs(3);

fn handler(rig: &Rig) -> crate::handler::RequestHandler {
    RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_task_store_arc(std::sync::Arc::clone(&rig.store) as std::sync::Arc<dyn TaskStore>)
        .with_turn_claim_timing(HANDLER_TTL, Duration::from_secs(1))
        .build()
        .expect("builds")
}

/// A turn holding the task's claim when shutdown releases the claims.
async fn shut_down_holding(handler: &crate::handler::RequestHandler, id: &TaskId) {
    TenantContext::scope_request("", async {
        let TurnAttempt::Held(claim) = handler.try_claim_turn(id).await.expect("claim") else {
            panic!("the task is free");
        };
        handler.release_turn_claims(Duration::from_secs(5)).await;
        drop(claim);
    })
    .await;
}

/// A task still running is freed for another replica at once, as before:
/// no claim is left behind it.
async fn a_running_task_is_freed_at_shutdown_on(rig: Rig) {
    shut_down_holding(&handler(&rig), &TaskId::new(rig.id.as_str())).await;
    assert!(rig.claim_free().await, "a running task's claim was kept");
}

#[tokio::test]
async fn a_running_task_is_freed_at_shutdown() {
    let rig = rig_with(TaskState::Working, false).await;
    let path = rig.path.clone();
    a_running_task_is_freed_at_shutdown_on(rig).await;
    remove_sqlite(&path);
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_running_task_is_freed_at_shutdown() {
    let (rig, schema) = pg_rig_with(TaskState::Working, false).await;
    a_running_task_is_freed_at_shutdown_on(rig).await;
    drop_pg_schema(&schema).await;
}

/// SQLite's claims behind a store that cannot release conditionally: every
/// method forwarded but `release_unless_ended`, which keeps the trait's
/// default, `Unsupported`, as the in-memory claims do. Shutdown then takes
/// its two-step path.
pub(super) struct Undecided(pub(super) std::sync::Arc<dyn crate::store::TurnClaimStore>);

type ClaimFut<'a, T> = std::pin::Pin<
    Box<dyn std::future::Future<Output = a2a_protocol_types::error::A2aResult<T>> + Send + 'a>,
>;

impl crate::store::TurnClaimStore for Undecided {
    fn claim<'a>(
        &'a self,
        scope: &'a str,
        task_id: &'a str,
        owner: &'a str,
        token: &'a str,
        ttl: Duration,
    ) -> ClaimFut<'a, bool> {
        self.0.claim(scope, task_id, owner, token, ttl)
    }
    fn release<'a>(&'a self, token: &'a str) -> ClaimFut<'a, ()> {
        self.0.release(token)
    }
    fn renew<'a>(
        &'a self,
        owner: &'a str,
        tokens: &'a [String],
        ttl: Duration,
    ) -> ClaimFut<'a, Vec<crate::store::HeldClaim>> {
        self.0.renew(owner, tokens, ttl)
    }
    fn request_cancel<'a>(&'a self, scope: &'a str, task_id: &'a str) -> ClaimFut<'a, bool> {
        self.0.request_cancel(scope, task_id)
    }
    fn sweep(&self, older_than: Duration) -> ClaimFut<'_, u64> {
        self.0.sweep(older_than)
    }
    fn abandoned(&self, quiet: Duration, limit: usize) -> ClaimFut<'_, Vec<(String, String)>> {
        self.0.abandoned(quiet, limit)
    }
    fn ended_unreleased(
        &self,
        quiet: Duration,
        limit: usize,
    ) -> ClaimFut<'_, Vec<(String, String)>> {
        self.0.ended_unreleased(quiet, limit)
    }
}

/// A handler over `rig` whose claims cannot release conditionally.
fn undecided(rig: &Rig) -> crate::handler::RequestHandler {
    rig.store
        .undecided_claims
        .store(true, std::sync::atomic::Ordering::SeqCst);
    handler(rig)
}

/// The two-step path: a task shutdown cannot read again may have ended, so
/// it is marked.
async fn a_task_shutdown_cannot_read_is_marked_on(rig: Rig) {
    let handler = undecided(&rig);
    let id = TaskId::new(rig.id.as_str());
    TenantContext::scope_request("", async {
        let TurnAttempt::Held(claim) = handler.try_claim_turn(&id).await.expect("claim") else {
            panic!("the task is free");
        };
        *rig.store.fault.lock().unwrap() = Some(Fault::TaskRead);
        handler.release_turn_claims(Duration::from_secs(5)).await;
        assert!(rig.store.fault.lock().unwrap().is_none(), "the read failed");
        drop(claim);
    })
    .await;
    assert!(!rig.claim_free().await, "an unread task was not marked");
}

#[tokio::test]
async fn a_task_shutdown_cannot_read_is_marked() {
    let rig = rig_with(TaskState::Working, false).await;
    let path = rig.path.clone();
    a_task_shutdown_cannot_read_is_marked_on(rig).await;
    remove_sqlite(&path);
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_task_shutdown_cannot_read_is_marked() {
    let (rig, schema) = pg_rig_with(TaskState::Working, false).await;
    a_task_shutdown_cannot_read_is_marked_on(rig).await;
    drop_pg_schema(&schema).await;
}

/// The turn stored its ending, then shutdown freed the claims, then the
/// process was killed before the turn appended the ending. Whichever path
/// shutdown took, something records that the ending is owed and the reaper
/// completes it: the atomic release keeps the claim behind the ended task;
/// the two-step path (a store that cannot decide) marks it.
async fn killed_after_shutdown(rig: &Rig, handler: &crate::handler::RequestHandler) {
    let id = TaskId::new(rig.id.as_str());
    TenantContext::scope_request("", async {
        let TurnAttempt::Held(claim) = handler.try_claim_turn(&id).await.expect("claim") else {
            panic!("the task is free");
        };
        // The turn stores its ending, fenced by its claim.
        rig.store
            .save_status_delta(&task(&rig.id, TaskState::Completed))
            .await
            .expect("the ending is stored");
        handler.release_turn_claims(Duration::from_secs(5)).await;
        // Killed here: the turn's claim is neither renewed nor released.
        claim.keep_for_repair();
        drop(claim);
    })
    .await;

    assert_eq!(rig.ending().await.len(), 0);
    assert!(
        !rig.claim_free().await,
        "nothing records that the turn's ending is owed"
    );
    tokio::time::sleep(HANDLER_TTL + Duration::from_millis(1300)).await;
    rig.reaper.look().await;
    let logged = rig.ending().await;
    assert_eq!(logged.len(), 1, "the ending is appended once: {logged:?}");
    assert!(matches!(
        &logged[0].event,
        StreamResponse::StatusUpdate(e) if e.status.state == TaskState::Completed
    ));
    assert!(
        rig.claim_free().await,
        "the repaired task's claim is released"
    );
}

async fn a_turn_killed_after_shutdown_released_atomically_is_completed_by_the_reaper_on(rig: Rig) {
    killed_after_shutdown(&rig, &handler(&rig)).await;
}

#[tokio::test]
async fn a_turn_killed_after_shutdown_released_atomically_is_completed_by_the_reaper() {
    let rig = rig_with(TaskState::Working, false).await;
    let path = rig.path.clone();
    a_turn_killed_after_shutdown_released_atomically_is_completed_by_the_reaper_on(rig).await;
    remove_sqlite(&path);
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_turn_killed_after_shutdown_released_atomically_is_completed_by_the_reaper() {
    let (rig, schema) = pg_rig_with(TaskState::Working, false).await;
    a_turn_killed_after_shutdown_released_atomically_is_completed_by_the_reaper_on(rig).await;
    drop_pg_schema(&schema).await;
}

async fn a_turn_killed_after_shutdown_released_in_two_steps_is_completed_by_the_reaper_on(
    rig: Rig,
) {
    let handler = undecided(&rig);
    killed_after_shutdown(&rig, &handler).await;
}

#[tokio::test]
async fn a_turn_killed_after_shutdown_released_in_two_steps_is_completed_by_the_reaper() {
    let rig = rig_with(TaskState::Working, false).await;
    let path = rig.path.clone();
    a_turn_killed_after_shutdown_released_in_two_steps_is_completed_by_the_reaper_on(rig).await;
    remove_sqlite(&path);
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_turn_killed_after_shutdown_released_in_two_steps_is_completed_by_the_reaper() {
    let (rig, schema) = pg_rig_with(TaskState::Working, false).await;
    a_turn_killed_after_shutdown_released_in_two_steps_is_completed_by_the_reaper_on(rig).await;
    drop_pg_schema(&schema).await;
}

/// With the atomic release the turn keeps its claim and appends its ending
/// itself, after shutdown freed the others: nothing waits for the reaper.
async fn a_turn_ending_after_shutdown_appends_under_its_kept_claim_on(rig: Rig) {
    let handler = handler(&rig);
    let id = TaskId::new(rig.id.as_str());
    TenantContext::scope_request("", async {
        let TurnAttempt::Held(claim) = handler.try_claim_turn(&id).await.expect("claim") else {
            panic!("the task is free");
        };
        rig.store
            .save_status_delta(&task(&rig.id, TaskState::Completed))
            .await
            .expect("the ending is stored");
        handler.release_turn_claims(Duration::from_secs(5)).await;
        let ending = StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
            id.clone(),
            a2a_protocol_types::task::ContextId::new("ctx"),
            TaskStatus::new(TaskState::Completed),
        ));
        rig.store
            .append_event(&id, 1, &ending)
            .await
            .expect("appended under the kept claim");
        drop(claim);
    })
    .await;
    assert_eq!(rig.ending().await.len(), 1);
}

#[tokio::test]
async fn a_turn_ending_after_shutdown_appends_under_its_kept_claim() {
    let rig = rig_with(TaskState::Working, false).await;
    let path = rig.path.clone();
    a_turn_ending_after_shutdown_appends_under_its_kept_claim_on(rig).await;
    remove_sqlite(&path);
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_turn_ending_after_shutdown_appends_under_its_kept_claim() {
    let (rig, schema) = pg_rig_with(TaskState::Working, false).await;
    a_turn_ending_after_shutdown_appends_under_its_kept_claim_on(rig).await;
    drop_pg_schema(&schema).await;
}
