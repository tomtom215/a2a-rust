// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! `CancelTask`'s refusals and its ordinary success.

use crate::store::TaskRepository as _;
use a2a_protocol_types::params::CancelTaskParams;
use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};

use crate::agent_executor;
use crate::builder::RequestHandlerBuilder;
use crate::error::ServerError;

struct DummyExecutor;
agent_executor!(DummyExecutor, |_ctx, _queue| async { Ok(()) });

struct CancelableExecutor;
agent_executor!(CancelableExecutor,
    execute: |_ctx, _queue| async { Ok(()) },
    cancel: |_ctx, _queue| async { Ok(()) }
);

fn make_completed_task(id: &str) -> Task {
    Task::new(
        TaskId::new(id),
        ContextId::new("ctx-1"),
        TaskStatus::new(TaskState::Completed),
    )
}

fn make_submitted_task(id: &str) -> Task {
    Task::new(
        TaskId::new(id),
        ContextId::new("ctx-1"),
        TaskStatus::new(TaskState::Submitted),
    )
}

#[tokio::test]
async fn cancel_task_not_found_returns_error() {
    let handler = RequestHandlerBuilder::new(DummyExecutor)
        .without_agent_card()
        .build()
        .unwrap();
    let params = CancelTaskParams::new("nonexistent-task".to_owned());
    let result = handler.on_cancel_task(params, None).await;
    assert!(
        matches!(result, Err(ServerError::TaskNotFound(_))),
        "expected TaskNotFound for missing task, got: {result:?}"
    );
}

#[tokio::test]
async fn cancel_task_terminal_state_returns_not_cancelable() {
    let handler = RequestHandlerBuilder::new(DummyExecutor)
        .without_agent_card()
        .build()
        .unwrap();
    let task = make_completed_task("t-cancel-terminal");
    handler.task_store.save(&task).await.unwrap();

    let params = CancelTaskParams::new("t-cancel-terminal".to_owned());
    let result = handler.on_cancel_task(params, None).await;
    assert!(
        matches!(result, Err(ServerError::TaskNotCancelable(_))),
        "expected TaskNotCancelable for completed task, got: {result:?}"
    );
}

#[tokio::test]
async fn cancel_task_non_terminal_succeeds() {
    let handler = RequestHandlerBuilder::new(CancelableExecutor)
        .without_agent_card()
        .build()
        .unwrap();
    let task = make_submitted_task("t-cancel-active");
    handler.task_store.save(&task).await.unwrap();

    let params = CancelTaskParams::new("t-cancel-active".to_owned());
    let result = handler.on_cancel_task(params, None).await;
    assert!(
        result.is_ok(),
        "canceling a non-terminal task should succeed, got: {result:?}"
    );
    assert_eq!(
        result.unwrap().status.state,
        TaskState::Canceled,
        "canceled task should have Canceled state"
    );
}

/// Regression: cancelling a persisted task that has no live event queue
/// (e.g. an input-required task whose executor already exited) must not
/// register a queue. `get_or_create` used to insert one that nothing ever
/// removed — a permanent map + concurrency-slot leak keyed by task id.
#[tokio::test]
async fn cancel_task_does_not_leak_event_queue() {
    let handler = RequestHandlerBuilder::new(CancelableExecutor)
        .without_agent_card()
        .build()
        .unwrap();
    // A non-terminal task with no running executor / no queue.
    handler
        .task_store
        .save(&make_submitted_task("t-no-leak"))
        .await
        .unwrap();
    assert_eq!(
        handler.event_queue_manager.active_count().await,
        0,
        "precondition: no queue exists"
    );

    let params = CancelTaskParams::new("t-no-leak".to_owned());
    let result = handler.on_cancel_task(params, None).await;
    assert!(result.is_ok(), "cancel should succeed, got {result:?}");
    assert_eq!(result.unwrap().status.state, TaskState::Canceled);

    assert_eq!(
        handler.event_queue_manager.active_count().await,
        0,
        "cancel must not leave a leaked event queue behind"
    );
}

