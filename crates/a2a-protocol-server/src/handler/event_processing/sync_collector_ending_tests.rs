// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! How a blocking send's endings are logged and announced (ENG-07's
//! lifecycle trace, 2026-11-29), on the path the send takes
//! (`collect_then_follow`) where it matters.
//!
//! D2: a terminal event the store refuses, because another writer (a
//! `CancelTask` taken on another replica) stored the task's ending first.
//!
//! The background processor logs a terminal event after the store rules on
//! it, and on a refusal logs and announces the stored verdict at the refused
//! event's position (`Processor::supersede`). Until 2026-11-29 the blocking
//! path logged every event before the store ruled: the refused `completed`
//! was in the log and the audit chain, the stored `canceled` was neither
//! logged nor sent to a webhook, and nothing repaired it.

use crate::store::TaskRepository as _;
use std::sync::Arc;
use std::time::Duration;

use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
use a2a_protocol_types::push::TaskPushNotificationConfig;
use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};
use tokio::sync::mpsc;

use crate::agent_executor;
use crate::builder::RequestHandlerBuilder;
use crate::handler::event_processing::background::reserve_testing::{Seen, Sender};
use crate::push::outbox::{InMemoryPushOutbox, PushOutbox};
use crate::store::{InMemoryTaskStore, TaskStore};
use crate::streaming::EventQueueWriter;
use crate::streaming::event_queue::{
    DEFAULT_MAX_EVENT_SIZE, DEFAULT_QUEUE_CAPACITY, DEFAULT_WRITE_TIMEOUT,
    new_in_memory_queue_with_shared_persistence,
};

struct Idle;
agent_executor!(Idle, |_ctx, _queue| async { Ok(()) });

fn status(state: TaskState) -> StreamResponse {
    StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
        TaskId::new("t"),
        ContextId::new("c"),
        TaskStatus::new(state),
    ))
}

/// A blocking request on `handler` over `reader`, as the send path runs it:
/// from the task as the send saved it (`working`), so that an ending another
/// writer stores afterwards is a race the request loses, not its start.
async fn follow(
    handler: &crate::handler::RequestHandler,
    reader: super::CollectedEvents,
) -> crate::error::ServerResult<super::Collected> {
    let mut executor = crate::handler::event_processing::watched::WatchedExecutor::Spawned(Some(
        tokio::spawn(async {}),
    ));
    let (answer, answered) = tokio::sync::oneshot::channel();
    handler
        .sync_collector()
        .collect_then_follow(
            reader,
            TaskId::new("t"),
            Some(Task::new(
                "t",
                ContextId::new("c"),
                TaskStatus::new(TaskState::Working),
            )),
            &mut executor,
            answer,
        )
        .await;
    answered.await.expect("answered")
}

/// The state the store holds for `t`.
async fn stored_state(store: &dyn TaskStore) -> TaskState {
    store
        .get(&TaskId::new("t"))
        .await
        .unwrap()
        .unwrap()
        .status
        .state
}

/// The positions of `t`'s log, in order.
async fn positions(store: &dyn TaskStore) -> Vec<u64> {
    let log = store
        .event_log()
        .expect("event log")
        .read_events(&TaskId::new("t"), 0, 100)
        .await
        .unwrap();
    log.iter().map(|recorded| recorded.seq).collect()
}

/// The states of the status updates in the task's log, in order.
async fn logged(store: &dyn TaskStore) -> Vec<TaskState> {
    store
        .event_log()
        .expect("event log")
        .read_events(&TaskId::new("t"), 0, 100)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|recorded| match recorded.event {
            StreamResponse::StatusUpdate(u) => Some(u.status.state),
            _ => None,
        })
        .collect()
}

