// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What a blocking send does when the store did not take one of its writes
//! (register X-10), as the background processor does (`outage_stops_tests`):
//! an update the store does not hold fails the task, a blip shorter than the
//! budget is ridden out, and an ending whose deliveries no outbox durably took
//! is left owed rather than logged.

use crate::store::TaskRepository as _;
use std::sync::Arc;
use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;

use a2a_protocol_types::artifact::{Artifact, ArtifactId};
use a2a_protocol_types::error::A2aError;
use a2a_protocol_types::events::{StreamResponse, TaskArtifactUpdateEvent, TaskStatusUpdateEvent};
use a2a_protocol_types::message::Part;
use a2a_protocol_types::push::TaskPushNotificationConfig;
use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};

use crate::agent_executor;
use crate::builder::RequestHandlerBuilder;
use crate::handler::event_processing::background::reserve_testing::{Flaky, Stopping};
use crate::handler::event_processing::end_status::NOT_STORED;
use crate::handler::event_processing::owing_ending;
use crate::push::outbox::{InMemoryPushOutbox, PushOutbox};
use crate::store::{EventLog, TaskStore};
use crate::streaming::StreamEvent;

struct Idle;
agent_executor!(Idle, |_ctx, _queue| async { Ok(()) });

/// Discards every delivery: these cases look at the store and the log.
struct Nowhere;

impl crate::push::PushSender for Nowhere {
    fn send<'a>(
        &'a self,
        _url: &'a str,
        _event: &'a StreamResponse,
        _config: &'a TaskPushNotificationConfig,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = a2a_protocol_types::error::A2aResult<()>> + Send + 'a>,
    > {
        Box::pin(async { Ok(()) })
    }
}

fn status(state: TaskState) -> StreamResponse {
    StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
        TaskId::new("t"),
        ContextId::new("c"),
        TaskStatus::new(state),
    ))
}

fn artifact() -> StreamResponse {
    StreamResponse::ArtifactUpdate(
        TaskArtifactUpdateEvent::new(
            TaskId::new("t"),
            ContextId::new("c"),
            Artifact::new(ArtifactId::new("a"), vec![Part::text("x")]),
        )
        .with_last_chunk(true),
    )
}

/// Whether `task` holds an artifact.
fn has_artifact(task: &Task) -> bool {
    task.artifacts.as_ref().is_some_and(|a| !a.is_empty())
}

/// A handler over `store` holding a `working` task `t` with one webhook, its
/// deliveries through `outbox`.
async fn handler(
    store: Arc<dyn TaskStore>,
    outbox: Arc<dyn PushOutbox>,
) -> crate::handler::RequestHandler {
    store
        .save(&Task::new(
            "t",
            ContextId::new("c"),
            TaskStatus::new(TaskState::Working),
        ))
        .await
        .unwrap();
    let handler = RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_task_store_arc(store)
        .with_push_sender(Nowhere)
        .with_push_outbox(outbox)
        .build()
        .unwrap();
    handler
        .push_config_store
        .set(TaskPushNotificationConfig::new("t", "https://example.com/hook").with_id("cfg"))
        .await
        .unwrap();
    handler
}

/// Runs a blocking send over `events` (positions 1, 2, ...) and returns its
/// answer and whether it left the task's ending owed.
async fn send(
    handler: &crate::handler::RequestHandler,
    events: Vec<StreamResponse>,
) -> (crate::error::ServerResult<super::Collected>, bool) {
    let (tx, reader) = tokio::sync::mpsc::channel(8);
    for (i, event) in events.into_iter().enumerate() {
        tx.send(Arc::new(Ok(StreamEvent::at(i as u64 + 1, event))))
            .await
            .unwrap();
    }
    drop(tx);
    let mut executor = crate::handler::event_processing::watched::WatchedExecutor::Spawned(Some(
        tokio::spawn(async {}),
    ));
    let (answer, answered) = tokio::sync::oneshot::channel();
    let ((), owed) = owing_ending(Box::pin(handler.sync_collector().collect_then_follow(
        reader,
        TaskId::new("t"),
        Some(Task::new(
            "t",
            ContextId::new("c"),
            TaskStatus::new(TaskState::Working),
        )),
        &mut executor,
        answer,
    )))
    .await;
    (answered.await.expect("answered"), owed)
}

async fn stored(store: &Stopping) -> Task {
    store.inner.get(&TaskId::new("t")).await.unwrap().unwrap()
}

/// An update the store refused fails the task: the request is answered with
/// the error, and the store says why the task stopped, rather than holding it
/// `working` with nothing left to end it (until 2026-12-03).
#[tokio::test(start_paused = true)]
async fn a_lost_update_fails_the_task() {
    let store = Stopping::new();
    let handler = handler(
        Arc::clone(&store) as Arc<dyn TaskStore>,
        Arc::new(InMemoryPushOutbox::new()),
    )
    .await;
    store.fail_writes(has_artifact, false, Some(1));

    let (answer, owed) = send(&handler, vec![artifact(), status(TaskState::Completed)]).await;

    assert!(answer.is_err(), "the request fails");
    let task = stored(&store).await;
    assert_eq!(task.status.state, TaskState::Failed, "not `completed`");
    assert!(!has_artifact(&task));
    let note = task.status.message.expect("a message on the failure");
    assert!(
        note.text().is_some_and(|t| t.contains(NOT_STORED)),
        "{:?}",
        note.text()
    );
    assert!(!owed, "the failure was stored");
}

