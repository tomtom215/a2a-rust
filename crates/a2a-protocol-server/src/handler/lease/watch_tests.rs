// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The handler's one lease watcher (`watch`, audit H5): how often it reads,
//! what it leaves alone at a turn's end, and that an answer reaches only the
//! turn it was asked for. The clock is paused.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use a2a_protocol_extensions::lease::Lease;
use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::message::{Message, MessageId, MessageRole, Part};
use a2a_protocol_types::params::MessageSendParams;
use a2a_protocol_types::responses::SendMessageResponse;
use a2a_protocol_types::task::{TaskId, TaskState};
use tokio::sync::{Notify, Semaphore};

use crate::builder::RequestHandlerBuilder;
use crate::executor::AgentExecutor;
use crate::request_context::RequestContext;
use crate::store::lease::LapsedLeases;
use crate::store::{InMemoryLeaseStore, InMemoryTaskStore, LeaseStore, TaskStore};
use crate::streaming::EventQueueWriter;
use crate::{EventEmitter, RequestHandler, SendMessageResult};

/// Works until cancelled; with `park`, the first turn instead waits for it
/// and asks for input, and a continuation works until cancelled.
#[derive(Default)]
struct Worker {
    park: Option<Arc<Notify>>,
}

impl AgentExecutor for Worker {
    fn execute<'a>(
        &'a self,
        ctx: &'a RequestContext,
        queue: &'a dyn EventQueueWriter,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            let emit = EventEmitter::new(ctx, queue);
            emit.status(TaskState::Working).await?;
            let first = ctx.stored_task.is_none();
            if let (Some(park), true) = (&self.park, first) {
                park.notified().await;
                return emit.status(TaskState::InputRequired).await;
            }
            ctx.cancellation_token.cancelled().await;
            Ok(())
        })
    }
}

/// A lease store whose `lapsed_many` counts its calls and, when gated,
/// waits for a permit and then calls every asked lease lapsed; otherwise it
/// calls none lapsed.
#[derive(Clone, Default)]
struct Scripted {
    inner: InMemoryLeaseStore,
    reads: Arc<AtomicUsize>,
    gate: Option<Arc<Semaphore>>,
}

impl LeaseStore for Scripted {
    fn grant<'a>(
        &'a self,
        tenant: &'a str,
        task: &'a str,
        ttl_ms: i64,
        deadline_ms: i64,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        self.inner.grant(tenant, task, ttl_ms, deadline_ms)
    }
    fn renew<'a>(
        &'a self,
        tenant: &'a str,
        task: &'a str,
        now_ms: i64,
    ) -> Pin<Box<dyn Future<Output = A2aResult<bool>> + Send + 'a>> {
        self.inner.renew(tenant, task, now_ms)
    }
    fn deadline<'a>(
        &'a self,
        tenant: &'a str,
        task: &'a str,
    ) -> Pin<Box<dyn Future<Output = A2aResult<Option<i64>>> + Send + 'a>> {
        self.inner.deadline(tenant, task)
    }
    fn lapsed_many<'a>(
        &'a self,
        leases: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = A2aResult<LapsedLeases>> + Send + 'a>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            let lapsed = match &self.gate {
                Some(gate) => {
                    gate.acquire().await.expect("gate").forget();
                    true
                }
                None => false,
            };
            let mut out = LapsedLeases::new();
            for key in leases {
                if self.inner.deadline(&key.0, &key.1).await?.is_some() {
                    out.insert(key.clone(), lapsed);
                }
            }
            Ok(out)
        })
    }
    fn release<'a>(
        &'a self,
        tenant: &'a str,
        task: &'a str,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        self.inner.release(tenant, task)
    }
}

fn handler(worker: Worker, leases: &Scripted, tasks: &Arc<dyn TaskStore>) -> RequestHandler {
    RequestHandlerBuilder::new(worker)
        .without_agent_card()
        .with_task_store_arc(Arc::clone(tasks))
        .with_lease_store(leases.clone())
        .build()
        .expect("handler")
}

