// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The parked pass over real persistent stores, together: the SQLite task
//! store's (or PostgreSQL's) own turn-claim store, and the lease store of the
//! same database. Two replicas, a slow commit point, a hook longer than the
//! claim's first time to live, and a pass interrupted mid-hook.

#![cfg(any(feature = "sqlite", feature = "postgres"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    dead_code
)]

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use a2a_protocol_server::_internal::reaper_driver::{ClaimsGuard, ReaperDriver};
use a2a_protocol_server::executor::AgentExecutor;
use a2a_protocol_server::request_context::RequestContext;
use a2a_protocol_server::store::claim::TurnClaimStore;
use a2a_protocol_server::store::lease::{LapsedGrants, LapsedLease, LapsedLeases, now_unix_ms};
use a2a_protocol_server::store::{LeaseStore, TaskStore};
use a2a_protocol_server::streaming::EventQueueWriter;
use a2a_protocol_types::error::{A2aError, A2aResult};
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};

pub(crate) type Fut<'a, T> = Pin<Box<dyn Future<Output = A2aResult<T>> + Send + 'a>>;

#[derive(Clone, Copy)]
pub(crate) enum Hook {
    Returns,
    Fails,
    Hangs,
    Sleeps(Duration),
}

pub(crate) struct Executor {
    pub(crate) hook: Hook,
    pub(crate) cancels: AtomicUsize,
    pub(crate) started: tokio::sync::Notify,
}

impl Executor {
    pub(crate) fn new(hook: Hook) -> Self {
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
        self.cancels.fetch_add(1, Ordering::SeqCst);
        self.started.notify_one();
        match self.hook {
            Hook::Fails => Box::pin(async { Err(A2aError::internal("will not")) }),
            Hook::Hangs => Box::pin(std::future::pending()),
            Hook::Returns => Box::pin(async { Ok(()) }),
            Hook::Sleeps(d) => Box::pin(async move {
                tokio::time::sleep(d).await;
                Ok(())
            }),
        }
    }
}

/// `inner`, with the commit point (`expire`, `expire_grant`) taking `takes`: every method forwarded, so no
/// default of the trait stands in for the store's own.
struct Slow {
    inner: Arc<dyn LeaseStore>,
    takes: Duration,
}

impl LeaseStore for Slow {
    fn is_process_local(&self) -> bool {
        self.inner.is_process_local()
    }
    fn grant<'a>(&'a self, t: &'a str, k: &'a str, ttl: i64, d: i64) -> Fut<'a, ()> {
        self.inner.grant(t, k, ttl, d)
    }
    fn renew<'a>(&'a self, t: &'a str, k: &'a str, now: i64) -> Fut<'a, bool> {
        self.inner.renew(t, k, now)
    }
    fn deadline<'a>(&'a self, t: &'a str, k: &'a str) -> Fut<'a, Option<i64>> {
        self.inner.deadline(t, k)
    }
    fn lapsed<'a>(&'a self, t: &'a str, k: &'a str) -> Fut<'a, Option<bool>> {
        self.inner.lapsed(t, k)
    }
    fn lapsed_many<'a>(&'a self, leases: &'a [(String, String)]) -> Fut<'a, LapsedLeases> {
        self.inner.lapsed_many(leases)
    }
    fn release<'a>(&'a self, t: &'a str, k: &'a str) -> Fut<'a, ()> {
        self.inner.release(t, k)
    }
    fn sweep(&self, now: i64, margin: i64) -> Fut<'_, u64> {
        self.inner.sweep(now, margin)
    }
    fn expire<'a>(&'a self, t: &'a str, k: &'a str, deadline: i64) -> Fut<'a, bool> {
        Box::pin(async move {
            tokio::time::sleep(self.takes).await;
            self.inner.expire(t, k, deadline).await
        })
    }
    fn expire_grant<'a>(&'a self, t: &'a str, k: &'a str, d: i64, g: u64) -> Fut<'a, bool> {
        Box::pin(async move {
            tokio::time::sleep(self.takes).await;
            self.inner.expire_grant(t, k, d, g).await
        })
    }
    fn release_lapsed<'a>(
        &'a self,
        t: &'a str,
        k: &'a str,
        d: i64,
        g: Option<u64>,
    ) -> Fut<'a, bool> {
        self.inner.release_lapsed(t, k, d, g)
    }
    fn pre_partition_leases(&self) -> Fut<'_, Option<u64>> {
        self.inner.pre_partition_leases()
    }
    fn lapsed_grants<'a>(
        &'a self,
        now: i64,
        after: Option<&'a LapsedLease>,
        limit: usize,
    ) -> Fut<'a, LapsedGrants> {
        self.inner.lapsed_grants(now, after, limit)
    }
    fn lapsed_leases<'a>(
        &'a self,
        now: i64,
        after: Option<&'a LapsedLease>,
        limit: usize,
    ) -> Fut<'a, Vec<LapsedLease>> {
        self.inner.lapsed_leases(now, after, limit)
    }
}

