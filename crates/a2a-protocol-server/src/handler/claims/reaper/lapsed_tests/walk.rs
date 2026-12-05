// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Every lapsed lease is read in turn, and none is deleted before it is
//! read: more than a page of them, a parked task behind pages a look cannot
//! act on, a list that grows between looks, and a list or an ending that
//! fails.

use super::super::super::Held;
use super::super::BATCH;
use super::super::lapsed::past_the_margin as past;
use super::*;

/// Stores `count` finished tasks named `{prefix}-{i}`, leased until
/// `deadline - i`.
async fn finished(f: &Fixture, prefix: &str, count: usize, deadline: i64) {
    for i in 0..count {
        let id = format!("{prefix}-{i}");
        f.task(
            &id,
            TaskState::Completed,
            deadline - i64::try_from(i).unwrap(),
        )
        .await;
    }
}

/// After an outage longer than the margin, more parked tasks than one page
/// holds are all ended, by the first look. Before, a look read the newest
/// page and then swept every row past the margin, so the task the page left
/// out lost its lease unread and stayed parked for good.
#[tokio::test]
async fn more_than_a_page_of_parked_tasks_lapsed_past_the_margin_are_all_ended() {
    let f = fixture(Hook::Returns);
    let past = past_the_margin();
    let ids: Vec<String> = (0..=BATCH).map(|i| format!("parked-{i}")).collect();
    for (i, id) in ids.iter().enumerate() {
        f.task(
            id,
            TaskState::InputRequired,
            past - i64::try_from(i).unwrap(),
        )
        .await;
    }
    f.reaper.look_parked().await.unwrap();
    for id in &ids {
        assert_eq!(f.state(id).await, TaskState::Canceled, "{id}");
        assert_eq!(f.lease(id).await, None, "{id}");
    }
    assert_eq!(f.executor.cancels.load(Ordering::SeqCst), BATCH + 1);
}

/// A parked task whose lease lapsed before two pages of finished tasks'
/// leases (kept for the margin, so a look acts on none of them) is still
/// reached, by the second look. Before, every look read the same newest
/// page, and the parked task was never read.
#[tokio::test]
async fn a_parked_task_behind_pages_of_rows_a_look_cannot_act_on_is_reached() {
    let f = fixture(Hook::Returns);
    finished(&f, "done", 2 * BATCH, lapsed()).await;
    f.task("parked", TaskState::InputRequired, lapsed() - 600_000)
        .await;
    f.reaper.look_parked().await.unwrap();
    assert_eq!(f.state("parked").await, TaskState::InputRequired);
    f.reaper.look_parked().await.unwrap();
    assert_eq!(f.state("parked").await, TaskState::Canceled);
    for i in 0..2 * BATCH {
        assert!(f.lease(&format!("done-{i}")).await.is_some(), "done-{i}");
    }
}

/// A list that gains a page of newer rows before every look still reaches
/// the parked task at its end: the walk goes on from where the last look
/// stopped, whatever lapsed meanwhile.
#[tokio::test]
async fn a_list_that_grows_between_looks_still_reaches_its_oldest_row() {
    let f = fixture(Hook::Returns);
    finished(&f, "done", 2 * BATCH, lapsed() - 1_000).await;
    f.task("parked", TaskState::InputRequired, lapsed() - 600_000)
        .await;
    for look in 0..3 {
        // Newer than everything stored before: the head of the list.
        finished(&f, &format!("new{look}"), BATCH, now_unix_ms() - 1).await;
        f.reaper.look_parked().await.unwrap();
        if f.state("parked").await == TaskState::Canceled {
            return;
        }
    }
    panic!("the parked task was not reached in three looks");
}

/// A parked task the look cannot end now (claimed elsewhere) keeps its row
/// past the margin, and the look after the claim is freed ends it: the row
/// is the record that the task is owed an ending.
#[tokio::test]
async fn a_parked_task_not_ended_now_keeps_its_row_past_the_margin() {
    let f = fixture(Hook::Returns);
    f.task("parked", TaskState::InputRequired, past_the_margin())
        .await;
    assert!(
        f.claim_store
            .claim("", "parked", "replica-b", "token-b", TTL)
            .await
            .unwrap()
    );
    f.reaper.look_parked().await.unwrap();
    assert_eq!(f.state("parked").await, TaskState::InputRequired);
    assert!(f.lease("parked").await.is_some(), "kept, past the margin");
    f.claim_store.release("token-b").await.unwrap();
    f.reaper.look_parked().await.unwrap();
    assert_eq!(f.state("parked").await, TaskState::Canceled);
    assert_eq!(f.lease("parked").await, None);
}