async fn send(h: &RequestHandler, ttl: Duration, task: Option<&str>) -> String {
    let mut message = Message::new(
        MessageId::new(uuid::Uuid::new_v4().to_string()),
        MessageRole::User,
        vec![Part::text("work")],
    );
    message.task_id = task.map(TaskId::new);
    Lease::new(ttl).attach(&mut message);
    let mut params = MessageSendParams::new(message);
    params.configuration =
        Some(serde_json::from_value(serde_json::json!({ "returnImmediately": true })).unwrap());
    match h.on_send_message(params, false, None).await.unwrap() {
        SendMessageResult::Response(SendMessageResponse::Task(t)) => t.id.0,
        other => panic!("expected a task, got {other:?}"),
    }
}

async fn state(tasks: &Arc<dyn TaskStore>, id: &str) -> TaskState {
    tasks
        .get(&TaskId::new(id))
        .await
        .unwrap()
        .unwrap()
        .status
        .state
}

/// The watcher reads at the shortest interval any watched lease asks for:
/// with a one-second lease (checked every 250 ms) beside a minute-long one
/// (every second), three seconds hold twelve reads.
#[tokio::test(start_paused = true)]
async fn the_shortest_lease_paces_the_reads() {
    let leases = Scripted::default();
    let tasks: Arc<dyn TaskStore> = Arc::new(InMemoryTaskStore::new());
    let h = handler(Worker::default(), &leases, &tasks);
    send(&h, Duration::from_secs(1), None).await;
    send(&h, Duration::from_secs(60), None).await;
    leases.reads.store(0, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(3_001)).await;
    assert_eq!(leases.reads.load(Ordering::SeqCst), 12);
}

/// A watcher shows how many leases it holds, which is what a log line about a
/// handler needs, and does not print the store or the turns it holds.
#[test]
fn a_watcher_shows_how_many_leases_it_holds() {
    let watch = super::watch::LeaseWatch::default();
    assert_eq!(format!("{watch:?}"), "LeaseWatch { watched: 0, .. }");
}

/// A lease the store says is gone is no longer the turn's: when the turn
/// ends it does not release the key, which may by then hold a lease granted
/// elsewhere.
#[tokio::test(start_paused = true)]
async fn a_lease_the_store_dropped_is_not_released_at_the_turns_end() {
    let leases = Scripted::default();
    let tasks: Arc<dyn TaskStore> = Arc::new(InMemoryTaskStore::new());
    let h = handler(Worker::default(), &leases, &tasks);
    let id = send(&h, Duration::from_secs(60), None).await;
    leases.release("", &id).await.unwrap();
    tokio::time::sleep(Duration::from_millis(1_001)).await;
    leases.grant("", &id, 60_000, i64::MAX).await.unwrap();
    h.cancel_in_flight(Duration::from_secs(5)).await;
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(leases.deadline("", &id).await.unwrap(), Some(i64::MAX));
}

/// An answer reaches only the turn it was asked about: a turn that ended
/// parked while its lease was being read, and the continuation that took the
/// key since, which holds a new grant, is not stopped by the old answer.
#[tokio::test(start_paused = true)]
async fn an_answer_does_not_reach_the_turn_that_took_the_key_since() {
    let gate = Arc::new(Semaphore::new(0));
    let leases = Scripted {
        gate: Some(Arc::clone(&gate)),
        ..Scripted::default()
    };
    let tasks: Arc<dyn TaskStore> = Arc::new(InMemoryTaskStore::new());
    let park = Arc::new(Notify::new());
    let h = handler(
        Worker {
            park: Some(Arc::clone(&park)),
        },
        &leases,
        &tasks,
    );
    let id = send(&h, Duration::from_secs(60), None).await;
    // The first check is asked about the first turn and waits at the gate.
    tokio::time::sleep(Duration::from_millis(1_001)).await;
    assert_eq!(leases.reads.load(Ordering::SeqCst), 1);
    park.notify_one();
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(state(&tasks, &id).await, TaskState::InputRequired);
    send(&h, Duration::from_secs(60), Some(&id)).await;
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(state(&tasks, &id).await, TaskState::Working);
    // The first check answers "lapsed", about the first turn.
    gate.add_permits(1);
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(state(&tasks, &id).await, TaskState::Working);
}

