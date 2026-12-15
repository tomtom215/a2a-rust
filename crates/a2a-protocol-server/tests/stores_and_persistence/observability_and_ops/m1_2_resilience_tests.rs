// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Integration tests for M1.2:
//! - F-015: releasing `ContextLock` around `await_claimed_task` and fenced
//!   `Pending(lease_until) -> Committed` idempotency crash recovery.
//! - F-031: SQLite `BEGIN IMMEDIATE` concurrent-writer stress across key-claim,
//!   lease, and audit stores.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use a2a_protocol_extensions::idempotency::IDEMPOTENCY_METADATA_KEY;
use a2a_protocol_server::builder::RequestHandlerBuilder;
use a2a_protocol_server::error::ServerError;
use a2a_protocol_server::executor::AgentExecutor;
use a2a_protocol_server::handler::SendMessageResult;
use a2a_protocol_server::request_context::RequestContext;
use a2a_protocol_server::store::{
    IdempotencyClaim, IdempotencyHolder, InMemoryTaskStore, RequestFingerprint, TaskStore,
};
use a2a_protocol_server::streaming::EventQueueWriter;
use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
use a2a_protocol_types::message::{Message, MessageId, MessageRole, Part};
use a2a_protocol_types::params::{ListTasksParams, MessageSendParams};
use a2a_protocol_types::responses::TaskListResponse;
use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};
use tokio::sync::{Notify, watch};

const KEY_A: &str = "11111111222222223333333344444444";
const KEY_B: &str = "aaaaaaaabbbbbbbbccccccccdddddddd";

struct CountingExecutor(Arc<AtomicUsize>);

impl AgentExecutor for CountingExecutor {
    fn execute<'a>(
        &'a self,
        ctx: &'a RequestContext,
        queue: &'a dyn EventQueueWriter,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            queue
                .write(StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
                    ctx.task_id.clone(),
                    ctx.context_id.clone(),
                    TaskStatus::new(TaskState::Completed),
                )))
                .await
        })
    }
}

fn send_params(context_id: &str, msg_id: &str, key: Option<&str>) -> MessageSendParams {
    let mut message = Message::new(
        MessageId::new(msg_id),
        MessageRole::User,
        vec![Part::text("hello")],
    );
    message.context_id = Some(ContextId::new(context_id));
    if let Some(key) = key {
        message.metadata = Some(serde_json::json!({ IDEMPOTENCY_METADATA_KEY: key }));
    }
    MessageSendParams::new(message)
}

fn task_id_of(res: &SendMessageResult) -> TaskId {
    match res {
        SendMessageResult::Response(a2a_protocol_types::responses::SendMessageResponse::Task(
            task,
        )) => task.id.clone(),
        other => panic!("expected blocking task response, got {other:?}"),
    }
}

/// Pauses `TaskStore::get` on one armed `TaskId` until `gate` opens, signaling
/// `entered` when the paused read starts.
struct GatedGetStore {
    inner: InMemoryTaskStore,
    arm_on_replay: std::sync::atomic::AtomicBool,
    armed: Arc<std::sync::Mutex<Option<TaskId>>>,
    entered: Arc<Notify>,
    gate: watch::Receiver<bool>,
}

impl a2a_protocol_server::store::TaskRepository for GatedGetStore {
    fn save<'a>(
        &'a self,
        task: &'a Task,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        self.inner.save(task)
    }
    fn get<'a>(
        &'a self,
        id: &'a TaskId,
    ) -> Pin<Box<dyn Future<Output = A2aResult<Option<Task>>> + Send + 'a>> {
        let mut slot = self.armed.lock().expect("mutex");
        let should_pause = slot.as_ref().is_some_and(|target| target == id);
        if should_pause {
            *slot = None;
        }
        drop(slot);
        Box::pin(async move {
            if should_pause {
                let mut gate = self.gate.clone();
                self.entered.notify_one();
                let _ = gate.wait_for(|&open| open).await;
            }
            self.inner.get(id).await
        })
    }
    fn list<'a>(
        &'a self,
        params: &'a ListTasksParams,
    ) -> Pin<Box<dyn Future<Output = A2aResult<TaskListResponse>> + Send + 'a>> {
        self.inner.list(params)
    }
    fn insert_if_absent<'a>(
        &'a self,
        task: &'a Task,
    ) -> Pin<Box<dyn Future<Output = A2aResult<bool>> + Send + 'a>> {
        self.inner.insert_if_absent(task)
    }
    fn delete<'a>(
        &'a self,
        id: &'a TaskId,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        self.inner.delete(id)
    }
}

