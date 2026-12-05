// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The reaper's terminal writes whose outcome it cannot tell from their
//! answer (FUP-02). An error from a status write is not proof the write did
//! not land: a reply lost after the commit is an error too. The reaper's
//! claim is the only record that the task's ending is owed, so it is kept
//! unless the write is known to have landed (and the ending is then told)
//! or known not to have and a later pass will find the task again: the
//! abandoned-claim look, once the kept claim is stale, fails a task still
//! running or completes the ending of one that ended (`finish_ended`).
//! Until FUP-02 `Reaper::fail` and the parked pass released the claim on any
//! write error, and a write that had landed left a finished task whose
//! ending no later look would find.

#![cfg(feature = "sqlite")]

use std::sync::Arc;
use std::time::Duration;

use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::task::{TaskId, TaskState};

use super::remove_sqlite;
use super::repair::{Fault, Rig, rig_from, rig_with};
use crate::store::LeaseStore;

/// The reaper's claims live this long (the rig's).
const TTL: Duration = Duration::from_secs(1);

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

/// After the faulty look: the claim is held and nothing is logged; then,
/// the claim stale, the next look ends the task in `state` and logs that
/// ending once, and the webhook is told.
async fn owed_until_the_next_look(rig: &Rig, state: TaskState) {
    assert!(!rig.claim_free().await, "the claim was released");
    assert_eq!(rig.ending().await.len(), 0);
    tokio::time::sleep(2 * TTL + Duration::from_millis(300)).await;
    rig.reaper.look().await;
    let logged = rig.ending().await;
    assert_eq!(logged.len(), 1, "the ending is logged once: {logged:?}");
    assert!(matches!(
        &logged[0].event,
        StreamResponse::StatusUpdate(e) if e.status.state == state
    ));
    assert_eq!(stored(rig).await, state);
    assert!(rig.claim_free().await, "released once the ending is told");
}

/// After a look whose write's reply was lost and read back: the task ended
/// in `state`, that ending logged once, and the claim released.
async fn told_at_once(rig: &Rig, state: TaskState) {
    assert_eq!(stored(rig).await, state);
    let logged = rig.ending().await;
    assert_eq!(logged.len(), 1, "the ending is logged once: {logged:?}");
    assert!(matches!(
        &logged[0].event,
        StreamResponse::StatusUpdate(e) if e.status.state == state
    ));
    assert!(rig.claim_free().await, "released once the ending is told");
}

/// The abandoned-task path: each fault on its terminal write, and on its
/// read, keeps the claim, and the next look ends the task `failed` once.
async fn a_task_left_running_keeps_its_claim_through(rig: Rig, fault: Fault) {
    *rig.store.fault.lock().unwrap() = Some(fault);
    rig.reaper.look().await;
    owed_until_the_next_look(&rig, TaskState::Failed).await;
}

#[tokio::test]
async fn a_task_left_running_whose_failed_write_cannot_be_read_back_keeps_its_claim() {
    let rig = rig_from(TaskState::Working).await;
    let path = rig.path.clone();
    a_task_left_running_keeps_its_claim_through(rig, Fault::StatusWriteLostUnread).await;
    remove_sqlite(&path);
}

/// A lost reply is read back: the stored status is this write's, so the
/// ending is told at once and the claim released. Until FUP-02 the claim
/// was released and the ending never told: nothing was logged, then or on
/// any later look.
async fn a_task_left_running_whose_failed_write_reply_is_lost_is_told_on(rig: Rig) {
    *rig.store.fault.lock().unwrap() = Some(Fault::StatusWriteLost);
    rig.reaper.look().await;
    told_at_once(&rig, TaskState::Failed).await;
}

#[tokio::test]
async fn a_task_left_running_whose_failed_write_reply_is_lost_is_told() {
    let rig = rig_from(TaskState::Working).await;
    let path = rig.path.clone();
    a_task_left_running_whose_failed_write_reply_is_lost_is_told_on(rig).await;
    remove_sqlite(&path);
}

#[tokio::test]
async fn a_task_left_running_whose_failed_write_fails_keeps_its_claim() {
    let rig = rig_from(TaskState::Working).await;
    let path = rig.path.clone();
    a_task_left_running_keeps_its_claim_through(rig, Fault::StatusWriteFails).await;
    remove_sqlite(&path);
}

