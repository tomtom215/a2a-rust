// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Unit and concurrency tests for [`super::ShardedKeyLocks`] and
//! [`super::ContextLock`].

use std::sync::Barrier;

use super::*;

#[allow(clippy::significant_drop_tightening)]
#[tokio::test]
async fn a_wait_runs_with_the_lock_given_up_and_ends_with_it_held() {
    let table = ShardedKeyLocks::new(8);
    let key_lock = table.acquire("t1", KeyKind::Context, "ctx-1").unwrap();
    let probe = table.acquire("t1", KeyKind::Context, "ctx-1").unwrap();
    let mut lock = ContextLock::take(key_lock).await;
    assert!(probe.is_locked(), "held once taken");

    let free_during = lock.unlocked_during(async { !probe.is_locked() }).await;
    assert!(free_during, "another send could take it during the wait");
    assert!(probe.is_locked(), "held again once the wait ended");

    let guard = lock.into_guard();
    assert!(guard.is_some(), "the lock is handed on to the commit");
    drop(guard);
    assert!(!probe.is_locked(), "and freed when that is done");
    drop(probe);
    assert_eq!(table.active_count(), 0);
    assert_eq!(table.entry_count(), 0);
}

#[allow(clippy::significant_drop_tightening)]
#[tokio::test]
async fn the_waits_answer_is_returned_and_the_lock_taken_again_whatever_it_was() {
    let table = ShardedKeyLocks::new(8);
    let key_lock = table.acquire("t1", KeyKind::Context, "ctx-2").unwrap();
    let probe = table.acquire("t1", KeyKind::Context, "ctx-2").unwrap();
    let mut lock = ContextLock::take(key_lock).await;
    let refused: Result<u8, &str> = lock.unlocked_during(async { Err("busy") }).await;
    assert_eq!(refused, Err("busy"));
    assert!(probe.is_locked(), "held again after a refusal");
    let answered = lock.unlocked_during(async { 7_u8 }).await;
    assert_eq!(answered, 7);
    assert!(probe.is_locked());
}

#[tokio::test]
async fn a_send_dropped_during_the_wait_holds_nothing() {
    let table = ShardedKeyLocks::new(8);
    let key_lock = table.acquire("t1", KeyKind::Context, "ctx-3").unwrap();
    let probe = table.acquire("t1", KeyKind::Context, "ctx-3").unwrap();
    let mut lock = ContextLock::take(key_lock).await;
    let waiting = lock.unlocked_during(std::future::pending::<()>());
    let abandoned = tokio::time::timeout(std::time::Duration::from_millis(20), waiting).await;
    assert!(abandoned.is_err(), "the wait never ends");
    drop(lock);
    assert!(!probe.is_locked(), "nothing is left held");
    drop(probe);
    assert_eq!(table.active_count(), 0);
    assert_eq!(table.entry_count(), 0);
}

#[tokio::test]
async fn partition_and_kind_isolate_identical_and_prefixed_ids() {
    let table = ShardedKeyLocks::new(8);
    let a_ctx = table
        .acquire("tenant-a", KeyKind::Context, "same")
        .unwrap()
        .lock()
        .await;
    let b_ctx = table
        .acquire("tenant-b", KeyKind::Context, "same")
        .unwrap()
        .try_lock_owned();
    let a_push = table
        .acquire("tenant-a", KeyKind::PushConfig, "same")
        .unwrap()
        .try_lock_owned();
    let a_push_prefixed_ctx = table
        .acquire("tenant-a", KeyKind::Context, "push:same")
        .unwrap()
        .try_lock_owned();
    assert!(b_ctx.is_some(), "distinct tenants must not contend");
    assert!(a_push.is_some(), "distinct KeyKinds must not contend");
    assert!(
        a_push_prefixed_ctx.is_some(),
        "a literal 'push:' context_id must not collide with KeyKind::PushConfig"
    );
    assert_eq!(table.active_count(), 4);
    assert_eq!(table.entry_count(), 4);
    drop((a_ctx, b_ctx, a_push, a_push_prefixed_ctx));
    assert_eq!(table.active_count(), 0);
    assert_eq!(table.entry_count(), 0);
}