/// A handler over `store`, holding a `working` task `t` subscribed to one
/// webhook, delivering through `sender`, with an in-memory outbox when
/// `outbox` is given.
async fn subscribed(
    store: Arc<dyn TaskStore>,
    sender: impl crate::push::PushSender + 'static,
    outbox: Option<Arc<dyn PushOutbox>>,
) -> Arc<crate::handler::RequestHandler> {
    store
        .save(&Task::new(
            "t",
            ContextId::new("c"),
            TaskStatus::new(TaskState::Working),
        ))
        .await
        .unwrap();
    let builder = RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_task_store_arc(store)
        .with_push_sender(sender);
    let builder = match outbox {
        Some(outbox) => builder.with_push_outbox(outbox),
        None => builder,
    };
    let handler = Arc::new(builder.build().unwrap());
    handler
        .push_config_store
        .set(TaskPushNotificationConfig::new("t", "https://example.com/hook").with_id("cfg"))
        .await
        .unwrap();
    handler
}

/// Another replica's `CancelTask` stores the ending.
async fn canceled_elsewhere(store: &dyn TaskStore) {
    let mut canceled = store.get(&TaskId::new("t")).await.unwrap().unwrap();
    canceled.status = TaskStatus::new(TaskState::Canceled);
    store.save_status_delta(&canceled).await.unwrap();
}

/// A blocking send's queue holding `events`, closed.
async fn queued(events: Vec<StreamResponse>) -> super::CollectedEvents {
    let (writer, _broadcast, reader) = new_in_memory_queue_with_shared_persistence(
        DEFAULT_QUEUE_CAPACITY,
        DEFAULT_MAX_EVENT_SIZE,
        DEFAULT_WRITE_TIMEOUT,
    );
    let writer = writer.collected();
    for event in events {
        writer.write(event).await.unwrap();
    }
    drop(writer);
    reader
}

#[tokio::test(start_paused = true)]
async fn a_refused_ending_is_replaced_in_the_log_and_the_webhook_hears_the_stored_one() {
    for outboxed in [true, false] {
        let store = Arc::new(InMemoryTaskStore::new());
        let (tx, mut seen) = mpsc::unbounded_channel();
        let outbox = outboxed.then(|| Arc::new(InMemoryPushOutbox::new()) as Arc<dyn PushOutbox>);
        let handler = subscribed(
            Arc::clone(&store) as Arc<dyn TaskStore>,
            Sender::new("a", tx),
            outbox,
        )
        .await;
        canceled_elsewhere(&*store).await;

        // This replica's executor ends the task `completed`.
        let reader = queued(vec![status(TaskState::Completed)]).await;
        let answered = follow(&handler, reader)
            .await
            .expect("answered with the stored task");
        assert_eq!(
            answered.task.status.state,
            TaskState::Canceled,
            "outbox {outboxed}"
        );

        assert_eq!(stored_state(&*store).await, TaskState::Canceled);
        assert_eq!(
            logged(&*store).await,
            [TaskState::Canceled],
            "outbox {outboxed}: the log ends as the store does, and holds no refused ending"
        );
        assert_eq!(
            positions(&*store).await,
            [1],
            "outbox {outboxed}: in the refused event's place"
        );
        let heard = tokio::time::timeout(Duration::from_secs(60), seen.recv())
            .await
            .unwrap_or_else(|_| panic!("outbox {outboxed}: the webhook was never told"))
            .unwrap();
        assert_eq!(
            heard,
            Seen {
                replica: "a",
                state: Some(TaskState::Canceled)
            },
            "outbox {outboxed}"
        );
        tokio::time::sleep(Duration::from_secs(30)).await;
        assert!(seen.try_recv().is_err(), "outbox {outboxed}: told once");
    }
}

