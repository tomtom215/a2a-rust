// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The halted pass (X2-7): a halt ends the parked tasks it covers, and only
//! those, once each, through the `cancel` hook, with the cause `halted`.

use std::sync::RwLock;

use a2a_protocol_extensions::lineage::Lineage;

use super::super::{BATCH, HaltedPass};
use super::*;
use crate::handler::halt::{HaltScope, Halts};

/// Puts `scope` under a halt the fixture's reaper reads.
fn halting(f: &mut Fixture, scope: &HaltScope) -> Arc<RwLock<Halts>> {
    let halts = Arc::new(RwLock::new(Halts::default()));
    halts
        .write()
        .unwrap()
        .set(scope, "on-call: stop".to_owned());
    f.reaper.halted = HaltedPass::new(Arc::clone(&halts));
    halts
}

/// Stores task `id` of the job named by `context` (a task with no lineage
/// is the root of its own job), in `state`, with no lease.
async fn job_task(f: &Fixture, id: &str, context: &str, state: TaskState) {
    f.tasks
        .save(&Task::new(
            TaskId::new(id),
            ContextId::new(context),
            TaskStatus::new(state),
        ))
        .await
        .unwrap();
}

async fn cause(f: &Fixture, id: &str) -> Option<CancelCause> {
    let task = f.tasks.get(&TaskId::new(id)).await.unwrap().unwrap();
    task.status.message.as_ref().and_then(cause_of)
}

/// Before X2-7 a parked task of a halted job stayed parked: nothing reached
/// it. A root halt ends the job's parked tasks, at `input-required` and at
/// `auth-required`, and not another job's, nor one of its own that runs.
#[tokio::test]
async fn a_root_halt_ends_the_parked_tasks_of_its_job_and_no_other() {
    let mut f = fixture(Hook::Returns);
    job_task(&f, "a-asks", "job-a", TaskState::InputRequired).await;
    job_task(&f, "a-auth", "job-a", TaskState::AuthRequired).await;
    job_task(&f, "a-runs", "job-a", TaskState::Working).await;
    job_task(&f, "b-asks", "job-b", TaskState::InputRequired).await;
    // A child of job-a: its lineage names the root, whatever its context.
    let mut child = Task::new(
        TaskId::new("a-child"),
        ContextId::new("elsewhere"),
        TaskStatus::new(TaskState::InputRequired),
    );
    Lineage::origin("job-a").record_on(&mut child);
    f.tasks.save(&child).await.unwrap();
    halting(&mut f, &HaltScope::root("", "job-a"));

    f.reaper.look_halted().await.unwrap();
    for id in ["a-asks", "a-auth", "a-child"] {
        assert_eq!(f.state(id).await, TaskState::Canceled, "{id}");
        assert_eq!(cause(&f, id).await, Some(CancelCause::Halted), "{id}");
        assert_eq!(f.logged(id).await, [TaskState::Canceled], "{id}");
        assert!(f.claim_is_free(id).await, "{id}: the claim is released");
    }
    assert_eq!(f.state("a-runs").await, TaskState::Working);
    assert_eq!(f.state("b-asks").await, TaskState::InputRequired);
    assert_eq!(f.executor.cancels.load(Ordering::SeqCst), 3);
    // A second look adds nothing.
    f.reaper.look_halted().await.unwrap();
    assert_eq!(f.executor.cancels.load(Ordering::SeqCst), 3);
    assert_eq!(f.logged("a-asks").await, [TaskState::Canceled]);
}

/// A halt of the tenant, and of everything, covers every job of it; one of
/// another tenant covers nothing here.
#[tokio::test]
async fn tenant_and_server_halts_cover_every_job() {
    for (scope, ends) in [
        (HaltScope::Tenant("other".to_owned()), false),
        (HaltScope::Tenant(String::new()), true),
        (HaltScope::All, true),
    ] {
        let mut f = fixture(Hook::Returns);
        job_task(&f, "t", "job-x", TaskState::InputRequired).await;
        halting(&mut f, &scope);
        f.reaper.look_halted().await.unwrap();
        let expected = if ends {
            TaskState::Canceled
        } else {
            TaskState::InputRequired
        };
        assert_eq!(f.state("t").await, expected, "{scope:?}");
    }
}