#[tokio::test]
async fn active_cap_rejects_new_keys_but_reuses_existing_and_reclaims_on_drop() {
    let table = ShardedKeyLocks::new(2);
    let k1 = table.acquire("t", KeyKind::Context, "c1").unwrap();
    let k2 = table.acquire("t", KeyKind::Context, "c2").unwrap();
    let k1_dup = table.acquire("t", KeyKind::Context, "c1").unwrap();
    assert_eq!(table.active_count(), 2);
    assert_eq!(table.acquire("t", KeyKind::Context, "c3").err(), Some(2));

    drop((k2, k1));
    assert_eq!((table.active_count(), table.entry_count()), (1, 1));
    let k3 = table.acquire("t", KeyKind::Context, "c3").unwrap();
    assert_eq!(table.active_count(), 2);
    drop((k1_dup, k3));
    assert_eq!((table.active_count(), table.entry_count()), (0, 0));
}

#[test]
fn keys_distribute_across_multiple_shards() {
    const N: usize = 128;
    let table = ShardedKeyLocks::new(N);
    let held: Vec<_> = (0..N)
        .map(|i| {
            let id = format!("ctx-{i:04}");
            table.acquire("t", KeyKind::Context, &id).unwrap()
        })
        .collect();
    let populated = table.non_empty_shard_count();
    assert!(
        populated >= 16,
        "expected keys to spread across shards, got only {populated} populated shards"
    );
    drop(held);
    assert_eq!(table.non_empty_shard_count(), 0);
}

/// Pins the `weak.strong_count() == 0` guard in `LockSlot::drop`: if a
/// concurrent caller replaces a dying slot's map entry before the old slot's
/// destructor acquires the shard mutex, the old destructor MUST leave the live
/// replacement intact rather than evicting it and breaking mutual exclusion.
#[test]
fn stale_slot_drop_does_not_remove_live_replacement_entry() {
    let table = ShardedKeyLocks::new(4);
    let k1 = table.acquire("t", KeyKind::Context, "ctx").unwrap();
    let shard = Arc::clone(table.shard_for("t", KeyKind::Context, "ctx"));
    let key = k1.slot.key.clone();

    let mut map = shard
        .entries
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dropper = std::thread::spawn(move || drop(k1));
    while map.get(&key).is_some_and(|weak| weak.strong_count() > 0) {
        std::thread::yield_now();
    }

    assert!(table.try_reserve_slot());
    let replacement = Arc::new(LockSlot {
        mutex: Arc::new(Mutex::new(())),
        shard: Arc::clone(&shard),
        key: key.clone(),
    });
    map.insert(key, Arc::downgrade(&replacement));
    drop(map);

    dropper.join().expect("dropper thread should not panic");

    let reacquired = table.acquire("t", KeyKind::Context, "ctx").unwrap();
    assert!(
        Arc::ptr_eq(&reacquired.slot, &replacement),
        "stale LockSlot::drop must not evict a live replacement slot"
    );
    assert_eq!(table.active_count(), 1);
    assert_eq!(table.entry_count(), 1);
    drop((reacquired, replacement));
    assert_eq!(table.active_count(), 0);
    assert_eq!(table.entry_count(), 0);
}

#[test]
fn ten_thousand_simultaneous_locks_across_threads_reclaim_cleanly() {
    const THREADS: usize = 8;
    const PER_THREAD: usize = 1_250;
    const TOTAL: usize = THREADS * PER_THREAD;

    let table = Arc::new(ShardedKeyLocks::new(TOTAL));
    let acquired_barrier = Arc::new(Barrier::new(THREADS));
    let release_barrier = Arc::new(Barrier::new(THREADS));
    let mut handles = Vec::with_capacity(THREADS);

    for t in 0..THREADS {
        let table = Arc::clone(&table);
        let acquired = Arc::clone(&acquired_barrier);
        let release = Arc::clone(&release_barrier);
        handles.push(std::thread::spawn(move || {
            let tenant = format!("tenant-{t}");
            let mut held = Vec::with_capacity(PER_THREAD);
            for i in 0..PER_THREAD {
                let id = format!("ctx-{i:05}");
                held.push(table.acquire(&tenant, KeyKind::Context, &id).unwrap());
            }
            acquired.wait();
            assert_eq!(table.active_count(), TOTAL);
            assert_eq!(
                table.acquire("overflow", KeyKind::Context, "extra").err(),
                Some(TOTAL)
            );
            release.wait();
            drop(held);
        }));
    }

    for handle in handles {
        handle.join().expect("worker thread panicked");
    }
    assert_eq!(table.active_count(), 0);
    assert_eq!(table.entry_count(), 0);
}

struct PushTestIdle;
crate::agent_executor!(PushTestIdle, |_ctx, _queue| async { Ok(()) });

struct PushTestAccepts;