/// D11: an error in the stream fails the task, and that ending is logged and
/// announced like any other, with the events before it. Until 2026-11-29 the
/// store said `failed` while the log and the webhooks never heard it, and the
/// request's buffered deliveries of the events before it were dropped.
#[tokio::test(start_paused = true)]
async fn an_error_in_the_stream_is_an_ending_logged_and_announced() {
    let store = Arc::new(InMemoryTaskStore::new());
    let (tx, mut seen) = mpsc::unbounded_channel();
    let handler = subscribed(
        Arc::clone(&store) as Arc<dyn TaskStore>,
        Sender::new("a", tx),
        None,
    )
    .await;
    let (events, reader) = tokio::sync::mpsc::channel(8);
    events
        .send(Arc::new(Ok(crate::streaming::StreamEvent::at(
            1,
            status(TaskState::Working),
        ))))
        .await
        .unwrap();
    events
        .send(Arc::new(Err(
            a2a_protocol_types::error::A2aError::internal("boom"),
        )))
        .await
        .unwrap();
    drop(events);
    let mut executor = crate::handler::event_processing::watched::WatchedExecutor::Spawned(Some(
        tokio::spawn(async {}),
    ));
    let (answer, answered) = tokio::sync::oneshot::channel();
    handler
        .sync_collector()
        .collect_then_follow(reader, TaskId::new("t"), None, &mut executor, answer)
        .await;
    assert!(
        answered.await.expect("answered").is_err(),
        "the request fails"
    );

    assert_eq!(stored_state(&*store).await, TaskState::Failed);
    assert_eq!(
        logged(&*store).await,
        [TaskState::Working, TaskState::Failed]
    );
    for state in [TaskState::Working, TaskState::Failed] {
        let heard = tokio::time::timeout(Duration::from_secs(60), seen.recv())
            .await
            .unwrap_or_else(|_| panic!("the webhook never heard {state:?}"))
            .unwrap();
        assert_eq!(
            heard,
            Seen {
                replica: "a",
                state: Some(state)
            }
        );
    }
}

type F<'a, T> = std::pin::Pin<
    Box<dyn std::future::Future<Output = a2a_protocol_types::error::A2aResult<T>> + Send + 'a>,
>;

/// The in-memory store, noting how many rows the outbox holds each time a
/// terminal status is appended to a task's log.
struct Ordered {
    inner: InMemoryTaskStore,
    outbox: Arc<InMemoryPushOutbox>,
    rows_at_ending: std::sync::Mutex<Vec<usize>>,
}

impl crate::store::TaskRepository for Ordered {
    fn save<'a>(&'a self, t: &'a Task) -> F<'a, ()> {
        self.inner.save(t)
    }
    fn save_status_delta<'a>(&'a self, t: &'a Task) -> F<'a, ()> {
        self.inner.save_status_delta(t)
    }
    fn try_save_status_delta<'a>(&'a self, t: &'a Task) -> F<'a, bool> {
        self.inner.try_save_status_delta(t)
    }
    fn get<'a>(&'a self, id: &'a TaskId) -> F<'a, Option<Task>> {
        self.inner.get(id)
    }
    fn get_with_position<'a>(&'a self, id: &'a TaskId) -> F<'a, Option<(Task, Option<u64>)>> {
        self.inner.get_with_position(id)
    }
    fn list<'a>(
        &'a self,
        p: &'a a2a_protocol_types::params::ListTasksParams,
    ) -> F<'a, a2a_protocol_types::responses::TaskListResponse> {
        self.inner.list(p)
    }
    fn insert_if_absent<'a>(&'a self, t: &'a Task) -> F<'a, bool> {
        self.inner.insert_if_absent(t)
    }
    fn delete<'a>(&'a self, id: &'a TaskId) -> F<'a, ()> {
        self.inner.delete(id)
    }
}

impl crate::store::EventLog for Ordered {
    fn append_event<'a>(&'a self, id: &'a TaskId, seq: u64, e: &'a StreamResponse) -> F<'a, ()> {
        Box::pin(async move {
            if crate::streaming::event_queue::carries_terminal_state(e) {
                let rows = self.outbox.pending().await.unwrap();
                self.rows_at_ending.lock().unwrap().push(rows);
            }
            self.inner.append_event(id, seq, e).await
        })
    }
    fn last_event_seq<'a>(&'a self, id: &'a TaskId) -> F<'a, u64> {
        self.inner.last_event_seq(id)
    }
    fn read_events<'a>(
        &'a self,
        id: &'a TaskId,
        after: u64,
        limit: usize,
    ) -> F<'a, Vec<crate::store::RecordedEvent>> {
        self.inner.read_events(id, after, limit)
    }
    fn earliest_event_seq<'a>(&'a self, id: &'a TaskId) -> F<'a, Option<u64>> {
        self.inner.earliest_event_seq(id)
    }
    fn trim_event_log<'a>(&'a self, id: &'a TaskId, below: u64) -> F<'a, u64> {
        self.inner.trim_event_log(id, below)
    }
}

