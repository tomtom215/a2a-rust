// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A replica killed inside the parked pass's ending, after the commit point
//! (`expire`), over the real persistent stores: before the terminal status
//! is stored, after it is stored, and while the ending is appended to the
//! task's log. Killed means what a process that dies leaves: its claim is
//! neither renewed nor released (the claim store below stops answering for
//! it), and its pass's future is gone. Another replica then finishes what
//! was owed, once: the task ends `canceled` and its log ends with that
//! ending, exactly one ending in all. The hook may run twice: the SDK runs
//! a hook at least once, not exactly once (ADR 0020).

use std::sync::atomic::AtomicBool;

use a2a_protocol_types::message::{Message, MessageId};
use a2a_protocol_types::params::ListTasksParams;
use a2a_protocol_types::responses::TaskListResponse;
use tokio::sync::Notify;

use super::*;
use crate::store::{
    ArtifactDelta, EventHold, HeldClaim, HistoryLimit, IdempotencyClaim, IdempotencyHolder,
    RecordedEvent, StoreDatabase,
};

/// Where the killed replica stops.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Point {
    /// After the commit point and the hook, before the terminal status.
    BeforeTerminal,
    /// The terminal status is stored; nothing after it is done.
    AfterTerminal,
    /// The status is stored, the ending is being appended to the log.
    BeforeLogEnding,
    /// Nowhere: the replica is not killed.
    Never,
}

/// The killed replica's view of the task store: every method forwarded, and
/// at `at` it says so and never returns.
struct Dies {
    inner: Arc<dyn TaskStore>,
    at: Point,
    reached: Notify,
    /// What the first `get` answers instead of the store: a read taken
    /// before another replica's write landed.
    stale_first_read: std::sync::Mutex<Option<Task>>,
}