impl crate::push::PushSender for PushTestAccepts {
    fn send<'a>(
        &'a self,
        _url: &'a str,
        _event: &'a a2a_protocol_types::events::StreamResponse,
        _config: &'a a2a_protocol_types::push::TaskPushNotificationConfig,
    ) -> std::pin::Pin<Box<dyn Future<Output = a2a_protocol_types::error::A2aResult<()>> + Send + 'a>>
    {
        Box::pin(async { Ok(()) })
    }
}

struct BarrierPushStore {
    inner: crate::push::TenantAwareInMemoryPushConfigStore,
    barrier: Arc<tokio::sync::Barrier>,
}

impl crate::push::PushConfigStore for BarrierPushStore {
    fn isolates_tenants(&self) -> bool {
        true
    }
    fn set<'a>(
        &'a self,
        config: a2a_protocol_types::push::TaskPushNotificationConfig,
    ) -> std::pin::Pin<
        Box<
            dyn Future<
                    Output = a2a_protocol_types::error::A2aResult<
                        a2a_protocol_types::push::TaskPushNotificationConfig,
                    >,
                > + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            self.barrier.wait().await;
            self.inner.set(config).await
        })
    }
    fn get<'a>(
        &'a self,
        task_id: &'a str,
        id: &'a str,
    ) -> std::pin::Pin<
        Box<
            dyn Future<
                    Output = a2a_protocol_types::error::A2aResult<
                        Option<a2a_protocol_types::push::TaskPushNotificationConfig>,
                    >,
                > + Send
                + 'a,
        >,
    > {
        self.inner.get(task_id, id)
    }
    fn list<'a>(
        &'a self,
        task_id: &'a str,
    ) -> std::pin::Pin<
        Box<
            dyn Future<
                    Output = a2a_protocol_types::error::A2aResult<
                        Vec<a2a_protocol_types::push::TaskPushNotificationConfig>,
                    >,
                > + Send
                + 'a,
        >,
    > {
        self.inner.list(task_id)
    }
    fn delete<'a>(
        &'a self,
        task_id: &'a str,
        id: &'a str,
    ) -> std::pin::Pin<Box<dyn Future<Output = a2a_protocol_types::error::A2aResult<()>> + Send + 'a>>
    {
        self.inner.delete(task_id, id)
    }
}

/// Identical `task_id` across two distinct tenants MUST acquire distinct
/// `KeyKind::PushConfig` locks and enter `PushConfigStore::set` concurrently.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_tenant_identical_task_id_push_config_runs_concurrently() {
    use std::collections::HashMap;
    use std::time::Duration;

    use a2a_protocol_types::push::TaskPushNotificationConfig;
    use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};

    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let handler = Arc::new(
        crate::builder::RequestHandlerBuilder::new(PushTestIdle)
            .without_agent_card()
            .with_task_store(crate::store::TenantAwareInMemoryTaskStore::new())
            .with_push_config_store(BarrierPushStore {
                inner: crate::push::TenantAwareInMemoryPushConfigStore::new(),
                barrier,
            })
            .with_push_sender(PushTestAccepts)
            .with_tenant_resolver(crate::tenant_resolver::HeaderTenantResolver::default())
            .build()
            .expect("handler builds"),
    );

    for tenant in ["tenant-a", "tenant-b"] {
        let h = Arc::clone(&handler);
        TenantContext::scope(tenant, async move {
            let task = Task::new(
                TaskId::new("shared-task"),
                ContextId::new("ctx"),
                TaskStatus::new(TaskState::Submitted),
            );
            h.task_store.save(&task).await.unwrap();
        })
        .await;
    }

    let spawn_create = |h: Arc<RequestHandler>, tenant: &'static str| {
        tokio::spawn(async move {
            let headers = HashMap::from([("x-tenant-id".to_owned(), tenant.to_owned())]);
            let cfg = TaskPushNotificationConfig::new(
                "shared-task".to_owned(),
                "https://example.com/hook".to_owned(),
            )
            .with_id("cfg-1".to_owned());
            h.on_create_push_config(cfg, Some(&headers)).await
        })
    };
    let a = spawn_create(Arc::clone(&handler), "tenant-a");
    let b = spawn_create(Arc::clone(&handler), "tenant-b");

    let (ra, rb) = tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(a, b) })
        .await
        .expect("tenant-b push config create must not block behind tenant-a on identical task_id");
    assert!(ra.expect("a join").is_ok());
    assert!(rb.expect("b join").is_ok());
    assert_eq!(handler.context_locks.active_count(), 0);
    assert_eq!(handler.context_locks.entry_count(), 0);
    let _ = handler.shutdown().await;
}