pub(crate) const CLAIM: Duration = Duration::from_secs(1);

/// A reaper over persistent stores: `tasks`' own claim store and `leases`.
pub(crate) fn replica(
    tasks: &Arc<dyn TaskStore>,
    leases: Arc<dyn LeaseStore>,
    executor: &Arc<Executor>,
) -> (ReaperDriver, ClaimsGuard) {
    ReaperDriver::new(
        tasks,
        leases,
        Arc::clone(executor) as Arc<dyn AgentExecutor>,
        CLAIM,
    )
    .expect("ReaperDriver requires a task store with turn claims")
}

pub(crate) fn replica_with_claims(
    tasks: &Arc<dyn TaskStore>,
    claims: Arc<dyn TurnClaimStore>,
    leases: Arc<dyn LeaseStore>,
    executor: &Arc<Executor>,
) -> (ReaperDriver, ClaimsGuard) {
    ReaperDriver::with_claim_store(
        tasks,
        claims,
        leases,
        Arc::clone(executor) as Arc<dyn AgentExecutor>,
        CLAIM,
    )
}

/// A parked task, `id`, whose lease has lapsed on the store's clock.
pub(crate) async fn parked_and_lapsed(
    tasks: &Arc<dyn TaskStore>,
    leases: &Arc<dyn LeaseStore>,
    id: &str,
) {
    tasks
        .save(&Task::new(
            TaskId::new(id),
            ContextId::new("c"),
            TaskStatus::new(TaskState::InputRequired),
        ))
        .await
        .unwrap();
    leases.grant("", id, 1, 1).await.unwrap();
    while leases.lapsed("", id).await.unwrap() != Some(true) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

pub(crate) async fn state_and_endings(tasks: &Arc<dyn TaskStore>, id: &str) -> (TaskState, usize) {
    let state = tasks
        .get(&TaskId::new(id))
        .await
        .unwrap()
        .unwrap()
        .status
        .state;
    let endings = tasks
        .event_log()
        .expect("event log")
        .read_events(&TaskId::new(id), 0, 100)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| matches!(e.event, StreamResponse::StatusUpdate(_)))
        .count();
    (state, endings)
}

/// Two replicas; the first's commit point is slow and its hook outlasts the
/// claim's first time to live, and returns. The claim is renewed throughout:
/// the second replica, looking after the first time to live, cannot take it
/// and runs no hook. The task ends once.
async fn one_hook_across_two_replicas(tasks: Arc<dyn TaskStore>, leases: Arc<dyn LeaseStore>) {
    let id = format!("parked-{}", uuid::Uuid::new_v4());
    let slow_hook = Arc::new(Executor::new(Hook::Sleeps(CLAIM * 3 / 2)));
    let returns = Arc::new(Executor::new(Hook::Returns));
    let slow = Arc::new(Slow {
        inner: Arc::clone(&leases),
        takes: CLAIM * 3 / 10,
    });
    let (first, _a) = replica(&tasks, slow, &slow_hook);
    let (second, _b) = replica(&tasks, Arc::clone(&leases), &returns);
    parked_and_lapsed(&tasks, &leases, &id).await;

    let first = Arc::new(first);
    let looking = tokio::spawn({
        let first = Arc::clone(&first);
        async move { first.look_parked().await }
    });
    slow_hook.started.notified().await;
    tokio::time::sleep(CLAIM).await;
    second.look_parked().await.unwrap();
    assert_eq!(
        returns.cancels.load(Ordering::SeqCst),
        0,
        "the second replica ran no hook"
    );
    looking.await.unwrap().unwrap();
    assert_eq!(slow_hook.cancels.load(Ordering::SeqCst), 1);
    assert_eq!(
        state_and_endings(&tasks, &id).await,
        (TaskState::Canceled, 1)
    );
    assert_eq!(leases.deadline("", &id).await.unwrap(), None, "released");
}