impl a2a_protocol_server::store::IdempotencyStore for GatedGetStore {
    fn binds_request_content(&self) -> bool {
        true
    }
    fn claim_idempotency_key<'a>(
        &'a self,
        key: &'a str,
        message_id: &'a MessageId,
        task_id: &'a TaskId,
    ) -> Pin<Box<dyn Future<Output = A2aResult<IdempotencyClaim>> + Send + 'a>> {
        self.inner.claim_idempotency_key(key, message_id, task_id)
    }
    fn claim_idempotency_key_for<'a>(
        &'a self,
        key: &'a str,
        message_id: &'a MessageId,
        task_id: &'a TaskId,
        fingerprint: &'a RequestFingerprint,
    ) -> Pin<Box<dyn Future<Output = A2aResult<IdempotencyClaim>> + Send + 'a>> {
        let arm = self.arm_on_replay.load(Ordering::Acquire);
        let armed = Arc::clone(&self.armed);
        Box::pin(async move {
            let res = self
                .inner
                .claim_idempotency_key_for(key, message_id, task_id, fingerprint)
                .await?;
            if arm && let IdempotencyClaim::Replay(ref id) = res {
                *armed.lock().expect("mutex") = Some(id.clone());
            }
            Ok(res)
        })
    }
    fn release_idempotency_key<'a>(
        &'a self,
        key: &'a str,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        self.inner.release_idempotency_key(key)
    }
    fn release_idempotency_key_for<'a>(
        &'a self,
        key: &'a str,
        task_id: &'a TaskId,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        self.inner.release_idempotency_key_for(key, task_id)
    }
    fn commit_idempotency_key<'a>(
        &'a self,
        key: &'a str,
        task_id: &'a TaskId,
    ) -> Pin<Box<dyn Future<Output = A2aResult<bool>> + Send + 'a>> {
        self.inner.commit_idempotency_key(key, task_id)
    }
    fn idempotency_holder<'a>(
        &'a self,
        key: &'a str,
    ) -> Pin<Box<dyn Future<Output = A2aResult<Option<IdempotencyHolder>>> + Send + 'a>> {
        self.inner.idempotency_holder(key)
    }
}

impl TaskStore for GatedGetStore {
    fn idempotency_store(&self) -> Option<&dyn a2a_protocol_server::store::IdempotencyStore> {
        Some(self)
    }
}

/// While a replayed send is blocked inside `await_claimed_task`, another send
/// in the exact same `context_id` MUST proceed immediately without blocking on
/// the context lock (F-015).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn context_lock_is_released_during_await_claimed_task() {
    let entered = Arc::new(Notify::new());
    let (gate_tx, gate_rx) = watch::channel(false);
    let store = Arc::new(GatedGetStore {
        inner: InMemoryTaskStore::new(),
        arm_on_replay: std::sync::atomic::AtomicBool::new(false),
        armed: Arc::new(std::sync::Mutex::new(None)),
        entered: Arc::clone(&entered),
        gate: gate_rx,
    });
    let executions = Arc::new(AtomicUsize::new(0));
    let handler = Arc::new(
        RequestHandlerBuilder::new(CountingExecutor(Arc::clone(&executions)))
            .without_agent_card()
            .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>)
            .build()
            .expect("handler builds"),
    );

    let first = handler
        .on_send_message(send_params("ctx-shared", "msg-1", Some(KEY_A)), false, None)
        .await
        .expect("first send succeeds");
    let first_id = task_id_of(&first);

    // Pause `await_claimed_task`'s lookup of `first_id` after `Replay` returns.
    store.arm_on_replay.store(true, Ordering::Release);
    let waiter = entered.notified();
    let h_replay = Arc::clone(&handler);
    let replay_task = tokio::spawn(async move {
        h_replay
            .on_send_message(send_params("ctx-shared", "msg-1", Some(KEY_A)), false, None)
            .await
    });

    tokio::time::timeout(Duration::from_secs(3), waiter)
        .await
        .expect("replay must enter await_claimed_task");

    // Another send in the EXACT SAME context_id MUST complete immediately while
    // `replay_task` is still parked inside `await_claimed_task`.
    let sibling = tokio::time::timeout(
        Duration::from_secs(3),
        handler.on_send_message(send_params("ctx-shared", "msg-2", None), false, None),
    )
    .await
    .expect("sibling send in same context must not block behind await_claimed_task")
    .expect("sibling send succeeds");
    assert_ne!(task_id_of(&sibling), first_id);

    let _ = gate_tx.send(true);
    let replay = tokio::time::timeout(Duration::from_secs(3), replay_task)
        .await
        .expect("replay finishes")
        .expect("replay join")
        .expect("replay succeeds");
    assert_eq!(task_id_of(&replay), first_id);
    assert_eq!(executions.load(Ordering::SeqCst), 2);
    let _ = handler.shutdown().await;
}