/// A resumed halt ends nothing, and a task another replica holds the claim
/// of is left for a later look, which ends it once the claim is free.
#[tokio::test]
async fn a_resumed_halt_ends_nothing_and_a_claimed_task_waits() {
    let mut f = fixture(Hook::Returns);
    job_task(&f, "t", "job-a", TaskState::InputRequired).await;
    let scope = HaltScope::root("", "job-a");
    let halts = halting(&mut f, &scope);
    assert!(
        f.claim_store
            .claim("", "t", "replica-b", "token-b", TTL)
            .await
            .unwrap()
    );
    f.reaper.look_halted().await.unwrap();
    assert_eq!(
        f.state("t").await,
        TaskState::InputRequired,
        "claimed elsewhere"
    );
    f.claim_store.release("token-b").await.unwrap();
    halts.write().unwrap().clear(&scope);
    f.reaper.look_halted().await.unwrap();
    assert_eq!(f.state("t").await, TaskState::InputRequired, "resumed");
    halts.write().unwrap().set(&scope, "again".to_owned());
    f.reaper.look_halted().await.unwrap();
    assert_eq!(f.state("t").await, TaskState::Canceled);
    assert_eq!(f.executor.cancels.load(Ordering::SeqCst), 1);
}

/// More parked tasks than a page: each look reads the next page, and the
/// last task is reached.
#[tokio::test]
async fn more_than_a_page_of_halted_parked_tasks_are_all_ended() {
    let mut f = fixture(Hook::Returns);
    let ids: Vec<String> = (0..=BATCH).map(|i| format!("p-{i:03}")).collect();
    for id in &ids {
        job_task(&f, id, "job-a", TaskState::InputRequired).await;
    }
    halting(&mut f, &HaltScope::root("", "job-a"));
    f.reaper.look_halted().await.unwrap();
    f.reaper.look_halted().await.unwrap();
    for id in &ids {
        assert_eq!(f.state(id).await, TaskState::Canceled, "{id}");
    }
    assert_eq!(f.executor.cancels.load(Ordering::SeqCst), BATCH + 1);
}

/// A hook that hangs is given up at its budget and the task is canceled
/// all the same, as for a lapsed lease.
#[tokio::test(start_paused = true)]
async fn a_hook_that_hangs_still_ends_the_halted_task() {
    let mut f = fixture(Hook::Hangs);
    job_task(&f, "t", "job-a", TaskState::InputRequired).await;
    halting(&mut f, &HaltScope::root("", "job-a"));
    f.reaper.look_halted().await.unwrap();
    assert_eq!(f.state("t").await, TaskState::Canceled);
    assert_eq!(cause(&f, "t").await, Some(CancelCause::Halted));
}

/// The in-memory claim store, resuming `scope`'s halt as a claim is taken:
/// the halt lifted between the pass's read and its read under the claim.
struct ResumesOnClaim {
    inner: InMemoryTurnClaims,
    halts: Arc<RwLock<Halts>>,
    scope: HaltScope,
}

impl TurnClaimStore for ResumesOnClaim {
    fn claim<'a>(
        &'a self,
        scope: &'a str,
        task_id: &'a str,
        owner: &'a str,
        token: &'a str,
        ttl: Duration,
    ) -> Fut<'a, bool> {
        self.halts.write().unwrap().clear(&self.scope);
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
    ) -> Fut<'a, Vec<crate::store::HeldClaim>> {
        self.inner.renew(owner, tokens, ttl)
    }
    fn request_cancel<'a>(&'a self, scope: &'a str, task_id: &'a str) -> Fut<'a, bool> {
        self.inner.request_cancel(scope, task_id)
    }
    fn sweep(&self, older_than: Duration) -> Fut<'_, u64> {
        self.inner.sweep(older_than)
    }
}

/// The read under the claim decides: a halt resumed after the pass's first
/// read and before its claim ends nothing, and runs no hook.
#[tokio::test]
async fn a_halt_resumed_before_the_claim_ends_nothing() {
    let tasks = Arc::new(InMemoryTaskStore::new());
    let leases = Arc::new(Counting::default());
    let executor = Arc::new(Executor::new(Hook::Returns));
    let scope = HaltScope::root("", "job-a");
    let halts = Arc::new(RwLock::new(Halts::default()));
    halts.write().unwrap().set(&scope, "on-call".to_owned());
    let claim_store = Arc::new(ResumesOnClaim {
        inner: InMemoryTurnClaims::new(),
        halts: Arc::clone(&halts),
        scope,
    });
    let (mut reaper, _claims) = reaper_over(&tasks, &leases, claim_store, &executor, TTL);
    reaper.halted = HaltedPass::new(halts);
    tasks
        .save(&Task::new(
            TaskId::new("t"),
            ContextId::new("job-a"),
            TaskStatus::new(TaskState::InputRequired),
        ))
        .await
        .unwrap();
    reaper.look_halted().await.unwrap();
    let state = tasks
        .get(&TaskId::new("t"))
        .await
        .unwrap()
        .unwrap()
        .status
        .state;
    assert_eq!(state, TaskState::InputRequired);
    assert_eq!(executor.cancels.load(Ordering::SeqCst), 0);
}