/// Whether `task` still has a lease row.
async fn has_lease(store: &Arc<dyn LeaseStore>, task: &str) -> bool {
    store.deadline("", task).await.unwrap().is_some()
}

/// A turn that no longer owns its task (`lose`) ends after a control turn
/// that does, on another key; once the control's lease is released, the
/// release tasks have run (the runtime has one thread and polls them in the
/// order they were woken), and the first turn's lease is still there.
async fn a_turn_that_lost_its_task_releases_nothing(
    lose: impl FnOnce(&super::super::ExecutorTurn),
) {
    let store: Arc<dyn LeaseStore> = Arc::new(InMemoryLeaseStore::new());
    let watch = Arc::new(super::watch::LeaseWatch::default());
    let mut turns = Vec::new();
    for task in ["lost", "control"] {
        store.grant("", task, 60_000, i64::MAX).await.unwrap();
        let turn = Arc::new(super::super::ExecutorTurn::default());
        watch.watch(
            &store,
            String::new(),
            task.to_owned(),
            Duration::from_secs(60),
            None,
            Arc::clone(&turn),
            tokio_util::sync::CancellationToken::new(),
        );
        turns.push(turn);
    }
    lose(&turns[0]);
    for turn in &turns {
        turn.finished.cancel();
    }
    while has_lease(&store, "control").await {
        tokio::task::yield_now().await;
    }
    assert!(
        has_lease(&store, "lost").await,
        "a turn that lost its task released the key, which may hold another replica's grant"
    );
}

/// ENG07-D8 (ENG-07's lifecycle trace, 2026-11-29): a turn whose claim
/// lapsed may have been taken over, and the continuation on another replica
/// granted the key its own lease; releasing by key deleted that grant.
#[tokio::test]
async fn a_turn_whose_claim_lapsed_releases_nothing() {
    a_turn_that_lost_its_task_releases_nothing(super::super::ExecutorTurn::lapse).await;
}

/// The same for a claim another replica took over.
#[tokio::test]
async fn a_turn_whose_claim_was_taken_over_releases_nothing() {
    a_turn_that_lost_its_task_releases_nothing(super::super::ExecutorTurn::lose_claim).await;
}

/// The takeover the turn has not noticed (ENG07-D8): its claim is still its
/// own as far as it knows, and another replica's turn has been granted the
/// key since. The store's generation decides: the old turn's release, after
/// the new grant, deletes nothing. The ownership flag cannot catch this.
#[tokio::test]
async fn a_turn_ending_after_an_unnoticed_takeover_releases_nothing() {
    let store: Arc<dyn LeaseStore> = Arc::new(InMemoryLeaseStore::new());
    let watch = Arc::new(super::watch::LeaseWatch::default());
    let mine = store.grant_fenced("", "t", 60_000, i64::MAX).await.unwrap();
    let turn = Arc::new(super::super::ExecutorTurn::default());
    watch.watch(
        &store,
        String::new(),
        "t".to_owned(),
        Duration::from_secs(60),
        mine,
        Arc::clone(&turn),
        tokio_util::sync::CancellationToken::new(),
    );
    // The new owner's grant, on another replica.
    let theirs = store.grant_fenced("", "t", 60_000, i64::MAX).await.unwrap();
    assert!(turn.owns_task(), "the old turn has not noticed");
    turn.finished.cancel();
    // The release task has run once the control key's lease is gone.
    store.grant("", "control", 60_000, i64::MAX).await.unwrap();
    let control = Arc::new(super::super::ExecutorTurn::default());
    watch.watch(
        &store,
        String::new(),
        "control".to_owned(),
        Duration::from_secs(60),
        None,
        Arc::clone(&control),
        tokio_util::sync::CancellationToken::new(),
    );
    control.finished.cancel();
    while has_lease(&store, "control").await {
        tokio::task::yield_now().await;
    }
    assert!(
        has_lease(&store, "t").await,
        "the new owner's grant was released"
    );
    assert!(
        store
            .release_fenced("", "t", theirs.unwrap())
            .await
            .unwrap(),
        "and it is still theirs"
    );
}

