// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

#[path = "../support/encrypted_store.rs"]
mod shared;
#[allow(unused_imports)]
use shared::*;

#[tokio::test]
async fn the_in_memory_store_holds_only_sealed_parts() {
    seals_at_rest(Arc::new(InMemoryTaskStore::new())).await;
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn the_sqlite_stores_hold_only_sealed_parts() {
    use a2a_protocol_server::store::{SqliteTaskStore, TenantContext};

    let store = SqliteTaskStore::new("sqlite::memory:").await.unwrap();
    seals_at_rest(Arc::new(store)).await;
    let tenants = SqliteTaskStore::new("sqlite::memory:").await.unwrap();
    TenantContext::scope("acme", seals_at_rest(Arc::new(tenants))).await;
}

/// One key ring for both: the same cipher seals the SQLite push-config
/// store's rows, token and credentials included.
#[cfg(feature = "sqlite")]
#[tokio::test]
async fn the_same_ring_seals_push_configs() {
    use a2a_protocol_server::push::{PushConfigStore, SqlitePushConfigStore};
    use a2a_protocol_types::push::TaskPushNotificationConfig;

    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    let cipher = Arc::new(Aes256GcmCipher::new("k1", [3; AES_256_KEY_LEN]).unwrap());
    let store = SqlitePushConfigStore::from_pool(pool.clone())
        .await
        .unwrap()
        .with_cipher(cipher);
    let mut config = TaskPushNotificationConfig::new("task-1", "https://hooks.example.com/a2a");
    config.id = Some("cfg-1".into());
    config.token = Some(format!("{SECRET}-token"));
    store.set(config).await.unwrap();

    let (raw,): (String,) = sqlx::query_as("SELECT data FROM tenant_push_configs")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(raw.starts_with("a2a-sealed:v1:"), "{raw}");
    assert!(!raw.contains(SECRET), "{raw}");
    let read = store.get("task-1", "cfg-1").await.unwrap().unwrap();
    assert_eq!(read.token.as_deref(), Some("SECRET-token"));
}

/// Replies with the secret in a status message and an artifact.
struct Echo;
agent_executor!(Echo, |ctx, q| async {
    let emit = EventEmitter::new(ctx, q);
    emit.status(TaskState::Working).await?;
    emit.artifact("a0", vec![Part::text(SECRET)], None, Some(true))
        .await?;
    emit.status(TaskState::Completed).await
});

#[tokio::test]
async fn a_handler_over_the_wrapper_stores_no_plaintext_and_serves_it_whole() {
    let inner: Arc<dyn TaskStore> = Arc::new(InMemoryTaskStore::new());
    let handler = RequestHandlerBuilder::new(Echo)
        .without_agent_card()
        .with_task_store(encrypted(&inner))
        .build()
        .unwrap();
    let sent = handler
        .on_send_message(
            MessageSendParams::new(Message::user_text("m-1", SECRET)),
            false,
            None,
        )
        .await
        .unwrap();
    let SendMessageResult::Response(SendMessageResponse::Task(task)) = sent else {
        panic!("a task");
    };
    assert_eq!(task.status.state, TaskState::Completed);

    assert_sealed(&json(&inner.get(&task.id).await.unwrap().unwrap()));
    let logged = inner
        .event_log()
        .expect("event log")
        .read_events(&task.id, 0, 100)
        .await
        .unwrap();
    assert!(!logged.is_empty(), "the handler logs events");
    for recorded in &logged {
        assert!(!json(&recorded.event).contains(SECRET), "{recorded:?}");
    }

    let read = handler
        .on_get_task(TaskQueryParams::new(task.id.0.clone()), None)
        .await
        .unwrap();
    let shown = json(&read);
    assert!(shown.contains(&format!("\"text\":\"{SECRET}\"")), "{shown}");
    assert!(!shown.contains(SEALED_MEDIA_TYPE), "{shown}");
}