/// The same with the store down for good: the failure is not stored either,
/// and the ending is left owed.
#[tokio::test(start_paused = true)]
async fn a_lost_update_whose_failure_cannot_be_stored_is_left_owed() {
    let store = Stopping::new();
    let handler = handler(
        Arc::clone(&store) as Arc<dyn TaskStore>,
        Arc::new(InMemoryPushOutbox::new()),
    )
    .await;
    store.fail_writes(|_| true, false, None);

    let (answer, owed) = send(&handler, vec![artifact()]).await;

    assert!(answer.is_err());
    assert_eq!(stored(&store).await.status.state, TaskState::Working);
    assert!(owed, "the ending is the reaper's");
}

/// A new artifact is written again while the store is unavailable, as every
/// other write of the fold is; until 2026-12-03 this path wrote it once.
#[tokio::test(start_paused = true)]
async fn a_new_artifact_rides_out_a_blip() {
    let store = Stopping::new();
    let handler = handler(
        Arc::clone(&store) as Arc<dyn TaskStore>,
        Arc::new(InMemoryPushOutbox::new()),
    )
    .await;
    store.refuse_writes_with(has_artifact, A2aError::unavailable("the store is down"));
    let healing = {
        let store = Arc::clone(&store);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            store.heal();
        })
    };

    let (answer, owed) = send(&handler, vec![artifact(), status(TaskState::Completed)]).await;
    healing.await.unwrap();

    answer.expect("answered");
    let task = stored(&store).await;
    assert!(has_artifact(&task), "the artifact was kept");
    assert_eq!(task.status.state, TaskState::Completed);
    assert!(!owed);
}

/// An ending this path writes itself (here, the failure of an update the
/// store refused) whose deliveries the outbox did not take is not logged,
/// and is left owed: the log's missing ending is what the reaper looks for
/// (N06). Until 2026-12-03 it was logged and nothing was owed.
#[tokio::test(start_paused = true)]
async fn an_ending_no_outbox_durably_took_is_left_owed_and_not_logged() {
    let store = Stopping::new();
    let flaky = Arc::new(Flaky::new(Arc::new(InMemoryPushOutbox::new())));
    let handler = handler(
        Arc::clone(&store) as Arc<dyn TaskStore>,
        Arc::clone(&flaky) as Arc<dyn PushOutbox>,
    )
    .await;
    store.fail_writes(has_artifact, false, Some(1));
    flaky.fail_record.store(true, SeqCst);
    flaky.fail_reserve.store(true, SeqCst);

    let (_answer, owed) = send(&handler, vec![artifact()]).await;

    assert_eq!(stored(&store).await.status.state, TaskState::Failed);
    let log = store
        .inner
        .read_events(&TaskId::new("t"), 0, 100)
        .await
        .unwrap();
    assert!(
        log.iter().all(|e| !matches!(&e.event, StreamResponse::StatusUpdate(u) if u.status.state == TaskState::Failed)),
        "the ending is not logged: {log:?}"
    );
    assert!(owed, "the ending is the reaper's");
}

type Fut<'a, T> = std::pin::Pin<
    Box<dyn std::future::Future<Output = a2a_protocol_types::error::A2aResult<T>> + Send + 'a>,
>;

/// A store with only the required methods: every delta is written as the
/// whole task, by the trait's defaults, as a store that implements no delta
/// of its own does.
struct WholeWrites(Arc<Stopping>);

impl crate::store::TaskRepository for WholeWrites {
    fn save<'a>(&'a self, task: &'a Task) -> Fut<'a, ()> {
        self.0.save(task)
    }
    fn get<'a>(&'a self, id: &'a TaskId) -> Fut<'a, Option<Task>> {
        self.0.get(id)
    }
    fn list<'a>(
        &'a self,
        params: &'a a2a_protocol_types::params::ListTasksParams,
    ) -> Fut<'a, a2a_protocol_types::responses::TaskListResponse> {
        self.0.list(params)
    }
    fn insert_if_absent<'a>(&'a self, task: &'a Task) -> Fut<'a, bool> {
        self.0.insert_if_absent(task)
    }
    fn delete<'a>(&'a self, id: &'a TaskId) -> Fut<'a, ()> {
        self.0.delete(id)
    }
}

impl crate::store::TaskStore for WholeWrites {}

/// On a store that writes a status as the whole task, the failure is written
/// without the artifact the store refused: the refused artifact is taken back
/// out of the task in memory before anything else of it is written.
#[tokio::test(start_paused = true)]
async fn the_failure_is_written_without_the_refused_artifact() {
    let store = Stopping::new();
    let handler = handler(
        Arc::new(WholeWrites(Arc::clone(&store))),
        Arc::new(InMemoryPushOutbox::new()),
    )
    .await;
    store.fail_writes(
        |t| has_artifact(t) && !t.status.state.is_terminal(),
        false,
        Some(1),
    );

    let (answer, owed) = send(&handler, vec![artifact()]).await;

    assert!(answer.is_err());
    let task = stored(&store).await;
    assert_eq!(task.status.state, TaskState::Failed);
    assert!(
        !has_artifact(&task),
        "the refused artifact was written with the failure"
    );
    assert!(!owed);
}