impl TaskStore for Ordered {
    fn event_log(&self) -> Option<&dyn crate::store::EventLog> {
        Some(self)
    }
}

/// D3: an ending the blocking path logs is recorded in the outbox first, as
/// every other path records one (`announce_ending`, `Processor::announce`):
/// a replica that dies between the two then leaves a log without the ending,
/// which the reaper finishes, not a log that has it and webhooks that were
/// never told. Here, the ending another writer stored, found at close-out.
/// Until 2026-11-29 the row was written after the log, by the request's lane.
#[tokio::test(start_paused = true)]
async fn an_ending_is_in_the_outbox_before_it_is_in_the_log() {
    let outbox = Arc::new(InMemoryPushOutbox::new());
    let store = Arc::new(Ordered {
        inner: InMemoryTaskStore::new(),
        outbox: Arc::clone(&outbox),
        rows_at_ending: std::sync::Mutex::new(Vec::new()),
    });
    // A sender that never answers: a row stays in the outbox once recorded.
    let handler = subscribed(
        Arc::clone(&store) as Arc<dyn TaskStore>,
        Hangs,
        Some(Arc::clone(&outbox) as Arc<dyn PushOutbox>),
    )
    .await;
    canceled_elsewhere(&*store).await;

    // The executor stopped on its token and wrote nothing.
    let (events, reader) = tokio::sync::mpsc::channel(8);
    drop(events);
    let answered = follow(&handler, reader).await.expect("answered");
    assert_eq!(answered.task.status.state, TaskState::Canceled);
    let rows = store.rows_at_ending.lock().unwrap().clone();
    assert_eq!(rows.len(), 1, "the ending was logged once: {rows:?}");
    assert!(
        rows[0] >= 1,
        "the outbox had the ending's row before the log did: {rows:?}"
    );
}

/// A push sender whose deliveries never answer.
struct Hangs;

impl crate::push::PushSender for Hangs {
    fn send<'a>(
        &'a self,
        _url: &'a str,
        _event: &'a StreamResponse,
        _config: &'a TaskPushNotificationConfig,
    ) -> F<'a, ()> {
        Box::pin(std::future::pending())
    }
    fn allows_private_urls(&self) -> bool {
        true
    }
}

/// D1: an event the task cannot move to (back to `submitted`) fails the task
/// on the blocking path as on the streaming one (`fail_invalid_transition`),
/// and the ending is logged and announced; the request still answers the
/// error. Until 2026-11-29 the blocking path stored nothing and the task
/// stayed `working`, with nothing left to end it but a reaper.
#[tokio::test(start_paused = true)]
async fn an_invalid_transition_fails_the_task_as_the_streaming_path_does() {
    let store = Arc::new(InMemoryTaskStore::new());
    let (tx, mut seen) = mpsc::unbounded_channel();
    let handler = subscribed(
        Arc::clone(&store) as Arc<dyn TaskStore>,
        Sender::new("a", tx),
        None,
    )
    .await;
    let reader = queued(vec![status(TaskState::Submitted)]).await;
    let answered = follow(&handler, reader).await;
    assert!(
        matches!(
            answered,
            Err(crate::error::ServerError::InvalidStateTransition { .. })
        ),
        "{answered:?}"
    );
    assert_eq!(stored_state(&*store).await, TaskState::Failed);
    // The refused event is in the log as the agent wrote it, as on the
    // streaming path, which logs a non-terminal event before the ruling.
    assert_eq!(
        logged(&*store).await,
        [TaskState::Submitted, TaskState::Failed]
    );
    let heard = tokio::time::timeout(Duration::from_secs(60), seen.recv())
        .await
        .expect("the webhook was told")
        .unwrap();
    assert_eq!(
        heard,
        Seen {
            replica: "a",
            state: Some(TaskState::Failed)
        }
    );
}

/// Store wrapper whose `save` and `save_status_delta` fail once `fail_writes`
/// is armed (non-retryable internal error), while `insert_if_absent` and `get`
/// continue to work against the backing `InMemoryTaskStore`.
struct FailingSaveStore {
    inner: InMemoryTaskStore,
    fail_writes: Arc<std::sync::atomic::AtomicBool>,
    claims: Option<Arc<crate::store::InMemoryTurnClaims>>,
}