/// A task a turn here runs is not claimed by the look, whatever its lease
/// says: its watcher stops it.
#[tokio::test]
async fn a_task_a_turn_here_runs_is_not_claimed() {
    let f = fixture(Hook::Returns);
    f.task("mine", TaskState::InputRequired, past_the_margin())
        .await;
    f.claims.held().insert(
        "mine-token".to_owned(),
        Held {
            task_id: TaskId::new("mine"),
            partition: String::new(),
            cancel: None,
            turn: None,
            fresh_at: tokio::time::Instant::now(),
            lapsed: false,
        },
    );
    f.reaper.look_parked().await.unwrap();
    assert_eq!(f.state("mine").await, TaskState::InputRequired);
    assert!(f.lease("mine").await.is_some());
    assert!(f.claim_is_free("mine").await, "the look took no claim");
}

/// A list that cannot be read deletes nothing and ends nothing; the next
/// look that can read it does both.
#[tokio::test]
async fn a_list_that_fails_deletes_nothing() {
    let f = fixture(Hook::Returns);
    f.task("done", TaskState::Completed, past_the_margin())
        .await;
    f.task("parked", TaskState::InputRequired, past_the_margin())
        .await;
    f.leases.list_fails.store(true, Ordering::SeqCst);
    f.reaper.look_parked().await.unwrap();
    assert!(f.lease("done").await.is_some());
    assert_eq!(f.state("parked").await, TaskState::InputRequired);
    f.leases.list_fails.store(false, Ordering::SeqCst);
    f.reaper.look_parked().await.unwrap();
    assert_eq!(f.lease("done").await, None);
    assert_eq!(f.state("parked").await, TaskState::Canceled);
}

/// The read under the claim decides, not the list: a lease renewed, or
/// released, after the list was read is not acted on, and neither is one
/// whose read fails. The row stays, and no hook runs.
#[tokio::test]
async fn a_list_out_of_date_by_the_read_under_the_claim_ends_nothing() {
    let f = fixture(Hook::Returns);
    f.task("renewed", TaskState::InputRequired, live()).await;
    f.tasks
        .save(&Task::new(
            TaskId::new("released"),
            ContextId::new("c"),
            TaskStatus::new(TaskState::InputRequired),
        ))
        .await
        .unwrap();
    let listed = |id: &str| LapsedLease {
        tenant: String::new(),
        task_id: id.to_owned(),
        deadline_ms: past_the_margin(),
    };
    *f.leases.stale.lock().unwrap() = Some(vec![listed("renewed"), listed("released")]);
    f.reaper.look_parked().await.unwrap();
    for id in ["renewed", "released"] {
        assert_eq!(f.state(id).await, TaskState::InputRequired, "{id}");
    }
    assert!(f.lease("renewed").await.is_some());
    assert_eq!(f.executor.cancels.load(Ordering::SeqCst), 0);
    // A lease that has lapsed, whose read under the claim fails.
    f.task("unread", TaskState::InputRequired, lapsed()).await;
    *f.leases.stale.lock().unwrap() = Some(vec![listed("unread")]);
    f.leases.reread_fails.store(true, Ordering::SeqCst);
    let before = f.executor.cancels.load(Ordering::SeqCst);
    f.reaper.look_parked().await.unwrap();
    assert_eq!(f.state("unread").await, TaskState::InputRequired);
    assert!(f.lease("unread").await.is_some());
    assert_eq!(f.executor.cancels.load(Ordering::SeqCst), before);
    assert!(f.claim_is_free("unread").await, "the claim is released");
}

/// A row is past the margin from the millisecond after it: one that lapsed
/// exactly the margin ago is kept, as the sweep kept it, and the margin is
/// counted from `now`, saturating rather than wrapping near `i64::MIN`.
#[test]
fn a_row_is_past_the_margin_from_the_millisecond_after_it() {
    let margin = i64::try_from(super::super::LEASE_SWEEP_MARGIN.as_millis()).unwrap();
    let now = 10 * margin;
    assert!(!past(now - margin, now), "exactly the margin ago: kept");
    assert!(past(now - margin - 1, now), "a millisecond more: past it");
    assert!(!past(now, now));
    assert!(!past(i64::MIN, i64::MIN), "saturates, never wraps");
}
