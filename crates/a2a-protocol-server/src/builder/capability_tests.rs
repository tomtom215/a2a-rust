// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! ENG-02: the strict profiles need a store to say what they rely on. A
//! store of the caller's own that keeps the trait's capability defaults (a
//! volatile store written before `durability()` and `health_verified()`
//! existed) is refused, not taken to be durable and reachable; the same store
//! declaring both is accepted; the stores this crate ships and its wrappers
//! answer for themselves.

use crate::store::TaskRepository as _;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::params::ListTasksParams;
use a2a_protocol_types::responses::TaskListResponse;
use a2a_protocol_types::task::{Task, TaskId};

use super::{authenticated, durable, refusal};
use crate::store::{Durability, InMemoryTaskStore, TaskStore};

type Fut<'a, T> = Pin<Box<dyn Future<Output = A2aResult<T>> + Send + 'a>>;

/// A store of the caller's own over memory, written as `NullStore` in the
/// trait's documentation is: the required methods, every default kept. It
/// loses everything at a restart and its `health` asks nothing, and nothing
/// it answers says so.
struct Legacy(InMemoryTaskStore);

/// The same store, declaring what its operator vouches for.
struct Declared(InMemoryTaskStore);

macro_rules! required {
    () => {
        fn save<'a>(&'a self, task: &'a Task) -> Fut<'a, ()> {
            self.0.save(task)
        }
        fn get<'a>(&'a self, id: &'a TaskId) -> Fut<'a, Option<Task>> {
            self.0.get(id)
        }
        fn list<'a>(&'a self, params: &'a ListTasksParams) -> Fut<'a, TaskListResponse> {
            self.0.list(params)
        }
        fn insert_if_absent<'a>(&'a self, task: &'a Task) -> Fut<'a, bool> {
            self.0.insert_if_absent(task)
        }
        fn delete<'a>(&'a self, id: &'a TaskId) -> Fut<'a, ()> {
            self.0.delete(id)
        }
    };
}

impl crate::store::TaskRepository for Legacy {
    required!();
}

impl crate::store::TaskStore for Legacy {}

impl crate::store::TaskRepository for Declared {
    required!();
    fn durability(&self) -> Durability {
        Durability::Persistent
    }
    fn health_verified(&self) -> bool {
        true
    }
}

impl crate::store::TaskStore for Declared {}

/// Declares durability and nothing about its health probe.
struct DurableOnly(InMemoryTaskStore);

impl crate::store::TaskRepository for DurableOnly {
    required!();
    fn durability(&self) -> Durability {
        Durability::Persistent
    }
}

impl crate::store::TaskStore for DurableOnly {}

#[test]
fn the_defaults_establish_neither_durability_nor_a_real_health_probe() {
    let legacy = Legacy(InMemoryTaskStore::new());
    assert!(!legacy.is_process_local(), "the old default, unchanged");
    assert_eq!(legacy.durability(), Durability::Unknown);
    assert!(!legacy.health_verified());
}

/// Before ENG-02 this store was accepted: `is_process_local()`'s default,
/// `false`, was read as "durable", and a restart lost every task the profile
/// had said would survive one.
#[test]
fn durable_production_refuses_a_store_that_keeps_the_defaults() {
    let why = refusal(
        durable()
            .with_interceptor(authenticated())
            .with_task_store(Legacy(InMemoryTaskStore::new())),
    );
    assert!(why.contains("the task store"), "{why}");
    assert!(why.contains("durability()"), "{why}");
    assert!(why.contains("Durability::Persistent"), "{why}");
    assert!(!why.contains("in this process alone"), "{why}");
}

#[test]
fn durable_production_refuses_a_store_whose_health_probe_is_unverified() {
    let why = refusal(
        durable()
            .with_interceptor(authenticated())
            .with_task_store(DurableOnly(InMemoryTaskStore::new())),
    );
    assert!(why.contains("health_verified()"), "{why}");
}

/// A third-party store that declares both is accepted: a declaration, which
/// the report lists as not verifiable.
#[test]
fn durable_production_accepts_a_store_that_declares_both() {
    let h = durable()
        .with_interceptor(authenticated())
        .with_task_store(Declared(InMemoryTaskStore::new()))
        .with_turn_claims(super::DeclaredClaims::new(
            crate::store::Durability::Persistent,
            true,
        ))
        .share_tasks_across_callers()
        .build()
        .expect("a declared store is accepted");
    let report = h.profile_report().to_string();
    assert!(report.contains("is what it declares"), "{report}");
}