/// A pass interrupted while its hook runs (the replica going away): the
/// task stays parked behind its expired lease, and another replica's pass
/// ends it, once the claim is free, running the hook again.
async fn an_interrupted_pass_is_finished_by_another_replica(
    tasks: Arc<dyn TaskStore>,
    leases: Arc<dyn LeaseStore>,
) {
    let id = format!("parked-{}", uuid::Uuid::new_v4());
    let hangs = Arc::new(Executor::new(Hook::Hangs));
    let returns = Arc::new(Executor::new(Hook::Returns));
    let (first, first_claims) = replica(&tasks, Arc::clone(&leases), &hangs);
    let (second, _b) = replica(&tasks, Arc::clone(&leases), &returns);
    parked_and_lapsed(&tasks, &leases, &id).await;

    let first = Arc::new(first);
    let looking = tokio::spawn({
        let first = Arc::clone(&first);
        async move { first.look_parked().await }
    });
    hangs.started.notified().await;
    looking.abort();
    let _ = looking.await;
    drop(first_claims);
    assert_eq!(
        state_and_endings(&tasks, &id).await,
        (TaskState::InputRequired, 0)
    );
    assert!(
        !leases.renew("", &id, now_unix_ms()).await.unwrap(),
        "expired: no renewal revives it"
    );

    let until = tokio::time::Instant::now() + CLAIM * 10;
    while state_and_endings(&tasks, &id).await.0 != TaskState::Canceled {
        assert!(tokio::time::Instant::now() < until, "never ended");
        second.look_parked().await.unwrap();
        tokio::time::sleep(CLAIM / 4).await;
    }
    assert_eq!(
        state_and_endings(&tasks, &id).await,
        (TaskState::Canceled, 1)
    );
    assert_eq!(returns.cancels.load(Ordering::SeqCst), 1);
}

#[cfg(feature = "sqlite")]
pub(crate) mod sqlite {
    use super::*;

    pub(crate) async fn stores() -> (Arc<dyn TaskStore>, Arc<dyn LeaseStore>, std::path::PathBuf) {
        let path = std::env::temp_dir().join(format!("a2a-parked-{}.db", uuid::Uuid::new_v4()));
        let url = format!("sqlite://{}?mode=rwc", path.display());
        let tasks: Arc<dyn TaskStore> = Arc::new(
            a2a_protocol_server::store::SqliteTaskStore::new(&url)
                .await
                .unwrap(),
        );
        let leases: Arc<dyn LeaseStore> =
            Arc::new(a2a_swarm::SqliteLeaseStore::new(&url).await.unwrap());
        (tasks, leases, path)
    }

    pub(crate) fn remove(path: &std::path::Path) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }

    #[tokio::test]
    async fn sqlite_one_hook_across_two_replicas() {
        let (tasks, leases, path) = stores().await;
        one_hook_across_two_replicas(tasks, leases).await;
        remove(&path);
    }

    #[tokio::test]
    async fn sqlite_an_interrupted_pass_is_finished_by_another_replica() {
        let (tasks, leases, path) = stores().await;
        an_interrupted_pass_is_finished_by_another_replica(tasks, leases).await;
        remove(&path);
    }
}

#[cfg(feature = "postgres")]
pub(crate) mod postgres {
    use super::*;

    /// Task and lease stores in a schema of their own: the parked pass reads
    /// every lapsed lease in its table, so not another test's.
    pub(crate) async fn stores() -> (Arc<dyn TaskStore>, Arc<dyn LeaseStore>, String) {
        let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
        let admin = sqlx::PgPool::connect(&url).await.unwrap();
        let schema = format!("a2a_parked_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
            .execute(&admin)
            .await
            .unwrap();
        let sep = if url.contains('?') { '&' } else { '?' };
        let scoped = format!("{url}{sep}options=-c%20search_path%3D{schema}");
        let tasks: Arc<dyn TaskStore> = Arc::new(
            a2a_protocol_server::store::PostgresTaskStore::new(&scoped)
                .await
                .unwrap(),
        );
        let pool = sqlx::PgPool::connect(&scoped).await.unwrap();
        let leases: Arc<dyn LeaseStore> = Arc::new(
            a2a_swarm::PostgresLeaseStore::from_pool(pool)
                .await
                .unwrap(),
        );
        (tasks, leases, schema)
    }

    pub(crate) async fn drop_schema(schema: &str) {
        let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
        let admin = sqlx::PgPool::connect(&url).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&admin)
            .await
            .unwrap();
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
    async fn postgres_one_hook_across_two_replicas() {
        let (tasks, leases, schema) = stores().await;
        one_hook_across_two_replicas(tasks, leases).await;
        drop_schema(&schema).await;
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
    async fn postgres_an_interrupted_pass_is_finished_by_another_replica() {
        let (tasks, leases, schema) = stores().await;
        an_interrupted_pass_is_finished_by_another_replica(tasks, leases).await;
        drop_schema(&schema).await;
    }
}

mod halted;
mod killed;
