// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A cancel's ending is reserved in the push outbox before its status is
//! written (ENG-07 step 4), so a process that stops after the write leaves
//! rows any replica settles from the stored state.
//!
//! Until 2026-12-04 `CancelTask` of a task no turn runs recorded the
//! ending's deliveries only after the write. Without turn claims nothing kept
//! a record that they were owed, so a stop in between left a canceled task
//! whose webhooks were never told.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::params::CancelTaskParams;
use a2a_protocol_types::push::TaskPushNotificationConfig;
use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};
use tokio::sync::Notify;

use crate::agent_executor;
use crate::builder::RequestHandlerBuilder;
use crate::push::PushSender;
use crate::push::outbox::{InMemoryPushOutbox, PushOutbox};
use crate::store::{InMemoryTaskStore, RecordedEvent, TaskStore};

struct Cancelable;
agent_executor!(Cancelable,
    execute: |_ctx, _queue| async { Ok(()) },
    cancel: |_ctx, _queue| async { Ok(()) }
);

type F<'a, T> = Pin<Box<dyn Future<Output = A2aResult<T>> + Send + 'a>>;

/// Sends nothing: the test reads the outbox, not the webhook.
struct Silent;

impl PushSender for Silent {
    fn send<'a>(
        &'a self,
        _url: &'a str,
        _event: &'a StreamResponse,
        _config: &'a TaskPushNotificationConfig,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }
    fn allows_private_urls(&self) -> bool {
        true
    }
}

/// What the store does with a status write.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Write {
    /// Lands, and is never answered, as when the process stops right after
    /// its write commits.
    StopsAfter,
    /// Another writer completes the task first, so the store refuses it.
    EndedFirst,
    /// Fails without landing.
    Fails,
    /// Lands and is answered.
    Lands,
}

/// An in-memory store whose status writes do what `write` says.
struct StopsAfterWrite {
    inner: InMemoryTaskStore,
    written: Notify,
    write: Write,
}

impl TaskStore for StopsAfterWrite {
    fn save<'a>(&'a self, t: &'a Task) -> F<'a, ()> {
        self.inner.save(t)
    }
    fn save_status_delta<'a>(&'a self, t: &'a Task) -> F<'a, ()> {
        Box::pin(async move {
            match self.write {
                Write::StopsAfter => {
                    self.inner.save_status_delta(t).await?;
                    self.written.notify_one();
                    std::future::pending::<()>().await;
                    Ok(())
                }
                Write::EndedFirst => {
                    let mut done = t.clone();
                    done.status = TaskStatus::new(TaskState::Completed);
                    self.inner.save_status_delta(&done).await?;
                    self.inner.save_status_delta(t).await
                }
                Write::Fails => Err(a2a_protocol_types::error::A2aError::internal("disk")),
                Write::Lands => self.inner.save_status_delta(t).await,
            }
        })
    }
    fn try_save_status_delta<'a>(&'a self, t: &'a Task) -> F<'a, bool> {
        self.inner.try_save_status_delta(t)
    }
    fn try_save_artifact_delta<'a>(
        &'a self,
        t: &'a Task,
        delta: crate::store::ArtifactDelta,
    ) -> F<'a, bool> {
        self.inner.try_save_artifact_delta(t, delta)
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
    fn supports_event_log(&self) -> bool {
        self.inner.supports_event_log()
    }
    fn append_event<'a>(&'a self, id: &'a TaskId, seq: u64, e: &'a StreamResponse) -> F<'a, ()> {
        self.inner.append_event(id, seq, e)
    }
    fn last_event_seq<'a>(&'a self, id: &'a TaskId) -> F<'a, u64> {
        self.inner.last_event_seq(id)
    }
    fn read_events<'a>(
        &'a self,
        id: &'a TaskId,
        after: u64,
        limit: usize,
    ) -> F<'a, Vec<RecordedEvent>> {
        self.inner.read_events(id, after, limit)
    }
}