/// The production profile asks the task store about its health probe too,
/// whether or not the task store is shared.
#[test]
fn production_refuses_a_task_store_whose_health_probe_is_unverified() {
    let why = refusal(
        crate::RequestHandlerBuilder::new(super::Idle)
            .without_agent_card()
            .with_profile(crate::profile::Profile::Production)
            .with_interceptor(authenticated())
            .with_halt_store(crate::store::InMemoryHaltStore::new())
            .with_lease_store(crate::store::InMemoryLeaseStore::new())
            .with_task_store(DurableOnly(InMemoryTaskStore::new())),
    );
    assert!(why.contains("production profile"), "{why}");
    assert!(why.contains("health_verified()"), "{why}");
}

/// A lease store of the caller's own: the four required methods, every
/// capability default kept, or `serves_the_reaper` declared (and, with it,
/// the fenced grants, which this store forwards to the in-memory one).
struct Leases(crate::store::InMemoryLeaseStore, bool);

impl crate::store::LeaseStore for Leases {
    fn serves_the_reaper(&self) -> bool {
        self.1
    }
    fn fences_grants(&self) -> bool {
        self.1
    }
    fn grant_fenced<'a>(
        &'a self,
        t: &'a str,
        k: &'a str,
        ttl: i64,
        d: i64,
    ) -> Fut<'a, Option<u64>> {
        self.0.grant_fenced(t, k, ttl, d)
    }
    fn release_fenced<'a>(&'a self, t: &'a str, k: &'a str, g: u64) -> Fut<'a, bool> {
        self.0.release_fenced(t, k, g)
    }
    fn grant<'a>(&'a self, t: &'a str, k: &'a str, ttl: i64, d: i64) -> Fut<'a, ()> {
        self.0.grant(t, k, ttl, d)
    }
    fn renew<'a>(&'a self, t: &'a str, k: &'a str, now: i64) -> Fut<'a, bool> {
        self.0.renew(t, k, now)
    }
    fn deadline<'a>(&'a self, t: &'a str, k: &'a str) -> Fut<'a, Option<i64>> {
        self.0.deadline(t, k)
    }
    fn release<'a>(&'a self, t: &'a str, k: &'a str) -> Fut<'a, ()> {
        self.0.release(t, k)
    }
}

fn production_with(leases: impl crate::store::LeaseStore) -> crate::RequestHandlerBuilder {
    crate::RequestHandlerBuilder::new(super::Idle)
        .without_agent_card()
        .with_profile(crate::profile::Profile::Production)
        .with_interceptor(authenticated())
        .with_halt_store(crate::store::InMemoryHaltStore::new())
        .with_lease_store(leases)
        .share_tasks_across_callers()
}

/// Before, the profile accepted any lease store it was given, so one whose
/// `expire`, `lapsed_leases` and `pre_partition_leases` were the trait's
/// defaults passed, and a parked child whose parent stopped was never
/// ended. It is refused, naming the method to answer; declared, it passes
/// this check, and the shipped stores pass it.
#[test]
fn production_refuses_a_lease_store_that_does_not_serve_the_reaper() {
    use crate::store::LeaseStore as _;
    let why = refusal(production_with(Leases(
        crate::store::InMemoryLeaseStore::new(),
        false,
    )));
    assert!(why.contains("serves_the_reaper()"), "{why}");
    for declared in [
        refusal(production_with(Leases(
            crate::store::InMemoryLeaseStore::new(),
            true,
        ))),
        refusal(production_with(crate::store::InMemoryLeaseStore::new())),
    ] {
        assert!(!declared.contains("serves_the_reaper"), "{declared}");
    }
    assert!(crate::store::InMemoryLeaseStore::new().serves_the_reaper());
}

