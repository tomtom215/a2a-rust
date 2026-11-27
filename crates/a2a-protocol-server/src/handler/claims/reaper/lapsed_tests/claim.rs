// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The ending of a parked task stays inside the reaper's claim: the hook is
//! given what is left of half the claim's time to live, so a second replica
//! cannot take the claim over while the first one's hook still runs.

use super::*;

/// Reads under the claim that take half its time to live leave the task for
/// a later look: no hook is run, the task stays parked, and its lease and
/// the claim are kept and released as for any task left for later.
#[tokio::test(start_paused = true)]
async fn reads_that_take_half_the_claim_leave_the_task_for_a_later_look() {
    let f = fixture(Hook::Returns);
    f.task("slow", TaskState::InputRequired, lapsed()).await;
    *f.leases.reread_takes.lock().unwrap() = TTL / 2;
    f.reaper.look().await.unwrap();
    assert_eq!(f.state("slow").await, TaskState::InputRequired);
    assert_eq!(f.executor.cancels.load(Ordering::SeqCst), 0);
    assert!(f.lease("slow").await.is_some());
    assert!(f.claim_is_free("slow").await, "the claim is released");
    f.claim_store.release("probe-token").await.unwrap();
    *f.leases.reread_takes.lock().unwrap() = Duration::ZERO;
    f.reaper.look().await.unwrap();
    assert_eq!(f.state("slow").await, TaskState::Canceled);
    assert_eq!(f.executor.cancels.load(Ordering::SeqCst), 1);
}

/// Two reapers over one set of stores. The first one's read under the claim
/// is slow and its hook never returns; the second looks just after the
/// first one's claim would have expired. One hook runs, the task ends once,
/// and the second reaper finds nothing to do. Before, the hook was given
/// the whole time to live from after the reads, so it still ran when the
/// claim expired: the second reaper took the claim over and ran the hook
/// again.
///
/// On the wall clock, because the in-memory claim store's time to live is.
#[tokio::test]
async fn a_second_reaper_does_not_run_the_hook_while_the_first_ones_runs() {
    const CLAIM: Duration = Duration::from_secs(2);
    let tasks = Arc::new(InMemoryTaskStore::new());
    let leases = Arc::new(Counting::default());
    let claim_store = Arc::new(InMemoryTurnClaims::new());
    let hangs = Arc::new(Executor {
        hook: Hook::Hangs,
        cancels: AtomicUsize::new(0),
    });
    let returns = Arc::new(Executor {
        hook: Hook::Returns,
        cancels: AtomicUsize::new(0),
    });
    let (first, _first_claims) = reaper_over(&tasks, &leases, &claim_store, &hangs, CLAIM);
    // The second reaper's reads are not slow: it reads, and would run its
    // hook, while the first one's hook still runs.
    let fast = Arc::new(Counting {
        inner: Arc::clone(&leases.inner),
        ..Counting::default()
    });
    let (second, _second_claims) = reaper_over(&tasks, &fast, &claim_store, &returns, CLAIM);
    tasks
        .save(&Task::new(
            TaskId::new("t"),
            ContextId::new("c"),
            TaskStatus::new(TaskState::InputRequired),
        ))
        .await
        .unwrap();
    leases.inner.grant("", "t", 1_000, lapsed()).await.unwrap();
    *leases.reread_takes.lock().unwrap() = CLAIM * 3 / 10;

    let first = Arc::new(first);
    let looking = tokio::spawn({
        let first = Arc::clone(&first);
        async move { first.look().await }
    });
    // Past the first claim's expiry, measured from before it was taken.
    tokio::time::sleep(CLAIM + CLAIM / 5).await;
    second.look().await.unwrap();
    looking.await.unwrap().unwrap();

    assert_eq!(
        hangs.cancels.load(Ordering::SeqCst),
        1,
        "the first hook ran"
    );
    assert_eq!(
        returns.cancels.load(Ordering::SeqCst),
        0,
        "the second reaper ran no hook"
    );
    let task = tasks.get(&TaskId::new("t")).await.unwrap().unwrap();
    assert_eq!(task.status.state, TaskState::Canceled);
    let endings = tasks
        .read_events(&TaskId::new("t"), 0, 100)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| matches!(e.event, StreamResponse::StatusUpdate(_)))
        .count();
    assert_eq!(endings, 1, "one ending");
}
