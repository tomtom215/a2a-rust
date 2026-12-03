// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A `CancelTask` of a task no turn runs tells its log and webhooks that it
//! ended (COR-02). When that announce fails, the ending is still owed, and
//! something must say so: a claim row behind the terminal task, which the
//! reaper's `finish_ended` finds once it is stale and completes (ENG07-D4,
//! found by ENG-07's lifecycle trace, 2026-11-29). Until this change the
//! failure was only logged, no claim row existed, and no later look found
//! the task: its log never ended and its webhooks never heard.

#![cfg(feature = "sqlite")]

use std::time::Duration;

use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::params::CancelTaskParams;
use a2a_protocol_types::task::TaskState;

use super::remove_sqlite;
use super::repair::{Fault, Rig, rig_with};
#[cfg(feature = "postgres")]
use super::repair_cases::{drop_pg_schema, pg_rig_with};
use crate::agent_executor;
use crate::builder::RequestHandlerBuilder;
use crate::store::TaskStore;

struct Cancelable;
agent_executor!(Cancelable,
    execute: |_ctx, _queue| async { Ok(()) },
    cancel: |_ctx, _queue| async { Ok(()) }
);

/// The handler's claims live this long: the shortest `build` accepts.
const HANDLER_TTL: Duration = Duration::from_secs(3);

async fn an_unattended_cancel_whose_announce_fails_is_completed_by_the_reaper_on(rig: Rig) {
    let handler = RequestHandlerBuilder::new(Cancelable)
        .without_agent_card()
        .with_task_store_arc(std::sync::Arc::clone(&rig.store) as std::sync::Arc<dyn TaskStore>)
        .with_turn_claim_timing(HANDLER_TTL, Duration::from_secs(1))
        .build()
        .expect("builds");
    assert!(handler.turn_claims.is_some(), "the store's claims are used");

    *rig.store.fault.lock().unwrap() = Some(Fault::Append);
    let task = handler
        .on_cancel_task(CancelTaskParams::new(rig.id.clone()), None)
        .await
        .expect("cancelable");
    assert_eq!(task.status.state, TaskState::Canceled);
    assert!(
        rig.store.fault.lock().unwrap().is_none(),
        "the announce's append was refused"
    );
    assert_eq!(rig.ending().await.len(), 0, "the failed announce logged");
    assert!(
        !rig.claim_free().await,
        "nothing records that the cancel's ending is owed"
    );

    // The cancel's marker lives one handler time to live, and is stale to
    // the reaper one reaper time to live (one second) after that.
    tokio::time::sleep(HANDLER_TTL + Duration::from_millis(1300)).await;
    rig.reaper.look().await;
    let logged = rig.ending().await;
    assert_eq!(logged.len(), 1, "the ending is appended once: {logged:?}");
    assert!(matches!(
        &logged[0].event,
        StreamResponse::StatusUpdate(e) if e.status.state == TaskState::Canceled
    ));
    assert!(
        rig.claim_free().await,
        "the repaired task's marker is released"
    );
}