impl crate::store::TaskRepository for FailingSaveStore {
    fn turn_claims(&self) -> Option<Arc<dyn crate::store::TurnClaimStore>> {
        self.claims
            .as_ref()
            .map(|c| Arc::clone(c) as Arc<dyn crate::store::TurnClaimStore>)
    }
    fn save<'a>(&'a self, task: &'a Task) -> F<'a, ()> {
        let fail = self.fail_writes.load(std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move {
            if fail {
                return Err(a2a_protocol_types::error::A2aError::internal(
                    "simulated save failure",
                ));
            }
            self.inner.save(task).await
        })
    }

    fn save_status_delta<'a>(&'a self, task: &'a Task) -> F<'a, ()> {
        let fail = self.fail_writes.load(std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move {
            if fail {
                return Err(a2a_protocol_types::error::A2aError::internal(
                    "simulated status delta failure",
                ));
            }
            self.inner.save_status_delta(task).await
        })
    }

    fn get<'a>(&'a self, id: &'a TaskId) -> F<'a, Option<Task>> {
        self.inner.get(id)
    }

    fn list<'a>(
        &'a self,
        params: &'a a2a_protocol_types::params::ListTasksParams,
    ) -> F<'a, a2a_protocol_types::responses::TaskListResponse> {
        self.inner.list(params)
    }

    fn insert_if_absent<'a>(&'a self, task: &'a Task) -> F<'a, bool> {
        self.inner.insert_if_absent(task)
    }

    fn delete<'a>(&'a self, id: &'a TaskId) -> F<'a, ()> {
        self.inner.delete(id)
    }
}

impl TaskStore for FailingSaveStore {}

struct PanickingExecutor {
    fail_writes: Arc<std::sync::atomic::AtomicBool>,
}

impl crate::executor::AgentExecutor for PanickingExecutor {
    fn execute<'a>(
        &'a self,
        _ctx: &'a crate::request_context::RequestContext,
        _queue: &'a dyn EventQueueWriter,
    ) -> F<'a, ()> {
        let fail_writes = Arc::clone(&self.fail_writes);
        Box::pin(async move {
            fail_writes.store(true, std::sync::atomic::Ordering::SeqCst);
            panic!("simulated executor panic");
        })
    }
}

struct FailingExecutor {
    fail_writes: Arc<std::sync::atomic::AtomicBool>,
}

impl crate::executor::AgentExecutor for FailingExecutor {
    fn execute<'a>(
        &'a self,
        _ctx: &'a crate::request_context::RequestContext,
        _queue: &'a dyn EventQueueWriter,
    ) -> F<'a, ()> {
        let fail_writes = Arc::clone(&self.fail_writes);
        Box::pin(async move {
            fail_writes.store(true, std::sync::atomic::Ordering::SeqCst);
            Err(a2a_protocol_types::error::A2aError::internal(
                "simulated executor error",
            ))
        })
    }
}