#[tokio::test]
async fn a_task_left_running_that_cannot_be_read_keeps_its_claim() {
    let rig = rig_from(TaskState::Working).await;
    let path = rig.path.clone();
    a_task_left_running_keeps_its_claim_through(rig, Fault::TaskRead).await;
    remove_sqlite(&path);
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_task_left_running_whose_failed_write_reply_is_lost_is_told() {
    let (rig, schema) = super::repair_cases::pg_rig_with(TaskState::Working, true).await;
    a_task_left_running_whose_failed_write_reply_is_lost_is_told_on(rig).await;
    super::repair_cases::drop_pg_schema(&schema).await;
}

/// A parked task whose lease lapsed, with the reaper given `leases`.
async fn parked(mut rig: Rig, leases: Arc<dyn LeaseStore>) -> Rig {
    leases.grant("", &rig.id, 1, 1).await.unwrap();
    while leases.lapsed("", &rig.id).await.unwrap() != Some(true) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    rig.reaper.leases = Some(leases);
    rig
}

/// Whether the task's lease row is still there (FUP-05: the reaper releases
/// a lease by key only after its terminal status is known to be stored).
async fn lease_kept(rig: &Rig) -> bool {
    let leases = rig.reaper.leases.as_ref().expect("a parked rig has leases");
    leases.deadline("", &rig.id).await.unwrap().is_some()
}

/// The parked pass: a canceled write that lands and cannot be read back
/// keeps the claim and the lease, and the next look completes the ending of
/// the now canceled task once.
async fn a_parked_task_whose_canceled_write_cannot_be_read_back_keeps_its_claim_on(rig: Rig) {
    *rig.store.fault.lock().unwrap() = Some(Fault::StatusWriteLostUnread);
    rig.reaper.look_parked().await.unwrap();
    assert_eq!(stored(&rig).await, TaskState::Canceled, "the write landed");
    assert!(
        lease_kept(&rig).await,
        "the lease is kept until the write is known"
    );
    owed_until_the_next_look(&rig, TaskState::Canceled).await;
}

/// The parked pass: a canceled write whose reply is lost is read back, its
/// ending told at once, the claim and the lease released. Until FUP-02 the
/// claim was released and the ending never told.
async fn a_parked_task_whose_canceled_write_reply_is_lost_is_told_on(rig: Rig) {
    *rig.store.fault.lock().unwrap() = Some(Fault::StatusWriteLost);
    rig.reaper.look_parked().await.unwrap();
    told_at_once(&rig, TaskState::Canceled).await;
    assert!(
        !lease_kept(&rig).await,
        "the lease is released with the ending"
    );
}

/// The parked pass: a canceled write that failed is not owed by the claim:
/// the task is still parked behind its expired lease, which the next parked
/// pass reads again, and ends it once.
async fn a_parked_task_whose_canceled_write_fails_is_ended_by_the_next_pass_on(rig: Rig) {
    *rig.store.fault.lock().unwrap() = Some(Fault::StatusWriteFails);
    rig.reaper.look_parked().await.unwrap();
    assert_eq!(stored(&rig).await, TaskState::InputRequired);
    assert!(
        rig.claim_free().await,
        "nothing is owed: the claim is released"
    );
    assert!(
        lease_kept(&rig).await,
        "a pass that ended nothing releases no lease"
    );
    rig.reaper.look_parked().await.unwrap();
    assert_eq!(stored(&rig).await, TaskState::Canceled);
    assert_eq!(rig.ending().await.len(), 1);
}

async fn sqlite_parked() -> Rig {
    let rig = rig_with(TaskState::InputRequired, false).await;
    let url = format!("sqlite:{}", rig.path.display());
    let leases = Arc::new(crate::store::SqliteLeaseStore::new(&url).await.unwrap());
    parked(rig, leases).await
}

#[tokio::test]
async fn a_parked_task_whose_canceled_write_cannot_be_read_back_keeps_its_claim() {
    let rig = sqlite_parked().await;
    let path = rig.path.clone();
    a_parked_task_whose_canceled_write_cannot_be_read_back_keeps_its_claim_on(rig).await;
    remove_sqlite(&path);
}

#[tokio::test]
async fn a_parked_task_whose_canceled_write_reply_is_lost_is_told() {
    let rig = sqlite_parked().await;
    let path = rig.path.clone();
    a_parked_task_whose_canceled_write_reply_is_lost_is_told_on(rig).await;
    remove_sqlite(&path);
}

#[tokio::test]
async fn a_parked_task_whose_canceled_write_fails_is_ended_by_the_next_pass() {
    let rig = sqlite_parked().await;
    let path = rig.path.clone();
    a_parked_task_whose_canceled_write_fails_is_ended_by_the_next_pass_on(rig).await;
    remove_sqlite(&path);
}

#[cfg(feature = "postgres")]
async fn postgres_parked() -> (Rig, String) {
    let (rig, schema) = super::repair_cases::pg_rig_with(TaskState::InputRequired, false).await;
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let sep = if url.contains('?') { '&' } else { '?' };
    let pool = sqlx::PgPool::connect(&format!("{url}{sep}options=-c%20search_path%3D{schema}"))
        .await
        .unwrap();
    let leases = Arc::new(
        crate::store::PostgresLeaseStore::from_pool(pool)
            .await
            .unwrap(),
    );
    (parked(rig, leases).await, schema)
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_parked_task_whose_canceled_write_cannot_be_read_back_keeps_its_claim() {
    let (rig, schema) = postgres_parked().await;
    a_parked_task_whose_canceled_write_cannot_be_read_back_keeps_its_claim_on(rig).await;
    super::repair_cases::drop_pg_schema(&schema).await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_parked_task_whose_canceled_write_fails_is_ended_by_the_next_pass() {
    let (rig, schema) = postgres_parked().await;
    a_parked_task_whose_canceled_write_fails_is_ended_by_the_next_pass_on(rig).await;
    super::repair_cases::drop_pg_schema(&schema).await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_parked_task_whose_canceled_write_reply_is_lost_is_told() {
    let (rig, schema) = postgres_parked().await;
    a_parked_task_whose_canceled_write_reply_is_lost_is_told_on(rig).await;
    super::repair_cases::drop_pg_schema(&schema).await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_task_left_running_whose_failed_write_cannot_be_read_back_keeps_its_claim() {
    let (rig, schema) = super::repair_cases::pg_rig_with(TaskState::Working, true).await;
    a_task_left_running_keeps_its_claim_through(rig, Fault::StatusWriteLostUnread).await;
    super::repair_cases::drop_pg_schema(&schema).await;
}

/// The rig's task, parked and covered by a halt of its job (`ctx`).
fn halted_rig(mut rig: Rig) -> Rig {
    let halts = Arc::new(std::sync::RwLock::new(
        crate::handler::halt::Halts::default(),
    ));
    halts.write().unwrap().set(
        &crate::handler::halt::HaltScope::root("", "ctx"),
        "on-call".to_owned(),
    );
    rig.reaper.halted = super::super::HaltedPass::new(halts);
    rig
}

/// The halted pass: a canceled write that lands and cannot be read back
/// keeps the claim, and the next look completes the ending of the now
/// canceled task once. The halted pass shares the parked pass's ending
/// (`Ending::keeps_claim`); without this test nothing showed that it keeps
/// the claim at all (a mutant releasing it on every ending survived).
async fn a_halted_task_whose_canceled_write_cannot_be_read_back_keeps_its_claim_on(rig: Rig) {
    let rig = halted_rig(rig);
    *rig.store.fault.lock().unwrap() = Some(Fault::StatusWriteLostUnread);
    rig.reaper.look_halted().await.unwrap();
    assert_eq!(stored(&rig).await, TaskState::Canceled, "the write landed");
    owed_until_the_next_look(&rig, TaskState::Canceled).await;
}

#[tokio::test]
async fn a_halted_task_whose_canceled_write_cannot_be_read_back_keeps_its_claim() {
    let rig = rig_with(TaskState::InputRequired, false).await;
    let path = rig.path.clone();
    a_halted_task_whose_canceled_write_cannot_be_read_back_keeps_its_claim_on(rig).await;
    remove_sqlite(&path);
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_halted_task_whose_canceled_write_cannot_be_read_back_keeps_its_claim() {
    let (rig, schema) = super::repair_cases::pg_rig_with(TaskState::InputRequired, false).await;
    a_halted_task_whose_canceled_write_cannot_be_read_back_keeps_its_claim_on(rig).await;
    super::repair_cases::drop_pg_schema(&schema).await;
}

/// A task that ended between the pass's selection of it and its read under
/// the claim, by a writer that stopped before logging or announcing the
/// ending: the pass completes that ending, once, and only then releases the
/// claim, which was the last record that it was owed. Until 2026-12-03 the
/// abandoned and halted passes released the claim because the task was no
/// longer running or parked, and no later look found the ending (FUP-02).
async fn an_ending_that_landed_before_the_read_is_completed_on(rig: &Rig) {
    told_at_once(rig, TaskState::Canceled).await;
    rig.reaper.look().await;
    assert_eq!(rig.ending().await.len(), 1, "once");
}

async fn a_task_left_running_that_ended_before_the_read_on(rig: Rig) {
    *rig.store.fault.lock().unwrap() = Some(Fault::EndedBeforeRead {
        reads: 0,
        then_append: false,
    });
    rig.reaper.look().await;
    an_ending_that_landed_before_the_read_is_completed_on(&rig).await;
}

#[tokio::test]
async fn a_task_left_running_that_ended_before_the_read_has_its_ending_completed() {
    let rig = rig_from(TaskState::Working).await;
    let path = rig.path.clone();
    a_task_left_running_that_ended_before_the_read_on(rig).await;
    remove_sqlite(&path);
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_task_left_running_that_ended_before_the_read_has_its_ending_completed() {
    let (rig, schema) = super::repair_cases::pg_rig_with(TaskState::Working, true).await;
    a_task_left_running_that_ended_before_the_read_on(rig).await;
    super::repair_cases::drop_pg_schema(&schema).await;
}

/// The halted pass reads the task before the claim (still parked) and again
/// under it, where it has ended.
async fn a_halted_task_that_ended_before_the_read_under_the_claim_on(rig: Rig) {
    let rig = halted_rig(rig);
    *rig.store.fault.lock().unwrap() = Some(Fault::EndedBeforeRead {
        reads: 1,
        then_append: false,
    });
    rig.reaper.look_halted().await.unwrap();
    an_ending_that_landed_before_the_read_is_completed_on(&rig).await;
}

#[tokio::test]
async fn a_halted_task_that_ended_before_the_read_under_the_claim_has_its_ending_completed() {
    let rig = rig_with(TaskState::InputRequired, false).await;
    let path = rig.path.clone();
    a_halted_task_that_ended_before_the_read_under_the_claim_on(rig).await;
    remove_sqlite(&path);
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_halted_task_that_ended_before_the_read_under_the_claim_has_its_ending_completed()
 {
    let (rig, schema) = super::repair_cases::pg_rig_with(TaskState::InputRequired, false).await;
    a_halted_task_that_ended_before_the_read_under_the_claim_on(rig).await;
    super::repair_cases::drop_pg_schema(&schema).await;
}

/// As above, and the ending's log append fails: the ending is still owed, so
/// the claim is kept, and the next look after it is stale completes it once.
/// A pass that released the claim once it had tried, whatever the try's
/// outcome, left the ending owed with no record of it.
async fn an_ending_completed_after_a_failed_append_on(rig: Rig, halted: bool) {
    let rig = if halted { halted_rig(rig) } else { rig };
    *rig.store.fault.lock().unwrap() = Some(Fault::EndedBeforeRead {
        reads: usize::from(halted),
        then_append: true,
    });
    if halted {
        rig.reaper.look_halted().await.unwrap();
    } else {
        rig.reaper.look().await;
    }
    owed_until_the_next_look(&rig, TaskState::Canceled).await;
}

#[tokio::test]
async fn a_task_left_running_that_ended_before_the_read_keeps_its_claim_while_its_ending_is_owed() {
    let rig = rig_from(TaskState::Working).await;
    let path = rig.path.clone();
    an_ending_completed_after_a_failed_append_on(rig, false).await;
    remove_sqlite(&path);
}

#[tokio::test]
async fn a_halted_task_that_ended_before_the_read_keeps_its_claim_while_its_ending_is_owed() {
    let rig = rig_with(TaskState::InputRequired, false).await;
    let path = rig.path.clone();
    an_ending_completed_after_a_failed_append_on(rig, true).await;
    remove_sqlite(&path);
}