/// Each wrapper answers for the store it wraps: both capabilities, either
/// way, so a wrapper neither invents a guarantee nor hides one.
#[cfg(any(feature = "tracing", feature = "encryption"))]
#[test]
fn wrappers_answer_for_the_store_they_wrap() {
    // Legacy and Declared keep `lists_parked_tasks`' default; the in-memory
    // store lists its parked tasks.
    let expect = |name: &str, store: &dyn TaskStore, durability: Durability, verified: bool| {
        assert_eq!(store.durability(), durability, "{name}");
        assert_eq!(store.health_verified(), verified, "{name}");
        let lists = durability == Durability::Volatile;
        assert_eq!(store.lists_parked_tasks(), lists, "{name}");
    };
    #[cfg(feature = "tracing")]
    {
        let traced = crate::store::traced::TracedTaskStore::wrap;
        expect(
            "traced legacy",
            &*traced(Arc::new(Legacy(InMemoryTaskStore::new()))),
            Durability::Unknown,
            false,
        );
        expect(
            "traced declared",
            &*traced(Arc::new(Declared(InMemoryTaskStore::new()))),
            Durability::Persistent,
            true,
        );
        expect(
            "traced memory",
            &*traced(Arc::new(InMemoryTaskStore::new())),
            Durability::Volatile,
            true,
        );
    }
    #[cfg(feature = "encryption")]
    {
        use crate::store::encrypted::{AES_256_KEY_LEN, Aes256GcmCipher, EncryptedTaskStore};
        let cipher = || {
            Arc::new(Aes256GcmCipher::new("k", [1; AES_256_KEY_LEN]).unwrap())
                as Arc<dyn crate::store::encrypted::AeadCipher>
        };
        expect(
            "encrypted legacy",
            &EncryptedTaskStore::new(Legacy(InMemoryTaskStore::new()), cipher()),
            Durability::Unknown,
            false,
        );
        expect(
            "encrypted declared",
            &EncryptedTaskStore::new(Declared(InMemoryTaskStore::new()), cipher()),
            Durability::Persistent,
            true,
        );
        expect(
            "encrypted memory",
            &EncryptedTaskStore::new(InMemoryTaskStore::new(), cipher()),
            Durability::Volatile,
            true,
        );
    }
}

/// The stores this crate ships say their health probe is real, and the
/// in-memory ones that they are volatile.
#[test]
fn the_shipped_in_memory_stores_answer_for_themselves() {
    for store in [
        Arc::new(InMemoryTaskStore::new()) as Arc<dyn TaskStore>,
        Arc::new(crate::store::InMemoryTaskStore::new()),
    ] {
        assert_eq!(store.durability(), Durability::Volatile);
        assert!(store.health_verified());
    }
}

/// ENG-02a: every SQLite store, whether it opened its pool or was handed
/// one, answers `Volatile` over each in-memory form (unnamed, named, named
/// and shared) and `Persistent` over a file; and a store over a file finds
/// what it wrote after its pool is closed and the file opened again, which
/// is what `Persistent` says.
#[cfg(feature = "sqlite")]
mod sqlite {
    use super::*;
    use crate::push::{
        PushConfigStore as _, PushOutbox as _, SqlitePushConfigStore, SqlitePushOutbox,
    };
    use crate::sqlite_pool::sqlite_pool;
    use crate::store::{
        HaltStore as _, LeaseStore as _, SqliteHaltStore, SqliteLeaseStore, SqliteTaskStore,
    };

    struct File(std::path::PathBuf);

    impl File {
        fn new(tag: &str) -> Self {
            Self(std::env::temp_dir().join(format!("a2a-eng02-{tag}-{}.db", std::process::id())))
        }
        fn url(&self) -> String {
            format!("sqlite://{}?mode=rwc", self.0.display())
        }
    }