impl Dies {
    fn stop<'a, T: Send + 'a>(&'a self) -> Fut<'a, T> {
        Box::pin(async move {
            self.reached.notify_one();
            std::future::pending().await
        })
    }
}

impl TaskStore for Dies {
    fn durability(&self) -> crate::store::Durability {
        self.inner.durability()
    }
    fn save<'a>(&'a self, task: &'a Task) -> Fut<'a, ()> {
        self.inner.save(task)
    }
    fn get<'a>(&'a self, id: &'a TaskId) -> Fut<'a, Option<Task>> {
        let stale = self.stale_first_read.lock().unwrap().take();
        if let Some(stale) = stale {
            return Box::pin(async move { Ok(Some(stale)) });
        }
        self.inner.get(id)
    }
    fn get_with_position<'a>(&'a self, id: &'a TaskId) -> Fut<'a, Option<(Task, Option<u64>)>> {
        self.inner.get_with_position(id)
    }
    fn list<'a>(&'a self, params: &'a ListTasksParams) -> Fut<'a, TaskListResponse> {
        self.inner.list(params)
    }
    fn insert_if_absent<'a>(&'a self, task: &'a Task) -> Fut<'a, bool> {
        self.inner.insert_if_absent(task)
    }
    fn delete<'a>(&'a self, id: &'a TaskId) -> Fut<'a, ()> {
        self.inner.delete(id)
    }
    fn count(&self) -> Fut<'_, u64> {
        self.inner.count()
    }
    fn health(&self) -> Fut<'_, ()> {
        self.inner.health()
    }
    fn health_verified(&self) -> bool {
        self.inner.health_verified()
    }
    fn isolates_tenants(&self) -> bool {
        self.inner.isolates_tenants()
    }
    fn supports_idempotency(&self) -> bool {
        self.inner.supports_idempotency()
    }
    fn database(&self) -> Option<StoreDatabase> {
        self.inner.database()
    }
    fn turn_claims(&self) -> Option<Arc<dyn TurnClaimStore>> {
        self.inner.turn_claims()
    }
    fn is_process_local(&self) -> bool {
        self.inner.is_process_local()
    }
    fn seals_content(&self) -> bool {
        self.inner.seals_content()
    }
    fn claim_idempotency_key<'a>(
        &'a self,
        key: &'a str,
        message_id: &'a MessageId,
        task_id: &'a TaskId,
    ) -> Fut<'a, IdempotencyClaim> {
        self.inner.claim_idempotency_key(key, message_id, task_id)
    }
    fn release_idempotency_key<'a>(&'a self, key: &'a str) -> Fut<'a, ()> {
        self.inner.release_idempotency_key(key)
    }
    fn release_idempotency_key_for<'a>(&'a self, key: &'a str, task_id: &'a TaskId) -> Fut<'a, ()> {
        self.inner.release_idempotency_key_for(key, task_id)
    }
    fn commit_idempotency_key<'a>(&'a self, key: &'a str, task_id: &'a TaskId) -> Fut<'a, bool> {
        self.inner.commit_idempotency_key(key, task_id)
    }
    fn claim_idempotency_key_for<'a>(
        &'a self,
        key: &'a str,
        message_id: &'a MessageId,
        task_id: &'a TaskId,
        fingerprint: &'a crate::store::RequestFingerprint,
    ) -> Fut<'a, IdempotencyClaim> {
        self.inner
            .claim_idempotency_key_for(key, message_id, task_id, fingerprint)
    }
    fn binds_request_content(&self) -> bool {
        self.inner.binds_request_content()
    }
    fn idempotency_holder<'a>(&'a self, key: &'a str) -> Fut<'a, Option<IdempotencyHolder>> {
        self.inner.idempotency_holder(key)
    }
    fn save_artifact_delta<'a>(&'a self, task: &'a Task, delta: ArtifactDelta) -> Fut<'a, ()> {
        self.inner.save_artifact_delta(task, delta)
    }
    fn save_status_delta<'a>(&'a self, task: &'a Task) -> Fut<'a, ()> {
        match self.at {
            Point::BeforeTerminal => self.stop(),
            Point::AfterTerminal => Box::pin(async move {
                self.inner.save_status_delta(task).await?;
                self.stop().await
            }),
            Point::BeforeLogEnding | Point::Never => self.inner.save_status_delta(task),
        }
    }
    fn try_save_artifact_delta<'a>(
        &'a self,
        task: &'a Task,
        delta: ArtifactDelta,
    ) -> Fut<'a, bool> {
        self.inner.try_save_artifact_delta(task, delta)
    }
    fn try_save_status_delta<'a>(&'a self, task: &'a Task) -> Fut<'a, bool> {
        self.inner.try_save_status_delta(task)
    }
    fn save_appending_history<'a>(
        &'a self,
        task: &'a Task,
        messages: &'a [Message],
        limit: HistoryLimit,
    ) -> Fut<'a, ()> {
        self.inner.save_appending_history(task, messages, limit)
    }
    fn supports_event_log(&self) -> bool {
        self.inner.supports_event_log()
    }
    fn append_event<'a>(
        &'a self,
        task_id: &'a TaskId,
        seq: u64,
        event: &'a StreamResponse,
    ) -> Fut<'a, ()> {
        if self.at == Point::BeforeLogEnding {
            return self.stop();
        }
        self.inner.append_event(task_id, seq, event)
    }
    fn last_event_seq<'a>(&'a self, task_id: &'a TaskId) -> Fut<'a, u64> {
        self.inner.last_event_seq(task_id)
    }
    fn read_events<'a>(
        &'a self,
        task_id: &'a TaskId,
        after_seq: u64,
        limit: usize,
    ) -> Fut<'a, Vec<RecordedEvent>> {
        self.inner.read_events(task_id, after_seq, limit)
    }
    fn hold_events(&self, task_id: &TaskId, after: u64) -> Option<EventHold> {
        self.inner.hold_events(task_id, after)
    }
    fn watch_event_log(&self, task_id: &TaskId) -> Option<crate::store::LogWatch> {
        self.inner.watch_event_log(task_id)
    }
    fn earliest_event_seq<'a>(&'a self, task_id: &'a TaskId) -> Fut<'a, Option<u64>> {
        self.inner.earliest_event_seq(task_id)
    }
    fn event_log_covers<'a>(&'a self, task_id: &'a TaskId, after_seq: u64) -> Fut<'a, bool> {
        self.inner.event_log_covers(task_id, after_seq)
    }
    fn trim_event_log<'a>(&'a self, task_id: &'a TaskId, below: u64) -> Fut<'a, u64> {
        self.inner.trim_event_log(task_id, below)
    }
}

