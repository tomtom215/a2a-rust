// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

#[path = "../support/unclaimed_continuation_cas.rs"]
mod shared;
#[allow(unused_imports)]
use shared::*;

#[tokio::test]
async fn in_memory_unclaimed_continuation_cas() {
    let store: Arc<dyn TaskStore> = Arc::new(InMemoryTaskStore::new());
    concurrent_unclaimed_continuations_reject_stale_overwrite(
        Arc::clone(&store),
        Arc::clone(&store),
        None,
    )
    .await;
    unclaimed_continuation_rejects_stale_applied_seq(Arc::clone(&store), store, None).await;
}

#[tokio::test]
async fn tenant_in_memory_unclaimed_continuation_cas() {
    let store: Arc<dyn TaskStore> = Arc::new(InMemoryTaskStore::new());
    concurrent_unclaimed_continuations_reject_stale_overwrite(
        Arc::clone(&store),
        Arc::clone(&store),
        Some("acme"),
    )
    .await;
    unclaimed_continuation_rejects_stale_applied_seq(Arc::clone(&store), store, Some("beta")).await;
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_unclaimed_continuation_cas() {
    let path = std::env::temp_dir().join(format!("a2a-cas-sqlite-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let url = format!("sqlite://{}", path.display());
    let a: Arc<dyn TaskStore> = Arc::new(
        a2a_protocol_server::store::SqliteTaskStore::new(&url)
            .await
            .expect("a"),
    );
    let b: Arc<dyn TaskStore> = Arc::new(
        a2a_protocol_server::store::SqliteTaskStore::new(&url)
            .await
            .expect("b"),
    );
    concurrent_unclaimed_continuations_reject_stale_overwrite(Arc::clone(&a), Arc::clone(&b), None)
        .await;
    unclaimed_continuation_rejects_stale_applied_seq(a, b, None).await;
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn tenant_sqlite_unclaimed_continuation_cas() {
    let path = std::env::temp_dir().join(format!("a2a-cas-tsqlite-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let url = format!("sqlite://{}", path.display());
    let a: Arc<dyn TaskStore> = Arc::new(
        a2a_protocol_server::store::SqliteTaskStore::new(&url)
            .await
            .expect("a"),
    );
    let b: Arc<dyn TaskStore> = Arc::new(
        a2a_protocol_server::store::SqliteTaskStore::new(&url)
            .await
            .expect("b"),
    );
    concurrent_unclaimed_continuations_reject_stale_overwrite(
        Arc::clone(&a),
        Arc::clone(&b),
        Some("acme"),
    )
    .await;
    unclaimed_continuation_rejects_stale_applied_seq(a, b, Some("beta")).await;
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

/// Minimal custom `TaskStore` without an event log (`supports_event_log() == false`)
/// relying on the trait default `save_appending_history`.
struct MinimalNoLogStore(InMemoryTaskStore);

impl a2a_protocol_server::store::TaskRepository for MinimalNoLogStore {
    fn save<'a>(&'a self, task: &'a Task) -> Fut<'a, ()> {
        self.0.save(task)
    }
    fn get<'a>(&'a self, id: &'a TaskId) -> Fut<'a, Option<Task>> {
        self.0.get(id)
    }
    fn list<'a>(&'a self, params: &'a ListTasksParams) -> Fut<'a, TaskListResponse> {
        self.0.list(params)
    }
    fn insert_if_absent<'a>(&'a self, task: &'a Task) -> Fut<'a, bool> {
        self.0.insert_if_absent(task)
    }
    fn delete<'a>(&'a self, id: &'a TaskId) -> Fut<'a, ()> {
        self.0.delete(id)
    }
}

impl a2a_protocol_server::store::TaskStore for MinimalNoLogStore {}

/// Custom stores without an event log (`supports_event_log() == false`, trait
/// default `save_appending_history`) must still enforce CAS on concurrent
/// unclaimed continuations instead of silently clobbering.
#[tokio::test]
async fn custom_store_without_event_log_enforces_cas() {
    let store: Arc<dyn TaskStore> = Arc::new(MinimalNoLogStore(InMemoryTaskStore::new()));
    assert!(!store.supports_event_log());
    concurrent_unclaimed_continuations_reject_stale_overwrite(Arc::clone(&store), store, None)
        .await;
}

/// `EncryptedTaskStore<SqliteTaskStore>` and legacy pre-Migration-12
/// embedded `history` rows on SQLite must enforce CAS on unclaimed continuations.
#[cfg(all(feature = "sqlite", feature = "encryption"))]
#[tokio::test]
async fn encrypted_tenant_sqlite_and_legacy_history_enforce_cas() {
    use a2a_protocol_server::store::SqliteTaskStore;
    use a2a_protocol_server::store::encrypted::{
        AES_256_KEY_LEN, AeadCipher, Aes256GcmCipher, EncryptedTaskStore,
    };

    let path = std::env::temp_dir().join(format!(
        "a2a-cas-enc-legacy-sqlite-{}.db",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    let url = format!("sqlite://{}", path.display());
    let cipher: Arc<dyn AeadCipher> = Aes256GcmCipher::new("cas-k1", [0x42; AES_256_KEY_LEN])
        .expect("cipher")
        .into_arc();

    let raw_a = SqliteTaskStore::new(&url).await.expect("a");
    let raw_b = SqliteTaskStore::new(&url).await.expect("b");
    let enc_a: Arc<dyn TaskStore> = Arc::new(EncryptedTaskStore::new(raw_a, Arc::clone(&cipher)));
    let enc_b: Arc<dyn TaskStore> = Arc::new(EncryptedTaskStore::new(raw_b, Arc::clone(&cipher)));
    concurrent_unclaimed_continuations_reject_stale_overwrite(
        Arc::clone(&enc_a),
        Arc::clone(&enc_b),
        Some("enc-acme"),
    )
    .await;
    unclaimed_continuation_rejects_stale_applied_seq(enc_a, enc_b, Some("enc-beta")).await;

    // Legacy pre-Migration-12 embedded history row on plain SqliteTaskStore:
    let legacy_path = std::env::temp_dir().join(format!(
        "a2a-cas-legacy-row-sqlite-{}.db",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&legacy_path);
    let legacy_url = format!("sqlite://{}", legacy_path.display());
    let s_a = a2a_protocol_server::store::SqliteTaskStore::new(&legacy_url)
        .await
        .expect("sqlite a");
    let s_b = a2a_protocol_server::store::SqliteTaskStore::new(&legacy_url)
        .await
        .expect("sqlite b");
    // Seed a legacy embedded-history row directly into `tasks.data` (no rows in `a2a_task_messages`).
    let task_id = TaskId::new("t-legacy-cas");
    let ctx_id = ContextId::new("ctx-legacy-cas");
    let legacy_task = Task::new(
        task_id.clone(),
        ctx_id.clone(),
        TaskStatus::new(TaskState::InputRequired),
    )
    .with_history(vec![Message::user_text("m-legacy-0", "legacy-init")]);
    let legacy_json = serde_json::to_string(&legacy_task).expect("json");
    let pool = sqlx::SqlitePool::connect(&legacy_url).await.expect("pool");
    sqlx::query(
        "INSERT INTO tenant_tasks (tenant_id, id, context_id, state, data) VALUES ('', ?1, ?2, ?3, ?4)",
    )
        .bind(&task_id.0)
        .bind(&ctx_id.0)
        .bind(TaskState::InputRequired.to_string())
        .bind(&legacy_json)
        .execute(&pool)
        .await
        .expect("insert legacy row");
    pool.close().await;

    let paused_b = PausedHistoryAppend::wrap(Arc::new(s_b) as Arc<dyn TaskStore>);
    let ha = unclaimed_handler(Idle, Arc::new(s_a) as Arc<dyn TaskStore>, false);
    let hb = unclaimed_handler(Idle, Arc::clone(&paused_b) as Arc<dyn TaskStore>, false);
    let send_b = tokio::spawn({
        let p = cont_params(&task_id, &ctx_id, "m-legacy-b", "from-B");
        async move { hb.on_send_message(p, true, None).await }
    });
    tokio::time::timeout(Duration::from_secs(5), paused_b.entered.notified())
        .await
        .expect("B paused");
    ha.on_send_message(
        cont_params(&task_id, &ctx_id, "m-legacy-a", "from-A"),
        true,
        None,
    )
    .await
    .expect("A succeeds migrating legacy row");
    paused_b.release.notify_one();
    let res_b = send_b.await.expect("join");
    assert!(
        res_b.is_err(),
        "stale B on legacy embedded-history row must be rejected by CAS, got {res_b:?}"
    );

    for p in [&path, &legacy_path] {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", p.display()));
        }
    }
}
