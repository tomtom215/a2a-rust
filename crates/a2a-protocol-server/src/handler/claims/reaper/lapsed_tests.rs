// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! One look of the reaper over a parked task whose lease lapsed (COR-08),
//! against in-memory stores: what it ends, what it leaves, what it releases,
//! and what an idle look costs the lease store.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use a2a_protocol_extensions::cancel_cause::{CancelCause, cause_of};
use a2a_protocol_types::error::{A2aError, A2aResult};
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};

use super::super::TurnClaims;
use super::Reaper;
use crate::executor::AgentExecutor;
use crate::request_context::RequestContext;
use crate::store::claim::{InMemoryTurnClaims, TurnClaimStore};
use crate::store::lease::{LapsedLease, LapsedLeases, now_unix_ms};
use crate::store::{
    EventLog, InMemoryLeaseStore, InMemoryTaskStore, LeaseStore, TaskRepository, TaskStore,
};
use crate::streaming::EventQueueWriter;

/// What the executor's `cancel` hook does.
#[derive(Clone, Copy)]
enum Hook {
    Returns,
    Fails,
    Hangs,
    /// Never returns the first time, returns after that.
    HangsOnce,
    /// Returns after this long.
    #[cfg_attr(
        not(any(feature = "sqlite", feature = "postgres")),
        allow(dead_code, reason = "used by the persistent-store tests")
    )]
    Sleeps(Duration),
}

/// Counts the `cancel` hooks it is asked to run.
struct Executor {
    hook: Hook,
    cancels: AtomicUsize,
    /// Notified as each hook begins: a barrier, not a sleep.
    started: tokio::sync::Notify,
}

impl Executor {
    fn new(hook: Hook) -> Self {
        Self {
            hook,
            cancels: AtomicUsize::new(0),
            started: tokio::sync::Notify::new(),
        }
    }
}

impl AgentExecutor for Executor {
    fn execute<'a>(
        &'a self,
        _ctx: &'a RequestContext,
        _queue: &'a dyn EventQueueWriter,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }

    fn cancel<'a>(
        &'a self,
        _ctx: &'a RequestContext,
        _queue: &'a dyn EventQueueWriter,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        let before = self.cancels.fetch_add(1, Ordering::SeqCst);
        self.started.notify_one();
        match (self.hook, before) {
            (Hook::Fails, _) => Box::pin(async { Err(A2aError::internal("will not")) }),
            (Hook::Hangs, _) | (Hook::HangsOnce, 0) => Box::pin(std::future::pending()),
            (Hook::Sleeps(d), _) => Box::pin(async move {
                tokio::time::sleep(d).await;
                Ok(())
            }),
            (Hook::Returns | Hook::HangsOnce, _) => Box::pin(async { Ok(()) }),
        }
    }
}

/// The in-memory lease store, counting the calls a look makes by method,
/// and failing, delaying or answering out of date where a test asks it to.
#[derive(Default)]
struct Counting {
    /// Shared, so two reapers can each count and fail over one store.
    inner: Arc<InMemoryLeaseStore>,
    lapsed_leases: AtomicUsize,
    sweeps: AtomicUsize,
    other: AtomicUsize,
    /// What `lapsed_leases` answers in place of the store's own list: a list
    /// read before a renewal or a release changed the store.
    stale: std::sync::Mutex<Option<Vec<LapsedLease>>>,
    /// `lapsed_leases` fails.
    list_fails: std::sync::atomic::AtomicBool,
    /// `expire` (the commit point, under the claim) fails.
    reread_fails: std::sync::atomic::AtomicBool,
    /// How long `expire` takes.
    reread_takes: std::sync::Mutex<Duration>,
    /// A renewal lands just before the commit point.
    renew_before_expire: std::sync::atomic::AtomicBool,
    /// A renewal lands just after it; whether that renewal was stored.
    renew_after_expire: std::sync::atomic::AtomicBool,
    renewed_after: std::sync::Mutex<Option<bool>>,
    /// Each listed key is granted again, at the deadline listed, as soon as
    /// the list is read: a grant the pass cannot tell from the lapsed one by
    /// its deadline (a clock that stepped back, R-032).
    regrant_after_list: std::sync::atomic::AtomicBool,
}

type Fut<'a, T> = Pin<Box<dyn Future<Output = A2aResult<T>> + Send + 'a>>;

