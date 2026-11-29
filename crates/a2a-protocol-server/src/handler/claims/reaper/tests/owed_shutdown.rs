// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Shutdown frees this replica's turn claims so another replica can take
//! the tasks at once (`release_turn_claims`). A turn that had stored its
//! task's ending, and not yet appended it, then has its append refused (the
//! fence needs the claim row) and keeps its claim for the reaper, but the
//! row is already gone: nothing records that the ending is owed (ENG07-D7,
//! found by ENG-07's lifecycle trace, 2026-11-29). Now shutdown, once it has
//! released them, leaves an owed-ending claim behind each task it finds
//! ended, which the reaper's `finish_ended` completes.

#![cfg(feature = "sqlite")]

use std::time::Duration;

use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
use a2a_protocol_types::task::{TaskId, TaskState, TaskStatus};

use super::repair::{Fault, Rig, rig_with};
use super::{remove_sqlite, task};
use crate::agent_executor;
use crate::builder::RequestHandlerBuilder;
use crate::handler::claims::TurnAttempt;
use crate::store::TaskStore;
use crate::store::tenant::TenantContext;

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
#[tokio::test]
async fn a_running_task_is_freed_at_shutdown() {
    let rig = rig_with(TaskState::Working, false).await;
    shut_down_holding(&handler(&rig), &TaskId::new(rig.id.as_str())).await;
    assert!(rig.claim_free().await, "a running task's claim was kept");
    remove_sqlite(&rig.path);
}

/// A task shutdown cannot read again may have ended: it is marked.
#[tokio::test]
async fn a_task_shutdown_cannot_read_is_marked() {
    let rig = rig_with(TaskState::Working, false).await;
    let handler = handler(&rig);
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
    remove_sqlite(&rig.path);
}

#[tokio::test]
async fn a_turn_whose_ending_shutdown_cut_off_is_completed_by_the_reaper() {
    let rig = rig_with(TaskState::Working, false).await;
    let handler = handler(&rig);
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
        // Shutdown frees the claims before the turn appends the ending.
        handler.release_turn_claims(Duration::from_secs(5)).await;
        let ending = StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
            id.clone(),
            a2a_protocol_types::task::ContextId::new("ctx"),
            TaskStatus::new(TaskState::Completed),
        ));
        assert!(
            rig.store.append_event(&id, 1, &ending).await.is_err(),
            "the append is fenced out once the claim is released"
        );
        // The turn's ending is owed: it keeps its claim, as the processor does.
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
    remove_sqlite(&rig.path);
}