/// Blocking `SendMessage` where the executor panics AND persisting the failed
/// state returns a store error must note that the ending is owed so the turn
/// claim is kept for the reaper rather than silently released.
#[tokio::test]
async fn executor_panic_with_store_save_failure_notes_ending_owed_and_keeps_claim() {
    use crate::store::{InMemoryTurnClaims, TurnClaimStore};

    let fail_writes = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let store = Arc::new(FailingSaveStore {
        inner: InMemoryTaskStore::new(),
        fail_writes: Arc::clone(&fail_writes),
        claims: None,
    });

    // 1. Direct unit check on SyncCollector::collect_then_follow under owing_ending.
    store
        .inner
        .save(&Task::new(
            "t",
            ContextId::new("c"),
            TaskStatus::new(TaskState::Working),
        ))
        .await
        .unwrap();
    let handler = RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>)
        .build()
        .unwrap();
    fail_writes.store(true, std::sync::atomic::Ordering::SeqCst);
    let (_tx, reader) = tokio::sync::mpsc::channel(8);
    let mut panicked_exec = crate::handler::event_processing::watched::WatchedExecutor::Spawned(
        Some(tokio::spawn(async {
            panic!("direct panic");
        })),
    );
    let (answer, answered) = tokio::sync::oneshot::channel();
    let ((), owed) =
        super::super::owing_ending(Box::pin(handler.sync_collector().collect_then_follow(
            reader,
            TaskId::new("t"),
            Some(Task::new(
                "t",
                ContextId::new("c"),
                TaskStatus::new(TaskState::Working),
            )),
            &mut panicked_exec,
            answer,
        )))
        .await;
    assert!(answered.await.expect("answered").is_err());
    assert!(
        owed,
        "store save failure after executor panic must call note_ending_owed()"
    );

    // 2. End-to-end blocking SendMessage check: turn claim must NOT be released.
    let e2e_fail = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let claims = Arc::new(InMemoryTurnClaims::new());
    let e2e_store = Arc::new(FailingSaveStore {
        inner: InMemoryTaskStore::new(),
        fail_writes: Arc::clone(&e2e_fail),
        claims: Some(Arc::clone(&claims)),
    });
    let e2e_handler = RequestHandlerBuilder::new(PanickingExecutor {
        fail_writes: Arc::clone(&e2e_fail),
    })
    .without_agent_card()
    .with_task_store_arc(Arc::clone(&e2e_store) as Arc<dyn TaskStore>)
    .build()
    .unwrap();

    let params = a2a_protocol_types::params::MessageSendParams::new(
        a2a_protocol_types::message::Message::user_text("m-panic", "go"),
    );
    let res = e2e_handler.on_send_message(params, false, None).await;
    assert!(
        res.is_err(),
        "store save failure must return Err, got {res:?}"
    );
    // Give any fire-and-forget drop release task a chance to run.
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    let tasks = e2e_store
        .inner
        .list(&a2a_protocol_types::params::ListTasksParams::default())
        .await
        .unwrap();
    assert_eq!(tasks.tasks.len(), 1);
    let task_id = tasks.tasks[0].id.as_ref();
    let stolen = claims
        .claim(
            "",
            task_id,
            "other-replica",
            "other-tok",
            Duration::from_secs(30),
        )
        .await
        .unwrap();
    assert!(
        !stolen,
        "turn claim must remain held for the reaper when panic failed-state save fails"
    );
}

/// Blocking `SendMessage` where the executor returns `Err` AND persisting the
/// failed status returns a store error must note that the ending is owed so
/// the turn claim is kept for the reaper rather than silently released.
#[tokio::test]
async fn executor_error_with_store_save_failure_notes_ending_owed_and_keeps_claim() {
    use crate::store::{InMemoryTurnClaims, TurnClaimStore};

    let fail_writes = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let store = Arc::new(FailingSaveStore {
        inner: InMemoryTaskStore::new(),
        fail_writes: Arc::clone(&fail_writes),
        claims: None,
    });

    // 1. Direct unit check on SyncCollector::collect_then_follow under owing_ending.
    store
        .inner
        .save(&Task::new(
            "t",
            ContextId::new("c"),
            TaskStatus::new(TaskState::Working),
        ))
        .await
        .unwrap();
    let handler = RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>)
        .build()
        .unwrap();
    fail_writes.store(true, std::sync::atomic::Ordering::SeqCst);
    let (tx, reader) = tokio::sync::mpsc::channel(8);
    tx.send(Arc::new(Err(
        a2a_protocol_types::error::A2aError::internal("executor boom"),
    )))
    .await
    .unwrap();
    drop(tx);
    let mut exec = crate::handler::event_processing::watched::WatchedExecutor::Spawned(Some(
        tokio::spawn(async {}),
    ));
    let (answer, answered) = tokio::sync::oneshot::channel();
    let ((), owed) =
        super::super::owing_ending(Box::pin(handler.sync_collector().collect_then_follow(
            reader,
            TaskId::new("t"),
            Some(Task::new(
                "t",
                ContextId::new("c"),
                TaskStatus::new(TaskState::Working),
            )),
            &mut exec,
            answer,
        )))
        .await;
    assert!(answered.await.expect("answered").is_err());
    assert!(
        owed,
        "store save failure after executor Err must call note_ending_owed()"
    );

    // 2. End-to-end blocking SendMessage check: turn claim must NOT be released.
    let e2e_fail = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let claims = Arc::new(InMemoryTurnClaims::new());
    let e2e_store = Arc::new(FailingSaveStore {
        inner: InMemoryTaskStore::new(),
        fail_writes: Arc::clone(&e2e_fail),
        claims: Some(Arc::clone(&claims)),
    });
    let e2e_handler = RequestHandlerBuilder::new(FailingExecutor {
        fail_writes: Arc::clone(&e2e_fail),
    })
    .without_agent_card()
    .with_task_store_arc(Arc::clone(&e2e_store) as Arc<dyn TaskStore>)
    .build()
    .unwrap();

    let params = a2a_protocol_types::params::MessageSendParams::new(
        a2a_protocol_types::message::Message::user_text("m-err", "go"),
    );
    let res = e2e_handler.on_send_message(params, false, None).await;
    assert!(
        res.is_err(),
        "store save failure must return Err, got {res:?}"
    );
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    let tasks = e2e_store
        .inner
        .list(&a2a_protocol_types::params::ListTasksParams::default())
        .await
        .unwrap();
    assert_eq!(tasks.tasks.len(), 1);
    let task_id = tasks.tasks[0].id.as_ref();
    let stolen = claims
        .claim(
            "",
            task_id,
            "other-replica",
            "other-tok",
            Duration::from_secs(30),
        )
        .await
        .unwrap();
    assert!(
        !stolen,
        "turn claim must remain held for the reaper when executor-Err failed-state save fails"
    );
}

