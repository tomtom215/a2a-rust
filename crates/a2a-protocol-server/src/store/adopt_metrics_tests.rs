// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! `TaskStore::adopt_metrics` on each bundled store and wrapper this crate
//! can build without a database server (plan DVX-10, P2-8): a store left
//! at its default metrics reports to the adopted ones, a wrapper forwards to
//! its inner store, and a store given metrics of its own keeps them. The
//! PostgreSQL stores adopt the same way (`self.metrics.adopt`) and are not
//! run here.

use std::sync::{Arc, Mutex};

use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};

use super::{InMemoryTaskStore, TaskStore, TenantContext};
use crate::metrics::{Metrics, MetricsHandle};

#[derive(Default)]
struct Recorder(Mutex<usize>);

impl Metrics for Recorder {
    fn on_persistence_error(&self, operation: &str, kind: &str) {
        if operation == crate::metrics::persistence_operation::EVENT_APPEND
            && kind == crate::metrics::event_append_error::POSITION_CONFLICT
        {
            *self.0.lock().unwrap() += 1;
        }
    }
}

fn status(state: TaskState) -> StreamResponse {
    StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
        TaskId::new("t"),
        ContextId::new("c"),
        TaskStatus::new(state),
    ))
}

/// How many position conflicts reach metrics `store` adopted: two different
/// events at one position, in tenant `t`.
async fn adopted_conflicts(store: Arc<dyn TaskStore>) -> usize {
    let recorder = Arc::new(Recorder::default());
    store.adopt_metrics(&MetricsHandle::from_arc(
        Arc::clone(&recorder) as Arc<dyn Metrics>
    ));
    TenantContext::scope("t", async {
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
    })
    .await;
    *recorder.0.lock().unwrap()
}

#[tokio::test]
async fn the_in_memory_stores_adopt() {
    assert_eq!(
        adopted_conflicts(Arc::new(InMemoryTaskStore::new())).await,
        1
    );
    assert_eq!(
        adopted_conflicts(Arc::new(InMemoryTaskStore::new())).await,
        1
    );
}

#[tokio::test]
async fn a_store_given_its_own_metrics_does_not_adopt() {
    let own = Arc::new(Recorder::default());
    let store = InMemoryTaskStore::new()
        .with_metrics(MetricsHandle::from_arc(Arc::clone(&own) as Arc<dyn Metrics>));
    assert_eq!(adopted_conflicts(Arc::new(store)).await, 0);
    assert_eq!(*own.0.lock().unwrap(), 1);
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn the_sqlite_stores_adopt() {
    let plain = super::SqliteTaskStore::new("sqlite::memory:")
        .await
        .unwrap();
    assert_eq!(adopted_conflicts(Arc::new(plain)).await, 1);
    let tenant = super::SqliteTaskStore::new("sqlite::memory:")
        .await
        .unwrap();
    assert_eq!(adopted_conflicts(Arc::new(tenant)).await, 1);
}

#[cfg(all(feature = "sqlite", feature = "tracing"))]
#[tokio::test]
async fn the_traced_wrapper_forwards() {
    let inner: Arc<dyn TaskStore> = Arc::new(
        super::SqliteTaskStore::new("sqlite::memory:")
            .await
            .unwrap(),
    );
    let traced = super::traced::TracedTaskStore::wrap(inner);
    assert!(traced.database().is_some(), "wrapped");
    assert_eq!(adopted_conflicts(traced).await, 1);
}

#[cfg(feature = "encryption")]
#[tokio::test]
async fn the_encrypted_wrapper_forwards() {
    let cipher = super::encrypted::Aes256GcmCipher::new("k", [7; 32]).unwrap();
    let store =
        super::encrypted::EncryptedTaskStore::new(InMemoryTaskStore::new(), Arc::new(cipher));
    assert_eq!(adopted_conflicts(Arc::new(store)).await, 1);
}

#[cfg(feature = "audit")]
#[tokio::test]
async fn the_audited_wrapper_forwards() {
    let store = crate::audit::AuditedTaskStore {
        inner: Arc::new(InMemoryTaskStore::new()),
        log: Arc::new(crate::audit::AuditLog::new(Arc::new(
            crate::audit::InMemoryAuditStore::new(),
        ))),
        metrics: Arc::new(crate::metrics::NoopMetrics),
    };
    assert_eq!(adopted_conflicts(Arc::new(store)).await, 1);
}