impl LeaseStore for Counting {
    fn grant<'a>(&'a self, t: &'a str, k: &'a str, ttl: i64, d: i64) -> Fut<'a, ()> {
        self.other.fetch_add(1, Ordering::SeqCst);
        self.inner.grant(t, k, ttl, d)
    }
    fn renew<'a>(&'a self, t: &'a str, k: &'a str, now: i64) -> Fut<'a, bool> {
        self.other.fetch_add(1, Ordering::SeqCst);
        self.inner.renew(t, k, now)
    }
    fn deadline<'a>(&'a self, t: &'a str, k: &'a str) -> Fut<'a, Option<i64>> {
        self.other.fetch_add(1, Ordering::SeqCst);
        self.inner.deadline(t, k)
    }
    fn expire<'a>(&'a self, t: &'a str, k: &'a str, deadline: i64) -> Fut<'a, bool> {
        self.commit(t, k, deadline, None)
    }
    fn expire_grant<'a>(&'a self, t: &'a str, k: &'a str, d: i64, g: u64) -> Fut<'a, bool> {
        self.commit(t, k, d, Some(g))
    }
    fn release_lapsed<'a>(
        &'a self,
        t: &'a str,
        k: &'a str,
        d: i64,
        g: Option<u64>,
    ) -> Fut<'a, bool> {
        self.other.fetch_add(1, Ordering::SeqCst);
        self.inner.release_lapsed(t, k, d, g)
    }
    fn lapsed_many<'a>(&'a self, leases: &'a [(String, String)]) -> Fut<'a, LapsedLeases> {
        self.other.fetch_add(1, Ordering::SeqCst);
        self.inner.lapsed_many(leases)
    }
    fn release<'a>(&'a self, t: &'a str, k: &'a str) -> Fut<'a, ()> {
        self.other.fetch_add(1, Ordering::SeqCst);
        self.inner.release(t, k)
    }
    fn sweep(&self, now: i64, margin: i64) -> Fut<'_, u64> {
        self.sweeps.fetch_add(1, Ordering::SeqCst);
        self.inner.sweep(now, margin)
    }
    fn lapsed_leases<'a>(
        &'a self,
        now: i64,
        after: Option<&'a LapsedLease>,
        limit: usize,
    ) -> Fut<'a, Vec<LapsedLease>> {
        self.inner.lapsed_leases(now, after, limit)
    }
    fn lapsed_grants<'a>(
        &'a self,
        now: i64,
        after: Option<&'a LapsedLease>,
        limit: usize,
    ) -> Fut<'a, Vec<(LapsedLease, Option<u64>)>> {
        self.lapsed_leases.fetch_add(1, Ordering::SeqCst);
        if self.list_fails.load(Ordering::SeqCst) {
            return Box::pin(async { Err(A2aError::internal("store down")) });
        }
        let stale = self.stale.lock().unwrap().clone();
        if let Some(stale) = stale {
            return Box::pin(async move { Ok(stale.into_iter().map(|l| (l, None)).collect()) });
        }
        let listed = self.inner.lapsed_grants(now, after, limit);
        Box::pin(async move {
            let listed = listed.await?;
            if self.regrant_after_list.load(Ordering::SeqCst) {
                for (l, _) in &listed {
                    self.inner
                        .grant(&l.tenant, &l.task_id, 1_000, l.deadline_ms)
                        .await?;
                }
            }
            Ok(listed)
        })
    }
}

impl Counting {
    /// The commit point, by deadline or by grant, failing, delaying and
    /// racing a renewal where a test asks it to.
    fn commit<'a>(
        &'a self,
        t: &'a str,
        k: &'a str,
        deadline: i64,
        generation: Option<u64>,
    ) -> Fut<'a, bool> {
        self.other.fetch_add(1, Ordering::SeqCst);
        let takes = *self.reread_takes.lock().unwrap();
        let fails = self.reread_fails.load(Ordering::SeqCst);
        Box::pin(async move {
            tokio::time::sleep(takes).await;
            if fails {
                return Err(A2aError::internal("store down"));
            }
            if self.renew_before_expire.load(Ordering::SeqCst) {
                self.inner.renew(t, k, now_unix_ms()).await?;
            }
            let expired = match generation {
                Some(g) => self.inner.expire_grant(t, k, deadline, g).await?,
                None => self.inner.expire(t, k, deadline).await?,
            };
            if self.renew_after_expire.load(Ordering::SeqCst) {
                let renewed = self.inner.renew(t, k, now_unix_ms()).await?;
                *self.renewed_after.lock().unwrap() = Some(renewed);
            }
            Ok(expired)
        })
    }
}

const TTL: Duration = Duration::from_secs(60);

struct Fixture {
    reaper: Reaper,
    tasks: Arc<InMemoryTaskStore>,
    leases: Arc<Counting>,
    claim_store: Arc<InMemoryTurnClaims>,
    executor: Arc<Executor>,
    claims: Arc<TurnClaims>,
}