/// Before a pending claim's lease expires, a retry sees retryable `Overloaded`
/// (503) rather than permanent `TaskNotFound` (F-015).
async fn verify_pending_crash_returns_overloaded(long_store: Arc<dyn TaskStore>) {
    let msg_id = MessageId::new("msg-crash-1");
    let crashed_task_id = TaskId::new("crashed-before-save");
    let claim = long_store
        .idempotency_store()
        .expect("idempotency")
        .claim_idempotency_key(KEY_A, &msg_id, &crashed_task_id)
        .await
        .expect("initial claim succeeds");
    assert_eq!(claim, IdempotencyClaim::Claimed);
    let holder = long_store
        .idempotency_store()
        .expect("idempotency")
        .idempotency_holder(KEY_A)
        .await
        .expect("holder")
        .expect("pending holder visible");
    assert!(holder.pending, "fresh claim must be pending before commit");

    let exec_long = Arc::new(AtomicUsize::new(0));
    let long_handler = RequestHandlerBuilder::new(CountingExecutor(Arc::clone(&exec_long)))
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&long_store))
        .build()
        .expect("handler builds");
    let pending_err = long_handler
        .on_send_message(
            send_params("ctx-1", "msg-crash-1", Some(KEY_A)),
            false,
            None,
        )
        .await
        .expect_err("unexpired pending crash must fail retryably");
    assert!(
        matches!(pending_err, ServerError::Overloaded(_)),
        "expected retryable Overloaded for unexpired pending claim, got {pending_err:?}"
    );
    assert_eq!(exec_long.load(Ordering::SeqCst), 0);
    let _ = long_handler.shutdown().await;
}

/// After a pending claim's lease expires, a retry atomically reclaims the key,
/// executes once, commits it, and fences out the stale crashed replica (F-015).
async fn verify_expired_pending_recovers_and_fences(short_store: Arc<dyn TaskStore>) {
    let crashed_id = TaskId::new("crashed-short");
    assert_eq!(
        short_store
            .idempotency_store()
            .expect("idempotency")
            .claim_idempotency_key(KEY_B, &MessageId::new("msg-recover"), &crashed_id)
            .await
            .expect("claim"),
        IdempotencyClaim::Claimed
    );

    // Wait strictly past the 60ms pending lease (lease expiry is the subject).
    tokio::time::sleep(Duration::from_millis(90)).await;
    assert_eq!(
        short_store
            .idempotency_store()
            .expect("idempotency")
            .idempotency_holder(KEY_B)
            .await
            .expect("peek"),
        None,
        "expired pending claim must not appear held"
    );

    let exec_short = Arc::new(AtomicUsize::new(0));
    let short_handler = RequestHandlerBuilder::new(CountingExecutor(Arc::clone(&exec_short)))
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&short_store))
        .build()
        .expect("handler builds");

    let recovered = short_handler
        .on_send_message(
            send_params("ctx-2", "msg-recover", Some(KEY_B)),
            false,
            None,
        )
        .await
        .expect("retry after pending lease expiry must reclaim and succeed");
    let winner_id = task_id_of(&recovered);
    assert_ne!(winner_id, crashed_id);
    assert_eq!(exec_short.load(Ordering::SeqCst), 1);

    verify_committed_fencing_and_sweep(
        &short_store,
        &short_handler,
        &exec_short,
        &crashed_id,
        &winner_id,
    )
    .await;
    let _ = short_handler.shutdown().await;
}

