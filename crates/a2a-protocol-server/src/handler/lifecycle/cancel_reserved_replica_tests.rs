// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A claim-free cancel leaves its ending's rows reserved (`Ending::leave`); a
//! turn that does run elsewhere and tells the same ending must not add a
//! second delivery. Two handlers share one task store, push config store and
//! outbox, with no turn claims: replica A runs the task, replica B cancels it.
//! On each task store, since the ending's delivery id is derived from the
//! status as the store gives it back.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::message::Message;
use a2a_protocol_types::params::{CancelTaskParams, MessageSendParams, SendMessageConfiguration};
use a2a_protocol_types::push::TaskPushNotificationConfig;
use a2a_protocol_types::responses::SendMessageResponse;
use a2a_protocol_types::task::{TaskId, TaskState};
use tokio::sync::Notify;

use super::Silent;
use crate::EventEmitter;
use crate::builder::RequestHandlerBuilder;
use crate::executor::AgentExecutor;
use crate::handler::{RequestHandler, SendMessageResult};
use crate::push::outbox::{InMemoryPushOutbox, PushOutbox};
use crate::push::{InMemoryPushConfigStore, PushConfigStore};
use crate::request_context::RequestContext;
use crate::store::{InMemoryTaskStore, TaskStore};
use crate::streaming::EventQueueWriter;

/// Works until `release`, then completes: a turn that has not heard of the
/// cancel.
struct WorksUntilReleased {
    release: Arc<Notify>,
}

impl AgentExecutor for WorksUntilReleased {
    fn execute<'a>(
        &'a self,
        ctx: &'a RequestContext,
        queue: &'a dyn EventQueueWriter,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            let emit = EventEmitter::new(ctx, queue);
            emit.status(TaskState::Working).await?;
            self.release.notified().await;
            emit.status(TaskState::Completed).await
        })
    }

    fn cancel<'a>(
        &'a self,
        _ctx: &'a RequestContext,
        _queue: &'a dyn EventQueueWriter,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }
}

fn replica(
    release: &Arc<Notify>,
    store: &Arc<dyn TaskStore>,
    configs: &Arc<InMemoryPushConfigStore>,
    outbox: &Arc<InMemoryPushOutbox>,
) -> Arc<RequestHandler> {
    Arc::new(
        RequestHandlerBuilder::new(WorksUntilReleased {
            release: Arc::clone(release),
        })
        .without_agent_card()
        // The window is the claim-free one: a SQL store's own claims would
        // show B the turn A runs (`RemoteTurn::Running`).
        .without_turn_claims()
        .with_task_store_arc(Arc::clone(store))
        .with_push_config_store_arc(Arc::clone(configs) as Arc<dyn PushConfigStore>)
        .with_push_sender(Silent)
        .with_push_outbox(Arc::clone(outbox) as Arc<dyn PushOutbox>)
        .build()
        .expect("builds"),
    )
}

/// Waits, up to ten seconds, until `done` holds of the stored task.
async fn until(store: &dyn TaskStore, id: &TaskId, done: impl Fn(TaskState, usize) -> bool) {
    for _ in 0..1000 {
        let state = store.get(id).await.expect("read").map(|t| t.status.state);
        let endings = store
            .event_log().expect("event log").read_events(id, 0, 1000)
            .await
            .expect("log")
            .iter()
            .filter(|e| matches!(&e.event, StreamResponse::StatusUpdate(u) if u.status.state == TaskState::Canceled))
            .count();
        if state.is_some_and(|s| done(s, endings)) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the stored task never reached the awaited state");
}

/// A turn that tells a left ending adds no second delivery, over `store`.
async fn a_turn_that_tells_a_left_ending_adds_no_second_delivery(store: Arc<dyn TaskStore>) {
    let release = Arc::new(Notify::new());
    let configs = Arc::new(InMemoryPushConfigStore::new());
    let outbox = Arc::new(InMemoryPushOutbox::new());
    let a = replica(&release, &store, &configs, &outbox);
    let b = replica(&release, &store, &configs, &outbox);

    let sent = a
        .on_send_message(
            MessageSendParams::new(Message::user_text("m", "go"))
                .with_configuration(SendMessageConfiguration::new().with_return_immediately(true)),
            false,
            None,
        )
        .await
        .expect("sent");
    let SendMessageResult::Response(SendMessageResponse::Task(task)) = sent else {
        panic!("a task");
    };
    let id = task.id.clone();
    until(&*store, &id, |s, _| s == TaskState::Working).await;
    // The webhook is set once the turn is working, so the only rows are the
    // ending's.
    configs
        .set(
            TaskPushNotificationConfig::new(id.as_ref(), "http://127.0.0.1:9/hook").with_id("hook"),
        )
        .await
        .expect("config");

    // Replica B cancels: no claim says a turn runs, so it leaves its rows.
    let canceled = b
        .on_cancel_task(CancelTaskParams::new(id.as_ref().to_owned()), None)
        .await
        .expect("cancelable");
    assert_eq!(canceled.status.state, TaskState::Canceled);
    assert_eq!(held_for(&outbox, &id).await, 1);

    // A's turn goes on, is refused by the canceled task, and tells the stored
    // ending itself: its log gets the ending, its outbox no second row.
    release.notify_one();
    until(&*store, &id, |_, endings| endings >= 1).await;
    // `pending` counts every row, reserved or armed: a recording under a
    // new id would be a second.
    assert_eq!(
        outbox.pending().await.expect("pending"),
        1,
        "the turn's recording of the same ending is the reserved row, not a new one"
    );
    assert_eq!(held_for(&outbox, &id).await, 1);
    assert_eq!(a.push_lanes.settle_task(&id).await, 1);
    assert_eq!(held_for(&outbox, &id).await, 0, "armed");
    assert_eq!(outbox.pending().await.expect("pending"), 1, "one delivery");
}

async fn held_for(outbox: &InMemoryPushOutbox, id: &TaskId) -> usize {
    outbox
        .held_for_task("", None, id.as_ref())
        .await
        .expect("the in-memory outbox keeps reservations")
        .len()
}

#[tokio::test]
async fn in_memory_a_turn_that_tells_a_left_ending_adds_no_second_delivery() {
    a_turn_that_tells_a_left_ending_adds_no_second_delivery(Arc::new(InMemoryTaskStore::new()))
        .await;
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_a_turn_that_tells_a_left_ending_adds_no_second_delivery() {
    let path = std::env::temp_dir().join(format!("a2a-left-ending-{}.db", uuid::Uuid::new_v4()));
    let url = format!("sqlite://{}?mode=rwc", path.display());
    let store = crate::store::SqliteTaskStore::new(&url)
        .await
        .expect("sqlite");
    a_turn_that_tells_a_left_ending_adds_no_second_delivery(Arc::new(store)).await;
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_turn_that_tells_a_left_ending_adds_no_second_delivery() {
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let admin = sqlx::PgPool::connect(&url).await.expect("connect");
    let schema = format!("a2a_left_ending_{}", uuid::Uuid::new_v4().simple());
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .expect("schema");
    let sep = if url.contains('?') { '&' } else { '?' };
    let scoped = format!("{url}{sep}options=-c%20search_path%3D{schema}");
    let store = crate::store::PostgresTaskStore::new(&scoped)
        .await
        .expect("postgres");
    a_turn_that_tells_a_left_ending_adds_no_second_delivery(Arc::new(store)).await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&admin)
        .await
        .expect("drop schema");
}