fn fixture(hook: Hook) -> Fixture {
    let tasks = Arc::new(InMemoryTaskStore::new());
    let leases = Arc::new(Counting::default());
    let claim_store = Arc::new(InMemoryTurnClaims::new());
    let executor = Arc::new(Executor::new(hook));
    let (reaper, claims) = reaper_over(
        &tasks,
        &leases,
        Arc::clone(&claim_store) as Arc<dyn TurnClaimStore>,
        &executor,
        TTL,
    );
    Fixture {
        reaper,
        tasks,
        leases,
        claim_store,
        executor,
        claims,
    }
}

/// A reaper over these stores, whose claims live `ttl`; keep the claims
/// alive for as long as the reaper looks.
fn reaper_over(
    tasks: &Arc<InMemoryTaskStore>,
    leases: &Arc<Counting>,
    claim_store: Arc<dyn TurnClaimStore>,
    executor: &Arc<Executor>,
    ttl: Duration,
) -> (Reaper, Arc<TurnClaims>) {
    // Renewed five times a time to live, as the handler's default renews a
    // 15 s claim every second or so.
    let claims = Arc::new(TurnClaims::new(
        claim_store,
        Some(uuid::Uuid::new_v4().to_string()),
        ttl,
        ttl / 5,
    ));
    let reaper = Reaper {
        claims: Arc::downgrade(&claims),
        task_store: Arc::clone(tasks) as Arc<dyn TaskStore>,
        push_config_store: Arc::new(crate::push::InMemoryPushConfigStore::new()),
        push_sender: None,
        push_lanes: crate::handler::PushLanes::default(),
        leases: Some(Arc::clone(leases) as Arc<dyn LeaseStore>),
        executor: Arc::clone(executor) as Arc<dyn AgentExecutor>,
        queues: crate::streaming::EventQueueManager::new(),
        lapsed_cursor: super::LapsedCursor::default(),
        halted: super::HaltedPass::default(),
        callers_isolated: false,
        limits: crate::limits::HandlerLimits::default(),
        metrics: Arc::new(crate::metrics::NoopMetrics),
    };
    (reaper, claims)
}

impl Fixture {
    /// Stores task `id` in `state`, leased until `deadline_ms`.
    async fn task(&self, id: &str, state: TaskState, deadline_ms: i64) {
        self.tasks
            .save(&Task::new(
                TaskId::new(id),
                ContextId::new("c"),
                TaskStatus::new(state),
            ))
            .await
            .unwrap();
        self.leases
            .inner
            .grant("", id, 1_000, deadline_ms)
            .await
            .unwrap();
    }

    async fn state(&self, id: &str) -> TaskState {
        self.tasks
            .get(&TaskId::new(id))
            .await
            .unwrap()
            .unwrap()
            .status
            .state
    }

    async fn lease(&self, id: &str) -> Option<i64> {
        self.leases.inner.deadline("", id).await.unwrap()
    }

    /// The states the task's log holds, in order.
    async fn logged(&self, id: &str) -> Vec<TaskState> {
        self.tasks
            .read_events(&TaskId::new(id), 0, 100)
            .await
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.event {
                StreamResponse::StatusUpdate(u) => Some(u.status.state),
                _ => None,
            })
            .collect()
    }

    /// Whether the task's claim is free: a fresh claim on it is granted.
    async fn claim_is_free(&self, id: &str) -> bool {
        self.claim_store
            .claim("", id, "probe", "probe-token", TTL)
            .await
            .unwrap()
    }
}

fn lapsed() -> i64 {
    now_unix_ms() - 1_000
}

/// A deadline lapsed longer ago than the margin a finished task's row is
/// kept for.
fn past_the_margin() -> i64 {
    let margin = i64::try_from(super::LEASE_SWEEP_MARGIN.as_millis()).unwrap();
    now_unix_ms() - margin - 60_000
}

fn live() -> i64 {
    now_unix_ms() + 3_600_000
}

/// E03 R8: a parked task whose lease lapsed is canceled with the cause
/// `lease-lapsed`, through the executor's hook, its ending logged, and its
/// lease and claim released. Before COR-08 nothing read its deadline: it
/// stayed `input-required`.
#[tokio::test]
async fn a_parked_task_whose_lease_lapsed_is_canceled() {
    let f = fixture(Hook::Returns);
    f.task("asks", TaskState::InputRequired, lapsed()).await;
    f.task("signs", TaskState::AuthRequired, lapsed()).await;
    f.reaper.look_parked().await.unwrap();
    for id in ["asks", "signs"] {
        let task = f.tasks.get(&TaskId::new(id)).await.unwrap().unwrap();
        assert_eq!(task.status.state, TaskState::Canceled, "{id}");
        assert_eq!(
            task.status.message.as_ref().and_then(cause_of),
            Some(CancelCause::LeaseLapsed),
            "{id}"
        );
        assert_eq!(f.logged(id).await, [TaskState::Canceled], "{id}");
        assert_eq!(f.lease(id).await, None, "{id}: the lease is released");
        assert!(f.claim_is_free(id).await, "{id}: the claim is released");
    }
    assert_eq!(f.executor.cancels.load(Ordering::SeqCst), 2);
}