/// The killed replica's claim store: the real one until `dead`, then its
/// claims are neither renewed nor released, as a process that died leaves
/// them, to expire on the store's clock.
struct Dying {
    inner: Arc<dyn TurnClaimStore>,
    dead: AtomicBool,
}

impl TurnClaimStore for Dying {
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
        if self.dead.load(Ordering::SeqCst) {
            return Box::pin(async { Ok(()) });
        }
        self.inner.release(token)
    }
    fn renew<'a>(
        &'a self,
        owner: &'a str,
        tokens: &'a [String],
        ttl: Duration,
    ) -> Fut<'a, Vec<HeldClaim>> {
        if self.dead.load(Ordering::SeqCst) {
            return Box::pin(std::future::pending());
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

/// Has `survivor` look until the task has ended with one ending, then once
/// more, which adds nothing.
async fn finished_by(survivor: &Reaper, tasks: &Arc<dyn TaskStore>, id: &str, at: Point) {
    let until = tokio::time::Instant::now() + CLAIM * 10;
    loop {
        let _ = survivor.look().await;
        survivor.look_parked().await.unwrap();
        let (state, endings) = state_and_endings(tasks, id).await;
        if state == TaskState::Canceled && endings == 1 {
            break;
        }
        assert!(endings <= 1, "{at:?}: {endings} endings");
        assert!(
            tokio::time::Instant::now() < until,
            "{at:?}: never finished: {state:?}, {endings} endings"
        );
        tokio::time::sleep(CLAIM / 4).await;
    }
    // Looks after the ending add nothing.
    let _ = survivor.look().await;
    survivor.look_parked().await.unwrap();
    assert_eq!(
        state_and_endings(tasks, id).await,
        (TaskState::Canceled, 1),
        "{at:?}"
    );
}

/// Kills a replica at `at` inside the ending of a parked task whose lease
/// lapsed, and has a second replica finish it.
async fn killed_at(at: Point, tasks: Arc<dyn TaskStore>, leases: Arc<dyn LeaseStore>) {
    let id = format!("parked-{}", uuid::Uuid::new_v4());
    let _ = killed_at_wired(at, tasks, leases, &id, &|_, _| {}).await;
}

/// Which of the two replicas `wire` is given.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Role {
    Doomed,
    Survivor,
}

/// [`killed_at`] for task `id`, each replica passed to `wire` once it is
/// built and before the task is parked; whether the doomed replica's pass
/// reached `at` (killed where it stopped otherwise, and recovered all the
/// same).
async fn killed_at_wired(
    at: Point,
    tasks: Arc<dyn TaskStore>,
    leases: Arc<dyn LeaseStore>,
    id: &str,
    wire: &(dyn Fn(&mut Reaper, Role) + Sync),
) -> bool {
    let doomed_hook = Arc::new(Executor::new(Hook::Returns));
    let returns = Arc::new(Executor::new(Hook::Returns));
    let dies = Arc::new(Dies {
        inner: Arc::clone(&tasks),
        at,
        reached: Notify::new(),
        stale_first_read: std::sync::Mutex::new(None),
    });
    let dying = Arc::new(Dying {
        inner: tasks.turn_claims().expect("a SQL task store claims turns"),
        dead: AtomicBool::new(false),
    });
    let doomed_claims = Arc::new(TurnClaims::new(
        Arc::clone(&dying) as Arc<dyn TurnClaimStore>,
        Some(uuid::Uuid::new_v4().to_string()),
        CLAIM,
        CLAIM / 5,
    ));
    let (mut doomed, _unused) = replica(&tasks, Arc::clone(&leases), &doomed_hook);
    doomed.claims = Arc::downgrade(&doomed_claims);
    doomed.task_store = Arc::clone(&dies) as Arc<dyn TaskStore>;
    wire(&mut doomed, Role::Doomed);
    let (mut survivor, _b) = replica(&tasks, Arc::clone(&leases), &returns);
    wire(&mut survivor, Role::Survivor);
    parked_and_lapsed(&tasks, &leases, id).await;

    let doomed = Arc::new(doomed);
    let mut looking = tokio::spawn({
        let doomed = Arc::clone(&doomed);
        async move { doomed.look_parked().await }
    });
    // A pass can end without reaching the point: a store call in it fails,
    // the ending is left owed and not appended, and the claim is kept. That
    // is a state production can be left in, so it is not set up again: the
    // replica dies there instead, and the survivor must recover it as from
    // any other. Until 2026-11-29 the test waited on the point alone, and
    // nextest killed it at 60 seconds (1 of 64 runs under 16 parallel jobs);
    // the cause, reproduced, was the SQLite outbox refusing rows with
    // `SQLITE_BUSY` / `SQLITE_BUSY_SNAPSHOT`, fixed in the outbox, not here.
    let reached = tokio::select! {
        () = dies.reached.notified() => true,
        _ended = &mut looking => false,
    };
    // The process dies: its claim stays as it is, and its pass stops.
    dying.dead.store(true, Ordering::SeqCst);
    // A pass that ended has been awaited by the select above.
    if reached {
        looking.abort();
        let _ = looking.await;
    }
    drop(doomed_claims);
    assert_eq!(doomed_hook.cancels.load(Ordering::SeqCst), 1, "{at:?}");
    assert!(
        !leases.renew("", id, now_unix_ms()).await.unwrap(),
        "{at:?}: expired at the commit point, no renewal revives it"
    );

    finished_by(&survivor, &tasks, id, at).await;
    let rerun = returns.cancels.load(Ordering::SeqCst);
    let expected = usize::from(at == Point::BeforeTerminal);
    assert_eq!(rerun, expected, "{at:?}: the survivor's hooks");
    reached
}