#[tokio::test]
async fn cancel_task_error_path_records_metrics() {
    // The Err match arm via TaskNotFound: one request, then one error under
    // the method's label, and no response.
    let metrics = RecordingMetrics::default();
    let calls = std::sync::Arc::clone(&metrics.0);
    let handler = RequestHandlerBuilder::new(DummyExecutor)
        .without_agent_card()
        .with_metrics(metrics)
        .build()
        .unwrap();
    let params = CancelTaskParams::new("nonexistent-for-metrics".to_owned());
    let result = handler.on_cancel_task(params, None).await;
    assert!(
        matches!(result, Err(ServerError::TaskNotFound(_))),
        "expected TaskNotFound, got: {result:?}"
    );
    assert_eq!(
        *calls.lock().unwrap(),
        ["request CancelTask", "error CancelTask task_not_found"],
    );
}

/// Records every request/response/error callback, in order.
#[derive(Default)]
struct RecordingMetrics(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

impl crate::metrics::Metrics for RecordingMetrics {
    fn on_request(&self, method: &str) {
        self.0.lock().unwrap().push(format!("request {method}"));
    }
    fn on_response(&self, method: &str) {
        self.0.lock().unwrap().push(format!("response {method}"));
    }
    fn on_error(&self, method: &str, error_kind: &str) {
        self.0
            .lock()
            .unwrap()
            .push(format!("error {method} {error_kind}"));
    }
}

/// The default `AgentExecutor::cancel` must make a WORKING task
/// cancelable out of the box: the pre-0.7 default refused with
/// `TaskNotCancelable` even though the handler had already triggered the
/// cancellation token (every reference SDK requires working cancel).
#[tokio::test]
async fn cancel_working_task_with_default_executor_succeeds() {
    let handler = RequestHandlerBuilder::new(DummyExecutor)
        .without_agent_card()
        .build()
        .unwrap();
    let mut task = make_submitted_task("cancel-default-1");
    task.status = TaskStatus::new(TaskState::Working);
    handler.task_store.save(&task).await.unwrap();

    let result = handler
        .on_cancel_task(CancelTaskParams::new("cancel-default-1".to_owned()), None)
        .await
        .expect("cancel of a WORKING task must succeed with the default executor");
    assert_eq!(result.status.state, TaskState::Canceled);
}

type Fut<'a, T> = std::pin::Pin<
    Box<dyn std::future::Future<Output = a2a_protocol_types::error::A2aResult<T>> + Send + 'a>,
>;

/// A store whose reads are stale: every `get` reports the task `Working`,
/// while the store underneath already holds it terminal. That is the
/// window between the handler's re-read and its write, held open.
struct StaleReads(crate::store::InMemoryTaskStore);

impl crate::store::TaskRepository for StaleReads {
    fn save<'a>(&'a self, t: &'a Task) -> Fut<'a, ()> {
        self.0.save(t)
    }
    fn get<'a>(&'a self, id: &'a TaskId) -> Fut<'a, Option<Task>> {
        Box::pin(async move {
            let mut task = self.0.get(id).await?;
            if let Some(t) = task.as_mut() {
                t.status = TaskStatus::new(TaskState::Working);
            }
            Ok(task)
        })
    }
    fn list<'a>(
        &'a self,
        p: &'a a2a_protocol_types::params::ListTasksParams,
    ) -> Fut<'a, a2a_protocol_types::responses::TaskListResponse> {
        self.0.list(p)
    }
    fn insert_if_absent<'a>(&'a self, t: &'a Task) -> Fut<'a, bool> {
        self.0.insert_if_absent(t)
    }
    fn delete<'a>(&'a self, id: &'a TaskId) -> Fut<'a, ()> {
        self.0.delete(id)
    }
}

impl crate::store::TaskStore for StaleReads {}

/// A task that finished after the handler's last read must not be
/// overwritten with `Canceled`. The store refuses the write, and the caller
/// is answered `TaskNotCancelable` — the spec's error for a task that is
/// already terminal — rather than a store error or a false success.
#[tokio::test]
async fn a_task_that_finished_after_the_re_read_is_not_cancelable() {
    let inner = crate::store::InMemoryTaskStore::new();
    inner
        .save(&make_completed_task("t-late-finish"))
        .await
        .unwrap();
    let handler = RequestHandlerBuilder::new(CancelableExecutor)
        .without_agent_card()
        .with_task_store(StaleReads(inner))
        .build()
        .unwrap();

    let result = handler
        .on_cancel_task(CancelTaskParams::new("t-late-finish".to_owned()), None)
        .await;
    assert!(
        matches!(result, Err(ServerError::TaskNotCancelable(_))),
        "expected TaskNotCancelable, got {result:?}"
    );
}