/// When another writer already stored a terminal state (`TerminalStateConflict`)
/// before the executor panicked or returned `Err`, the stored ending supersedes
/// the failure and `note_ending_owed()` is NOT spuriously set.
#[tokio::test]
async fn superseded_panic_or_error_does_not_spuriously_note_ending_owed() {
    let store = Arc::new(InMemoryTaskStore::new());
    store
        .save(&Task::new(
            "t",
            ContextId::new("c"),
            TaskStatus::new(TaskState::Working),
        ))
        .await
        .unwrap();
    canceled_elsewhere(&*store).await;

    let handler = RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>)
        .build()
        .unwrap();

    // 1. Panic superseded by Canceled.
    let (_tx, reader) = tokio::sync::mpsc::channel(8);
    let mut panicked = crate::handler::event_processing::watched::WatchedExecutor::Spawned(Some(
        tokio::spawn(async {
            panic!("superseded panic");
        }),
    ));
    let (answer, answered) = tokio::sync::oneshot::channel();
    let ((), owed) =
        super::super::owing_ending(Box::pin(handler.sync_collector().collect_then_follow(
            reader,
            TaskId::new("t"),
            Some(Task::new(
                "t",
                ContextId::new("c"),
                TaskStatus::new(TaskState::Working),
            )),
            &mut panicked,
            answer,
        )))
        .await;
    assert_eq!(
        answered.await.unwrap().unwrap().task.status.state,
        TaskState::Canceled
    );
    assert!(!owed, "superseded panic must not leave ending owed");

    // 2. Executor Err superseded by Canceled.
    let (tx, reader) = tokio::sync::mpsc::channel(8);
    tx.send(Arc::new(Err(
        a2a_protocol_types::error::A2aError::internal("superseded err"),
    )))
    .await
    .unwrap();
    drop(tx);
    let mut done = crate::handler::event_processing::watched::WatchedExecutor::Spawned(Some(
        tokio::spawn(async {}),
    ));
    let (answer, answered) = tokio::sync::oneshot::channel();
    let ((), owed) =
        super::super::owing_ending(Box::pin(handler.sync_collector().collect_then_follow(
            reader,
            TaskId::new("t"),
            Some(Task::new(
                "t",
                ContextId::new("c"),
                TaskStatus::new(TaskState::Working),
            )),
            &mut done,
            answer,
        )))
        .await;
    assert_eq!(
        answered.await.unwrap().unwrap().task.status.state,
        TaskState::Canceled
    );
    assert!(!owed, "superseded executor Err must not leave ending owed");
}