async fn verify_committed_fencing_and_sweep(
    store: &Arc<dyn TaskStore>,
    handler: &a2a_protocol_server::handler::RequestHandler,
    exec_count: &Arc<AtomicUsize>,
    crashed_id: &TaskId,
    winner_id: &TaskId,
) {
    let committed_holder = store
        .idempotency_store()
        .expect("idempotency")
        .idempotency_holder(KEY_B)
        .await
        .expect("holder")
        .expect("committed holder present");
    assert!(
        !committed_holder.pending,
        "committed key must not be pending"
    );
    assert_eq!(committed_holder.task_id, *winner_id);

    assert!(
        !store
            .idempotency_store()
            .expect("idempotency")
            .commit_idempotency_key(KEY_B, crashed_id)
            .await
            .expect("stale commit check"),
        "stale replica must be fenced out of committing"
    );
    store
        .idempotency_store()
        .expect("idempotency")
        .release_idempotency_key_for(KEY_B, crashed_id)
        .await
        .expect("fenced release");
    assert_eq!(
        store
            .idempotency_store()
            .expect("idempotency")
            .idempotency_holder(KEY_B)
            .await
            .expect("holder")
            .map(|h| h.task_id),
        Some(winner_id.clone()),
        "stale fenced release must not remove the committed winner's key"
    );

    let replay = handler
        .on_send_message(
            send_params("ctx-2", "msg-recover", Some(KEY_B)),
            false,
            None,
        )
        .await
        .expect("committed replay succeeds");
    assert_eq!(task_id_of(&replay), *winner_id);
    assert_eq!(exec_count.load(Ordering::SeqCst), 1);

    // Counter-test: once committed, deleting the task (retention sweep) still
    // returns TaskNotFound rather than re-executing.
    store.delete(winner_id).await.expect("delete");
    let swept = handler
        .on_send_message(
            send_params("ctx-2", "msg-recover", Some(KEY_B)),
            false,
            None,
        )
        .await
        .expect_err("swept committed task must report TaskNotFound");
    assert!(
        matches!(swept, ServerError::TaskNotFound(ref id) if id == winner_id),
        "expected TaskNotFound({winner_id}), got {swept:?}"
    );
    assert_eq!(exec_count.load(Ordering::SeqCst), 1);
}

async fn verify_crash_recovery_contract(
    short_store: Arc<dyn TaskStore>,
    long_store: Arc<dyn TaskStore>,
) {
    verify_pending_crash_returns_overloaded(long_store).await;
    verify_expired_pending_recovers_and_fences(short_store).await;
}

#[tokio::test]
async fn crash_between_key_claim_and_task_save_recovers_in_memory() {
    let short = Arc::new(
        InMemoryTaskStore::new().with_idempotency_pending_lease(Duration::from_millis(60)),
    );
    let long =
        Arc::new(InMemoryTaskStore::new().with_idempotency_pending_lease(Duration::from_secs(30)));
    verify_crash_recovery_contract(short, long).await;
}

#[cfg(feature = "sqlite")]
struct TempSqliteDb(std::path::PathBuf);

#[cfg(feature = "sqlite")]
impl TempSqliteDb {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "a2a-m1-2-{tag}-{}-{}.db",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        Self(path)
    }
    fn url(&self) -> String {
        format!("sqlite://{}?mode=rwc", self.0.display())
    }
}

#[cfg(feature = "sqlite")]
impl Drop for TempSqliteDb {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn crash_between_key_claim_and_task_save_recovers_on_sqlite_and_tenant_sqlite() {
    use a2a_protocol_server::store::SqliteTaskStore;

    let db_short = TempSqliteDb::new("idem-short");
    let db_long = TempSqliteDb::new("idem-long");
    let short = Arc::new(
        SqliteTaskStore::new(&db_short.url())
            .await
            .expect("sqlite short")
            .with_idempotency_pending_lease(Duration::from_millis(60)),
    );
    let long = Arc::new(
        SqliteTaskStore::new(&db_long.url())
            .await
            .expect("sqlite long")
            .with_idempotency_pending_lease(Duration::from_secs(30)),
    );
    verify_crash_recovery_contract(short, long).await;

    let db_t_short = TempSqliteDb::new("tidem-short");
    let db_t_long = TempSqliteDb::new("tidem-long");
    let t_short = Arc::new(
        SqliteTaskStore::new(&db_t_short.url())
            .await
            .expect("tenant sqlite short")
            .with_idempotency_pending_lease(Duration::from_millis(60)),
    );
    let t_long = Arc::new(
        SqliteTaskStore::new(&db_t_long.url())
            .await
            .expect("tenant sqlite long")
            .with_idempotency_pending_lease(Duration::from_secs(30)),
    );
    verify_crash_recovery_contract(t_short, t_long).await;
}
