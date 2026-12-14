// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

#[path = "../support/applied_position.rs"]
mod shared;
use shared::{keeps_the_applied_position, position};

use std::sync::Arc;

use a2a_protocol_server::builder::RequestHandlerBuilder;
use a2a_protocol_server::store::{
    InMemoryTaskStore, TaskStore, TenantAwareInMemoryTaskStore, TenantContext,
};
use a2a_protocol_server::{EventEmitter, agent_executor};
use a2a_protocol_types::message::{Message, Part};
use a2a_protocol_types::params::MessageSendParams;
use a2a_protocol_types::task::TaskState;

#[tokio::test]
async fn the_in_memory_store_keeps_the_applied_position() {
    keeps_the_applied_position(&InMemoryTaskStore::new()).await;
}

#[tokio::test]
async fn the_tenant_aware_in_memory_store_keeps_the_applied_position() {
    let store = TenantAwareInMemoryTaskStore::new();
    TenantContext::scope("acme", keeps_the_applied_position(&store)).await;
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn the_sqlite_store_keeps_the_applied_position() {
    let store = a2a_protocol_server::store::SqliteTaskStore::new("sqlite::memory:")
        .await
        .expect("store");
    keeps_the_applied_position(&store).await;
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn the_tenant_aware_sqlite_store_keeps_the_applied_position() {
    let store = a2a_protocol_server::store::TenantAwareSqliteTaskStore::new("sqlite::memory:")
        .await
        .expect("store");
    TenantContext::scope("acme", keeps_the_applied_position(&store)).await;
}

struct Turn;
agent_executor!(Turn, |ctx, queue| async {
    let emit = EventEmitter::new(ctx, queue);
    emit.status(TaskState::Working).await?;
    emit.artifact("a-1", vec![Part::text("x")], None, Some(true))
        .await?;
    emit.status(TaskState::InputRequired).await
});

/// The processors stamp each event's write: after a turn, the stored task
/// reflects exactly the log up to its last event. A blocking send folds in
/// the request's collector, a streaming one in the background processor.
async fn a_turn_leaves_the_task_at_its_last_logged_event(streaming: bool) {
    let store = Arc::new(InMemoryTaskStore::new());
    let handler = RequestHandlerBuilder::new(Turn)
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>)
        .build()
        .expect("handler");
    let sent = handler
        .on_send_message(
            MessageSendParams::new(Message::user_text("m-1", "go")),
            streaming,
            None,
        )
        .await
        .expect("send");
    if let a2a_protocol_server::handler::SendMessageResult::Stream(mut reader) = sent {
        use a2a_protocol_server::streaming::EventQueueReader as _;
        while reader.read().await.is_some() {}
    }
    let id = store
        .list(&a2a_protocol_types::params::ListTasksParams::default())
        .await
        .expect("list")
        .tasks
        .first()
        .expect("one task")
        .id
        .clone();
    // The stream ends once its last event is broadcast; its write may land
    // just after, so wait for the store to settle rather than read once.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let last = store.last_event_seq(&id).await.expect("log");
        let at = position(store.as_ref(), &id).await;
        let parked =
            store.get(&id).await.unwrap().unwrap().status.state == TaskState::InputRequired;
        if parked && last >= 3 && at == Some(last) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "Working, the artifact and InputRequired, stored at the last of them: \
             log ends at {last}, stored position {at:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn a_blocking_turn_leaves_the_task_at_its_last_logged_event() {
    a_turn_leaves_the_task_at_its_last_logged_event(false).await;
}

#[tokio::test]
async fn a_streaming_turn_leaves_the_task_at_its_last_logged_event() {
    a_turn_leaves_the_task_at_its_last_logged_event(true).await;
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn the_migrated_sqlite_store_keeps_the_applied_position() {
    let store = a2a_protocol_server::store::SqliteTaskStore::with_migrations("sqlite::memory:")
        .await
        .expect("store");
    keeps_the_applied_position(&store).await;
}

/// A database an earlier version created, with no `applied_seq` column,
/// gains it when the new code opens it, and opening it again changes
/// nothing: `SQLite` has no `ADD COLUMN IF NOT EXISTS`.
#[cfg(feature = "sqlite")]
#[tokio::test]
async fn a_sqlite_database_from_before_the_column_gains_it() {
    use a2a_protocol_server::store::{SqliteTaskStore, TenantAwareSqliteTaskStore};

    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("pool");
    // The two tables as 0.14 created them.
    for ddl in [
        "CREATE TABLE tasks (id TEXT PRIMARY KEY, context_id TEXT NOT NULL, \
         state TEXT NOT NULL, data TEXT NOT NULL, \
         updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f','now')), \
         created_at TEXT NOT NULL DEFAULT (datetime('now')))",
        "CREATE TABLE task_artifact_appends (task_id TEXT NOT NULL, artifact INTEGER NOT NULL, \
         seq INTEGER NOT NULL, part TEXT NOT NULL, PRIMARY KEY (task_id, artifact, seq), \
         FOREIGN KEY (task_id) REFERENCES tasks(id) ON DELETE CASCADE) WITHOUT ROWID",
        "CREATE TABLE tenant_tasks (tenant_id TEXT NOT NULL DEFAULT '', id TEXT NOT NULL, \
         context_id TEXT NOT NULL, state TEXT NOT NULL, data TEXT NOT NULL, \
         updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f','now')), \
         created_at TEXT NOT NULL DEFAULT (datetime('now')), PRIMARY KEY (tenant_id, id))",
    ] {
        sqlx::query(ddl).execute(&pool).await.expect("old schema");
    }
    let store = SqliteTaskStore::from_pool(pool.clone())
        .await
        .expect("opened");
    keeps_the_applied_position(&store).await;
    SqliteTaskStore::from_pool(pool.clone())
        .await
        .expect("opened again");

    let tenants = TenantAwareSqliteTaskStore::from_pool(pool.clone())
        .await
        .expect("opened");
    TenantContext::scope("acme", keeps_the_applied_position(&tenants)).await;
    TenantAwareSqliteTaskStore::from_pool(pool)
        .await
        .expect("opened again");
}