/// A handler with an in-memory outbox and a webhook for `t`, over a store
/// holding `t` in `state` whose status writes do what `write` says; no turn
/// claims.
async fn rig(
    state: TaskState,
    write: Write,
) -> (
    Arc<StopsAfterWrite>,
    Arc<InMemoryPushOutbox>,
    Arc<crate::handler::RequestHandler>,
) {
    let store = Arc::new(StopsAfterWrite {
        inner: InMemoryTaskStore::new(),
        written: Notify::new(),
        write,
    });
    store
        .save(&Task::new(
            TaskId::new("t"),
            ContextId::new("c"),
            TaskStatus::new(state),
        ))
        .await
        .expect("seed");
    let outbox = Arc::new(InMemoryPushOutbox::new());
    let handler = Arc::new(
        RequestHandlerBuilder::new(Cancelable)
            .without_agent_card()
            .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>)
            .with_push_sender(Silent)
            .with_push_outbox(Arc::clone(&outbox) as Arc<dyn PushOutbox>)
            .build()
            .expect("builds"),
    );
    handler
        .push_config_store
        .set(TaskPushNotificationConfig::new("t", "http://127.0.0.1:9/hook").with_id("hook"))
        .await
        .expect("config");
    (store, outbox, handler)
}

/// The reservations the outbox still holds for `t`.
async fn held(outbox: &InMemoryPushOutbox) -> usize {
    outbox
        .held_for_task("", None, "t")
        .await
        .expect("the in-memory outbox keeps reservations")
        .len()
}

#[tokio::test]
async fn a_cancel_stopped_after_its_write_leaves_its_ending_reserved() {
    let (store, outbox, handler) = rig(TaskState::InputRequired, Write::StopsAfter).await;
    let id = TaskId::new("t");
    // No turn claims: a parked task is unattended, and nothing else records
    // that its ending is owed.
    let cancel = tokio::spawn({
        let handler = Arc::clone(&handler);
        async move {
            let _ = handler
                .on_cancel_task(CancelTaskParams::new("t".to_owned()), None)
                .await;
        }
    });
    tokio::time::timeout(Duration::from_secs(10), store.written.notified())
        .await
        .expect("the cancel wrote its status");
    // The process stops: nothing after the write runs.
    cancel.abort();
    let _ = cancel.await;

    let stored = store.get(&id).await.expect("read").expect("task");
    assert_eq!(stored.status.state, TaskState::Canceled);
    assert_eq!(
        held(&outbox).await,
        1,
        "the ending's deliveries are reserved before the status is written"
    );
    // Any replica settles them from what the store holds: canceled, the
    // ending's own state, so they are armed.
    assert_eq!(handler.push_lanes.settle_task(&id).await, 1);
    assert_eq!(outbox.pending().await.expect("pending"), 1);
    assert_eq!(held(&outbox).await, 0);
}

/// A `working` task without turn claims may be running on another replica,
/// or on none: its process may be gone, and its stored status does not say.
/// The cancel's rows are left for the worker, which arms them from the stored
/// state; until 2026-12-04 they were withdrawn, and with no turn to tell the
/// ending its webhooks never heard it.
#[tokio::test]
async fn a_claim_free_cancel_of_a_working_task_leaves_its_ending_to_the_worker() {
    let (store, outbox, handler) = rig(TaskState::Working, Write::Lands).await;
    let task = handler
        .on_cancel_task(CancelTaskParams::new("t".to_owned()), None)
        .await
        .expect("cancelable");
    assert_eq!(task.status.state, TaskState::Canceled);
    assert_eq!(held(&outbox).await, 1, "left reserved, not withdrawn");
    // `pending` counts every row, reserved or armed: the ending's one.
    assert_eq!(outbox.pending().await.expect("pending"), 1);
    // No turn tells it: the worker settles the rows from the stored state.
    assert_eq!(handler.push_lanes.settle_task(&TaskId::new("t")).await, 1);
    assert_eq!(held(&outbox).await, 0, "armed");
    assert_eq!(outbox.pending().await.expect("pending"), 1, "one delivery");
    let _ = store;
}

/// A cancel whose write the store refused, because the task completed first,
/// or that failed without landing, wrote nothing: its rows are removed.
#[tokio::test]
async fn a_cancel_whose_write_did_not_land_removes_its_reservation() {
    for write in [Write::EndedFirst, Write::Fails] {
        let (store, outbox, handler) = rig(TaskState::InputRequired, write).await;
        let answer = handler
            .on_cancel_task(CancelTaskParams::new("t".to_owned()), None)
            .await;
        assert!(answer.is_err(), "not canceled");
        let stored = store
            .get(&TaskId::new("t"))
            .await
            .expect("read")
            .expect("task");
        assert_ne!(stored.status.state, TaskState::Canceled);
        assert_eq!(held(&outbox).await, 0, "released");
        assert_eq!(outbox.pending().await.expect("pending"), 0, "and not armed");
    }
}

#[path = "cancel_reserved_replica_tests.rs"]
mod replica;