#[tokio::test]
async fn an_unattended_cancel_whose_announce_fails_is_completed_by_the_reaper() {
    // A `working` task with no claim row: its replica is gone and its claim
    // was swept, so the cancel finds no turn running it.
    let rig = rig_with(TaskState::Working, false).await;
    let path = rig.path.clone();
    an_unattended_cancel_whose_announce_fails_is_completed_by_the_reaper_on(rig).await;
    remove_sqlite(&path);
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_an_unattended_cancel_whose_announce_fails_is_completed_by_the_reaper() {
    let (rig, schema) = pg_rig_with(TaskState::Working, false).await;
    an_unattended_cancel_whose_announce_fails_is_completed_by_the_reaper_on(rig).await;
    drop_pg_schema(&schema).await;
}

/// An announce that succeeds leaves no marker: nothing is owed.
async fn an_unattended_cancel_told_leaves_no_claim_on(rig: Rig) {
    let handler = RequestHandlerBuilder::new(Cancelable)
        .without_agent_card()
        .with_task_store_arc(std::sync::Arc::clone(&rig.store) as std::sync::Arc<dyn TaskStore>)
        .with_turn_claim_timing(HANDLER_TTL, Duration::from_secs(1))
        .build()
        .expect("builds");
    handler
        .on_cancel_task(CancelTaskParams::new(rig.id.clone()), None)
        .await
        .expect("cancelable");
    assert_eq!(rig.ending().await.len(), 1, "the ending is logged");
    assert!(rig.claim_free().await, "a told ending keeps no marker");
}

#[tokio::test]
async fn an_unattended_cancel_told_leaves_no_claim() {
    let rig = rig_with(TaskState::Working, false).await;
    let path = rig.path.clone();
    an_unattended_cancel_told_leaves_no_claim_on(rig).await;
    remove_sqlite(&path);
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_an_unattended_cancel_told_leaves_no_claim() {
    let (rig, schema) = pg_rig_with(TaskState::Working, false).await;
    an_unattended_cancel_told_leaves_no_claim_on(rig).await;
    drop_pg_schema(&schema).await;
}

/// The cancel stored `canceled` and then stopped before it announced, as a
/// process killed there stops (the request dropped once its write landed):
/// the ending must still be recorded as owed, and the reaper completes it.
/// Until 2026-12-03 a failed read after the write stood in for the kill; a
/// cancel now answers the status it wrote when that read fails (FUP-04). Until
/// 2026-11-29 the record was taken after the write (ENG07-D4's first fix),
/// and an error or a kill between the two left an ended task with nothing
/// saying its ending was owed (the review of 2026-11-29).
async fn a_cancel_that_fails_after_its_write_still_leaves_its_ending_owed_on(rig: Rig) {
    let handler = RequestHandlerBuilder::new(Cancelable)
        .without_agent_card()
        .with_task_store_arc(std::sync::Arc::clone(&rig.store) as std::sync::Arc<dyn TaskStore>)
        .with_turn_claim_timing(HANDLER_TTL, Duration::from_secs(1))
        .build()
        .expect("builds");
    *rig.store.fault.lock().unwrap() = Some(Fault::StatusWriteThenStop);
    let answer = tokio::time::timeout(
        Duration::from_millis(500),
        handler.on_cancel_task(CancelTaskParams::new(rig.id.clone()), None),
    )
    .await;
    assert!(answer.is_err(), "stopped after the write: {answer:?}");
    assert_eq!(
        rig.store
            .inner
            .get(&a2a_protocol_types::task::TaskId::new(rig.id.as_str()))
            .await
            .unwrap()
            .unwrap()
            .status
            .state,
        TaskState::Canceled,
        "the write landed"
    );
    assert!(
        !rig.claim_free().await,
        "nothing records that the cancel's ending is owed"
    );
    tokio::time::sleep(HANDLER_TTL + Duration::from_millis(1300)).await;
    rig.reaper.look().await;
    let logged = rig.ending().await;
    assert_eq!(logged.len(), 1, "the ending is appended once: {logged:?}");
    assert!(rig.claim_free().await);
}

#[tokio::test]
async fn a_cancel_that_fails_after_its_write_still_leaves_its_ending_owed() {
    let rig = rig_with(TaskState::Working, false).await;
    let path = rig.path.clone();
    a_cancel_that_fails_after_its_write_still_leaves_its_ending_owed_on(rig).await;
    remove_sqlite(&path);
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_cancel_that_fails_after_its_write_still_leaves_its_ending_owed() {
    let (rig, schema) = pg_rig_with(TaskState::Working, false).await;
    a_cancel_that_fails_after_its_write_still_leaves_its_ending_owed_on(rig).await;
    drop_pg_schema(&schema).await;
}
