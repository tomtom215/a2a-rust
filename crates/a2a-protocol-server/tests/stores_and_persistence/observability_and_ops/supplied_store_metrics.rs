// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A task store the caller supplies reports to the handler's metrics unless
//! it was given its own (plan DVX-10, devex audit item 12, P2-8). Until
//! 2026-11-29 only the store `build()` made itself did: a supplied
//! `SqliteTaskStore` without `with_metrics` sent what only a store can see,
//! such as an event that never reached the log, to nothing.

#![cfg(feature = "sqlite")]

use std::sync::{Arc, Mutex};

use a2a_protocol_server::agent_executor;
use a2a_protocol_server::builder::RequestHandlerBuilder;
use a2a_protocol_server::metrics::{Metrics, MetricsHandle};
use a2a_protocol_server::store::{SqliteTaskStore, TaskStore};
use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};

struct Exec;
agent_executor!(Exec, |_ctx, _q| async { Ok(()) });

/// Records every persistence error reported to it.
#[derive(Default)]
struct Recorder(Mutex<Vec<(String, String)>>);

impl Metrics for Recorder {
    fn on_persistence_error(&self, operation: &str, kind: &str) {
        self.0
            .lock()
            .unwrap()
            .push((operation.to_owned(), kind.to_owned()));
    }
}

fn status(state: TaskState) -> StreamResponse {
    StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
        TaskId::new("t"),
        ContextId::new("c"),
        TaskStatus::new(state),
    ))
}

/// Two different events at one position: the store reports the second,
/// which changed nothing, as a position conflict. What it reports to.
async fn conflicts_reported(store: SqliteTaskStore, handler_metrics: &Arc<Recorder>) -> usize {
    let store: Arc<dyn TaskStore> = Arc::new(store);
    let _handler = RequestHandlerBuilder::new(Exec)
        .without_agent_card()
        .with_metrics(Arc::clone(handler_metrics))
        .with_task_store_arc(Arc::clone(&store))
        .build()
        .expect("builds");
    store
        .save(&Task::new(
            TaskId::new("t"),
            ContextId::new("c"),
            TaskStatus::new(TaskState::Working),
        ))
        .await
        .unwrap();
    let id = TaskId::new("t");
    store
        .event_log()
        .expect("event log")
        .append_event(&id, 1, &status(TaskState::Working))
        .await
        .unwrap();
    store
        .event_log()
        .expect("event log")
        .append_event(&id, 1, &status(TaskState::Completed))
        .await
        .unwrap();
    handler_metrics.0.lock().unwrap().len()
}

#[tokio::test]
async fn a_supplied_store_reports_to_the_handlers_metrics() {
    let handler = Arc::new(Recorder::default());
    let store = SqliteTaskStore::new("sqlite::memory:").await.unwrap();
    assert_eq!(
        conflicts_reported(store, &handler).await,
        1,
        "the conflict reached the handler's metrics"
    );
}

#[tokio::test]
async fn a_store_given_its_own_metrics_keeps_them() {
    let handler = Arc::new(Recorder::default());
    let own = Arc::new(Recorder::default());
    let store = SqliteTaskStore::new("sqlite::memory:")
        .await
        .unwrap()
        .with_metrics(MetricsHandle::from_arc(Arc::clone(&own) as Arc<dyn Metrics>));
    assert_eq!(conflicts_reported(store, &handler).await, 0);
    assert_eq!(own.0.lock().unwrap().len(), 1, "the store's own metrics");
}

/// A store shared by two handlers reports to the first one built over it,
/// and a second does not take it over (DVX-10, the maintainer's condition of
/// 2026-11-29): adoption happens once, so which handler a shared store
/// reports to does not change as more are built.
#[tokio::test]
async fn a_shared_store_keeps_the_first_handlers_metrics() {
    let first = Arc::new(Recorder::default());
    let second = Arc::new(Recorder::default());
    let store: Arc<dyn TaskStore> =
        Arc::new(SqliteTaskStore::new("sqlite::memory:").await.unwrap());
    for metrics in [&first, &second] {
        let _ = RequestHandlerBuilder::new(Exec)
            .without_agent_card()
            .with_metrics(Arc::clone(metrics))
            .with_task_store_arc(Arc::clone(&store))
            .build()
            .expect("builds");
    }
    store
        .save(&Task::new(
            TaskId::new("t"),
            ContextId::new("c"),
            TaskStatus::new(TaskState::Working),
        ))
        .await
        .unwrap();
    let id = TaskId::new("t");
    store
        .event_log()
        .expect("event log")
        .append_event(&id, 1, &status(TaskState::Working))
        .await
        .unwrap();
    store
        .event_log()
        .expect("event log")
        .append_event(&id, 1, &status(TaskState::Completed))
        .await
        .unwrap();
    assert_eq!(first.0.lock().unwrap().len(), 1, "the first handler's");
    assert!(second.0.lock().unwrap().is_empty(), "not taken over");
}
