// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The parked pass holds the task's claim as a turn does: renewed while the
//! hook runs, however long it takes, and given up the moment the claim is
//! lost, writing nothing more. On the wall clock, because the claim stores'
//! times to live are.

use std::sync::atomic::AtomicBool;

use super::*;
use crate::store::HeldClaim;

/// The in-memory claim store, whose renewals answer "not held" once `lost`
/// is set: what a store says when another replica has taken the claim over.
#[derive(Default)]
struct Losing {
    inner: InMemoryTurnClaims,
    lost: AtomicBool,
}

impl TurnClaimStore for Losing {
    fn claim<'a>(
        &'a self,
        scope: &'a str,
        task_id: &'a str,
        owner: &'a str,
        token: &'a str,
        ttl: Duration,
    ) -> Fut<'a, bool> {
        self.inner.claim(scope, task_id, owner, token, ttl)
    }
    fn release<'a>(&'a self, token: &'a str) -> Fut<'a, ()> {
        self.inner.release(token)
    }
    fn renew<'a>(
        &'a self,
        owner: &'a str,
        tokens: &'a [String],
        ttl: Duration,
    ) -> Fut<'a, Vec<HeldClaim>> {
        if self.lost.load(Ordering::SeqCst) {
            return Box::pin(async { Ok(Vec::new()) });
        }
        self.inner.renew(owner, tokens, ttl)
    }
    fn request_cancel<'a>(&'a self, scope: &'a str, task_id: &'a str) -> Fut<'a, bool> {
        self.inner.request_cancel(scope, task_id)
    }
    fn sweep(&self, older_than: Duration) -> Fut<'_, u64> {
        self.inner.sweep(older_than)
    }
}

async fn parked(tasks: &InMemoryTaskStore) {
    tasks
        .save(&Task::new(
            TaskId::new("t"),
            ContextId::new("c"),
            TaskStatus::new(TaskState::InputRequired),
        ))
        .await
        .unwrap();
}

async fn state_of(tasks: &InMemoryTaskStore) -> TaskState {
    tasks
        .get(&TaskId::new("t"))
        .await
        .unwrap()
        .unwrap()
        .status
        .state
}

async fn endings(tasks: &InMemoryTaskStore) -> usize {
    tasks
        .read_events(&TaskId::new("t"), 0, 100)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| matches!(e.event, StreamResponse::StatusUpdate(_)))
        .count()
}

/// R3: two reapers over one set of stores. The first one's commit point is
/// slow and its hook never returns; the second looks after the first one's
/// claim would have expired had it not been renewed. One hook runs, the
/// task ends once, the second reaper runs no hook. Before, the claim was not
/// renewed: it expired while the hook ran, and the second reaper took it
/// over and ran the hook again.
#[tokio::test]
async fn a_second_reaper_does_not_run_the_hook_while_the_first_ones_runs() {
    const CLAIM: Duration = Duration::from_secs(2);
    let tasks = Arc::new(InMemoryTaskStore::new());
    let leases = Arc::new(Counting::default());
    let claim_store: Arc<dyn TurnClaimStore> = Arc::new(InMemoryTurnClaims::new());
    let hangs = Arc::new(Executor::new(Hook::Hangs));
    let returns = Arc::new(Executor::new(Hook::Returns));
    let (first, _first_claims) =
        reaper_over(&tasks, &leases, Arc::clone(&claim_store), &hangs, CLAIM);
    // The second reaper's reads are not slow: it reads, and would run its
    // hook, while the first one's hook still runs.
    let fast = Arc::new(Counting {
        inner: Arc::clone(&leases.inner),
        ..Counting::default()
    });
    let (second, _second_claims) =
        reaper_over(&tasks, &fast, Arc::clone(&claim_store), &returns, CLAIM);
    parked(&tasks).await;
    leases.inner.grant("", "t", 1_000, lapsed()).await.unwrap();
    *leases.reread_takes.lock().unwrap() = CLAIM * 3 / 10;

    let first = Arc::new(first);
    let looking = tokio::spawn({
        let first = Arc::clone(&first);
        async move { first.look_parked().await }
    });
    hangs.started.notified().await;
    // Past the claim's first time to live, measured from before it was taken.
    tokio::time::sleep(CLAIM).await;
    second.look_parked().await.unwrap();
    assert_eq!(
        returns.cancels.load(Ordering::SeqCst),
        0,
        "the second reaper ran no hook"
    );
    looking.await.unwrap().unwrap();

    assert_eq!(
        hangs.cancels.load(Ordering::SeqCst),
        1,
        "the first hook ran"
    );
    assert_eq!(state_of(&tasks).await, TaskState::Canceled);
    assert_eq!(endings(&tasks).await, 1, "one ending");
}

/// Runs a pass whose claim is lost once its hook has begun, and waits for it
/// to stop: bounded by the renewer's interval, not by the hook, which never
/// returns.
async fn lose_the_claim_mid_hook(
    reaper: &Arc<Reaper>,
    executor: &Executor,
    losing: &Losing,
    claim: Duration,
) {
    let looking = tokio::spawn({
        let reaper = Arc::clone(reaper);
        async move { reaper.look_parked().await }
    });
    executor.started.notified().await;
    losing.lost.store(true, Ordering::SeqCst);
    tokio::time::timeout(claim * 5, looking)
        .await
        .expect("the pass stops once the claim is lost")
        .unwrap()
        .unwrap();
}

/// R3: the claim is lost while the hook runs. The pass stops at once: the
/// hook's future is dropped, no status is stored, no ending written, and the
/// lease stays (expired, so no renewal revives it) for the next pass, which
/// ends the task, running the hook again: the SDK does not run a hook once,
/// and says so (the module documentation).
#[tokio::test]
async fn a_pass_that_loses_the_claim_stops_and_a_later_one_ends_the_task() {
    const CLAIM: Duration = Duration::from_secs(1);
    let tasks = Arc::new(InMemoryTaskStore::new());
    let leases = Arc::new(Counting::default());
    let losing = Arc::new(Losing::default());
    let executor = Arc::new(Executor::new(Hook::HangsOnce));
    let (reaper, _claims) = reaper_over(
        &tasks,
        &leases,
        Arc::clone(&losing) as Arc<dyn TurnClaimStore>,
        &executor,
        CLAIM,
    );
    parked(&tasks).await;
    leases.inner.grant("", "t", 1_000, lapsed()).await.unwrap();
    let deadline = leases.inner.deadline("", "t").await.unwrap().unwrap();

    let reaper = Arc::new(reaper);
    lose_the_claim_mid_hook(&reaper, &executor, &losing, CLAIM).await;
    let stored = state_of(&tasks).await;
    assert_eq!(
        stored,
        TaskState::InputRequired,
        "nothing stored after the loss"
    );
    assert_eq!(endings(&tasks).await, 0);
    assert_eq!(
        leases.inner.deadline("", "t").await.unwrap(),
        Some(deadline),
        "kept"
    );
    assert!(
        !leases.inner.renew("", "t", now_unix_ms()).await.unwrap(),
        "and expired"
    );

    losing.lost.store(false, Ordering::SeqCst);
    reaper.look_parked().await.unwrap();
    assert_eq!(state_of(&tasks).await, TaskState::Canceled);
    assert_eq!(
        executor.cancels.load(Ordering::SeqCst),
        2,
        "the hook ran again"
    );
    assert_eq!(endings(&tasks).await, 1);
    assert_eq!(leases.inner.deadline("", "t").await.unwrap(), None);
}