/// A live lease, a claim another replica holds (a turn runs the task or a
/// send continues it), and a running task are each left as they are.
#[tokio::test]
async fn what_a_live_lease_a_held_claim_or_a_running_turn_protects_is_left() {
    let f = fixture(Hook::Returns);
    f.task("renewed", TaskState::InputRequired, live()).await;
    f.task("continued", TaskState::InputRequired, lapsed())
        .await;
    f.task("running", TaskState::Working, lapsed()).await;
    assert!(
        f.claim_store
            .claim("", "continued", "replica-b", "token-b", TTL)
            .await
            .unwrap()
    );
    f.reaper.look_parked().await.unwrap();
    assert_eq!(f.state("renewed").await, TaskState::InputRequired);
    assert_eq!(f.state("continued").await, TaskState::InputRequired);
    assert_eq!(f.state("running").await, TaskState::Working);
    for id in ["renewed", "continued", "running"] {
        assert!(f.lease(id).await.is_some(), "{id}: the lease is kept");
        assert!(f.logged(id).await.is_empty(), "{id}");
    }
    assert!(
        f.claim_is_free("running").await,
        "the reaper's claim is released"
    );
    assert_eq!(f.executor.cancels.load(Ordering::SeqCst), 0);
}

/// A lapsed lease of a finished task, or of one that no longer exists, is
/// kept for the margin, so an operator still finds it, and deleted by the
/// first look that reads it after that; the task is not written.
#[tokio::test]
async fn the_lapsed_lease_of_a_finished_or_missing_task_is_deleted_past_the_margin() {
    let f = fixture(Hook::Returns);
    let past = past_the_margin();
    f.task("done", TaskState::Completed, lapsed()).await;
    f.task("done-long-ago", TaskState::Completed, past).await;
    for (id, deadline) in [("gone", lapsed()), ("gone-long-ago", past)] {
        f.leases.inner.grant("", id, 1_000, deadline).await.unwrap();
    }
    f.reaper.look_parked().await.unwrap();
    assert_eq!(f.state("done").await, TaskState::Completed);
    assert_eq!(f.logged("done").await, []);
    assert!(f.lease("done").await.is_some(), "inside the margin: kept");
    assert!(f.lease("gone").await.is_some(), "inside the margin: kept");
    assert_eq!(f.lease("done-long-ago").await, None, "past it: deleted");
    assert_eq!(f.lease("gone-long-ago").await, None, "past it: deleted");
    assert_eq!(f.executor.cancels.load(Ordering::SeqCst), 0);
}

/// A hook that fails, or never returns, does not keep the task parked: the
/// lapse is not a request the executor may refuse, as for a running turn.
/// The hook that hangs is given up at its budget, `HOOK_BUDGET` claim
/// times to live; the claim is renewed meanwhile (`claim`).
#[tokio::test(start_paused = true)]
async fn a_hook_that_fails_or_hangs_still_ends_the_task() {
    for hook in [Hook::Fails, Hook::Hangs] {
        let f = fixture(hook);
        f.task("t", TaskState::InputRequired, lapsed()).await;
        let began = tokio::time::Instant::now();
        f.reaper.look_parked().await.unwrap();
        assert_eq!(f.state("t").await, TaskState::Canceled);
        assert_eq!(f.executor.cancels.load(Ordering::SeqCst), 1);
        let waited = began.elapsed();
        match hook {
            Hook::Hangs => assert_eq!(waited, TTL * super::HOOK_BUDGET),
            _ => assert_eq!(waited, Duration::ZERO),
        }
    }
}

/// What an idle look asks the lease store: one list of lapsed leases, one
/// statement on the SQL stores, as the sweep it replaces was. The sweep is
/// not asked: it deleted rows no look had read (`walk`).
#[tokio::test]
async fn an_idle_look_asks_the_lease_store_once() {
    let f = fixture(Hook::Returns);
    f.reaper.look_parked().await.unwrap();
    assert_eq!(f.leases.sweeps.load(Ordering::SeqCst), 0);
    assert_eq!(f.leases.lapsed_leases.load(Ordering::SeqCst), 1);
    assert_eq!(f.leases.other.load(Ordering::SeqCst), 0);
}

mod claim;
mod commit;
mod halted;
#[cfg(any(feature = "sqlite", feature = "postgres"))]
mod persistent;
mod stale;
mod walk;