const POINTS: [Point; 3] = [
    Point::BeforeTerminal,
    Point::AfterTerminal,
    Point::BeforeLogEnding,
];

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_a_replica_killed_after_the_commit_point_is_finished_by_another() {
    for at in POINTS {
        let (tasks, leases, path) = super::sqlite::stores().await;
        killed_at(at, tasks, leases).await;
        super::sqlite::remove(&path);
    }
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_replica_killed_after_the_commit_point_is_finished_by_another() {
    for at in POINTS {
        let (tasks, leases, schema) = super::postgres::stores().await;
        killed_at(at, tasks, leases).await;
        super::postgres::drop_schema(&schema).await;
    }
}

/// The task finished between the pass's read before the claim and its read
/// under it: another replica stored `canceled` and stopped before logging
/// it, and its claim was taken over. The pass completes the ending under
/// the claim, once. Without that the claim was released with the ending
/// owed (X2-20).
async fn finished_between_the_reads(tasks: Arc<dyn TaskStore>, leases: Arc<dyn LeaseStore>) {
    let id = format!("parked-{}", uuid::Uuid::new_v4());
    parked_and_lapsed(&tasks, &leases, &id).await;
    let parked = tasks.get(&TaskId::new(&id)).await.unwrap().unwrap();
    let mut canceled = parked.clone();
    canceled.status = TaskStatus::with_timestamp(TaskState::Canceled);
    tasks.save_status_delta(&canceled).await.unwrap();
    let stale = Arc::new(Dies {
        inner: Arc::clone(&tasks),
        at: Point::Never,
        reached: Notify::new(),
        stale_first_read: std::sync::Mutex::new(Some(parked)),
    });
    let returns = Arc::new(Executor::new(Hook::Returns));
    let (mut reaper, _claims) = replica(&tasks, Arc::clone(&leases), &returns);
    reaper.task_store = stale;
    reaper.look_parked().await.unwrap();
    assert_eq!(
        state_and_endings(&tasks, &id).await,
        (TaskState::Canceled, 1)
    );
    assert_eq!(
        returns.cancels.load(Ordering::SeqCst),
        0,
        "no hook: it had ended"
    );
    reaper.look_parked().await.unwrap();
    assert_eq!(state_and_endings(&tasks, &id).await.1, 1, "once");
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_a_task_that_finished_between_the_reads_has_its_ending_completed() {
    let (tasks, leases, path) = super::sqlite::stores().await;
    finished_between_the_reads(tasks, leases).await;
    super::sqlite::remove(&path);
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_task_that_finished_between_the_reads_has_its_ending_completed() {
    let (tasks, leases, schema) = super::postgres::stores().await;
    finished_between_the_reads(tasks, leases).await;
    super::postgres::drop_schema(&schema).await;
}

#[cfg(unix)]
#[cfg(test)]
mod cancel;
#[cfg(test)]
mod outbox;
#[cfg(unix)]
#[cfg(test)]
mod process;