async fn yield_ticks() {
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
}

/// Dropping a `LeaseWatch` (whether idle on `None` or sleeping on a future
/// deadline) must wake and terminate its detached `check` task immediately
/// instead of leaking the task and its `Arc<dyn LeaseStore>` handle.
#[tokio::test(start_paused = true)]
async fn dropping_lease_watch_terminates_background_check_task() {
    let store: Arc<dyn LeaseStore> = Arc::new(InMemoryLeaseStore::new());

    // Case 1: `check` parked on `None` after its turn finished.
    let watch_empty = Arc::new(super::watch::LeaseWatch::default());
    let wakeup_empty = watch_empty.wakeup_handle();
    let turn1 = Arc::new(super::super::ExecutorTurn::default());
    watch_empty.watch(
        &store,
        String::new(),
        "t-empty".to_owned(),
        Duration::from_secs(60),
        None,
        Arc::clone(&turn1),
        tokio_util::sync::CancellationToken::new(),
    );
    turn1.finished.cancel();
    tokio::time::advance(Duration::from_millis(1_100)).await;
    yield_ticks().await;
    assert!(Arc::strong_count(&wakeup_empty) >= 2);
    drop(watch_empty);
    yield_ticks().await;
    assert_eq!(
        Arc::strong_count(&wakeup_empty),
        1,
        "empty LeaseWatch drop must terminate check task immediately"
    );

    // Case 2: `check` sleeping on `Some(due)` when the watch is dropped.
    let watch_sleeping = Arc::new(super::watch::LeaseWatch::default());
    let wakeup_sleeping = watch_sleeping.wakeup_handle();
    let turn2 = Arc::new(super::super::ExecutorTurn::default());
    watch_sleeping.watch(
        &store,
        String::new(),
        "t-sleep".to_owned(),
        Duration::from_secs(60),
        None,
        Arc::clone(&turn2),
        tokio_util::sync::CancellationToken::new(),
    );
    yield_ticks().await;
    assert!(Arc::strong_count(&wakeup_sleeping) >= 2);
    drop(watch_sleeping);
    yield_ticks().await;
    assert_eq!(
        Arc::strong_count(&wakeup_sleeping),
        1,
        "sleeping LeaseWatch drop must wake and exit check task immediately"
    );
    drop(turn2);
}

/// Finishing many ephemeral leased turns while one anchor turn stays live must
/// compact dead slots out of `WatchState::heap` instead of growing unboundedly.
#[tokio::test(start_paused = true)]
async fn lease_watch_compacts_dead_heap_slots_under_churn() {
    let store: Arc<dyn LeaseStore> = Arc::new(InMemoryLeaseStore::new());
    let watch = Arc::new(super::watch::LeaseWatch::default());
    let anchor = Arc::new(super::super::ExecutorTurn::default());
    watch.watch(
        &store,
        String::new(),
        "anchor".to_owned(),
        Duration::from_secs(60),
        None,
        Arc::clone(&anchor),
        tokio_util::sync::CancellationToken::new(),
    );

    for i in 0..500_usize {
        let turn = Arc::new(super::super::ExecutorTurn::default());
        watch.watch(
            &store,
            String::new(),
            format!("ephemeral-{i}"),
            Duration::from_secs(60),
            None,
            Arc::clone(&turn),
            tokio_util::sync::CancellationToken::new(),
        );
        turn.finished.cancel();
    }
    for _ in 0..64 {
        if watch.heap_len() <= 256 {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(
        watch.heap_len() <= 256,
        "dead heap slots must be compacted (got {})",
        watch.heap_len()
    );
}