    impl Drop for File {
        fn drop(&mut self) {
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
            }
        }
    }

    /// Each store over `url`, opened by URL and from a pool, with its answer.
    async fn durabilities(url: &str) -> Vec<(String, Durability)> {
        let mut out = Vec::new();
        macro_rules! both {
            ($name:literal, $store:ty) => {
                out.push((
                    $name.to_owned(),
                    <$store>::new(url).await.unwrap().durability(),
                ));
                let pool = sqlite_pool(url).await.unwrap();
                out.push((
                    format!("{}, from a pool", $name),
                    <$store>::from_pool(pool).await.unwrap().durability(),
                ));
            };
        }
        both!("task", SqliteTaskStore);
        both!("tenant task", SqliteTaskStore);
        both!("halt", SqliteHaltStore);
        both!("lease", SqliteLeaseStore);
        both!("push config", SqlitePushConfigStore);
        both!("tenant push config", SqlitePushConfigStore);
        both!("outbox", SqlitePushOutbox);
        #[cfg(feature = "audit")]
        {
            use crate::audit::{AuditStore as _, SqliteAuditStore};
            both!("audit", SqliteAuditStore);
        }
        out
    }

    #[tokio::test]
    async fn the_sqlite_lease_store_serves_the_reaper() {
        use crate::store::LeaseStore as _;
        let store = SqliteLeaseStore::new("sqlite::memory:").await.unwrap();
        assert!(store.serves_the_reaper());
    }

    #[tokio::test]
    async fn every_sqlite_store_answers_for_each_connection_form() {
        let file = File::new("forms");
        for (url, expected) in [
            ("sqlite::memory:".to_owned(), Durability::Volatile),
            (
                "sqlite:file:a2a-eng02-named?mode=memory".to_owned(),
                Durability::Volatile,
            ),
            (
                "sqlite:file:a2a-eng02-shared?mode=memory&cache=shared".to_owned(),
                Durability::Volatile,
            ),
            (file.url(), Durability::Persistent),
        ] {
            for (name, durability) in durabilities(&url).await {
                assert_eq!(durability, expected, "the {name} store over {url}");
            }
        }
        for store in [
            Arc::new(SqliteTaskStore::new("sqlite::memory:").await.unwrap()) as Arc<dyn TaskStore>,
            Arc::new(SqliteTaskStore::new("sqlite::memory:").await.unwrap()),
        ] {
            assert!(store.health_verified());
        }
    }

    /// What `Persistent` says, tested rather than read from the URL: a task
    /// written over a file is found by a store that opens the file afresh
    /// after the first one's pool is closed. Over memory it is not.
    #[tokio::test]
    async fn a_persistent_store_finds_its_task_after_a_reopen_and_a_volatile_one_does_not() {
        use a2a_protocol_types::task::{ContextId, TaskState, TaskStatus};
        let task = Task::new(
            TaskId::new("kept"),
            ContextId::new("c"),
            TaskStatus::new(TaskState::Working),
        );
        let file = File::new("reopen");
        let named = "sqlite:file:a2a-eng02-reopen?mode=memory&cache=shared";
        for (url, durability, found) in [
            (file.url(), Durability::Persistent, true),
            (named.to_owned(), Durability::Volatile, false),
        ] {
            let pool = sqlite_pool(&url).await.unwrap();
            let first = SqliteTaskStore::from_pool(pool.clone()).await.unwrap();
            assert_eq!(first.durability(), durability, "{url}");
            first.save(&task).await.unwrap();
            drop(first);
            pool.close().await;
            let again = SqliteTaskStore::new(&url).await.unwrap();
            assert_eq!(
                again.get(&TaskId::new("kept")).await.unwrap().is_some(),
                found,
                "{url}"
            );
        }
    }
}

#[path = "capability_parked_tests.rs"]
mod parked;

/// A lease store that serves the reaper but gives no generation is refused
/// by the production profile, naming the method (ENG07-D8): its release at a
/// turn's end is by key, and deletes a grant made since by the replica that
/// took the task over.
#[test]
fn production_refuses_a_lease_store_that_does_not_fence_its_grants() {
    struct Unfenced(crate::store::InMemoryLeaseStore);
    impl crate::store::LeaseStore for Unfenced {
        fn serves_the_reaper(&self) -> bool {
            true
        }
        fn grant<'a>(&'a self, t: &'a str, k: &'a str, ttl: i64, d: i64) -> Fut<'a, ()> {
            self.0.grant(t, k, ttl, d)
        }
        fn renew<'a>(&'a self, t: &'a str, k: &'a str, now: i64) -> Fut<'a, bool> {
            self.0.renew(t, k, now)
        }
        fn deadline<'a>(&'a self, t: &'a str, k: &'a str) -> Fut<'a, Option<i64>> {
            self.0.deadline(t, k)
        }
        fn release<'a>(&'a self, t: &'a str, k: &'a str) -> Fut<'a, ()> {
            self.0.release(t, k)
        }
    }
    let why = refusal(production_with(Unfenced(
        crate::store::InMemoryLeaseStore::new(),
    )));
    assert!(why.contains("fences_grants()"), "{why}");
    let fenced = refusal(production_with(crate::store::InMemoryLeaseStore::new()));
    assert!(!fenced.contains("fences_grants"), "{fenced}");
}
