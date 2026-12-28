// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Release audit F7: `EncryptedTaskStore` per-write seal budget on in-memory
//! and SQLite stores.

#![cfg(feature = "encryption")]

#[path = "../support/encrypted_seal_cost.rs"]
mod shared;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

#[cfg(feature = "sqlite")]
use a2a_protocol_server::store::TaskStore;
use a2a_protocol_server::store::encrypted::{
    AES_256_KEY_LEN, AeadCipher, Aes256GcmCipher, EncryptedTaskStore,
};
use a2a_protocol_server::store::{ArtifactDelta, InMemoryTaskStore, TaskRepository as _};
#[cfg(feature = "sqlite")]
use a2a_protocol_types::artifact::Artifact;
use a2a_protocol_types::error::A2aResult;
#[cfg(feature = "sqlite")]
use a2a_protocol_types::message::Part;
use a2a_protocol_types::params::ListTasksParams;
use a2a_protocol_types::responses::TaskListResponse;
#[cfg(feature = "sqlite")]
use a2a_protocol_types::task::ContextId;
use a2a_protocol_types::task::{Task, TaskId, TaskState, TaskStatus};
#[cfg(feature = "sqlite")]
use shared::verify_tenant_delta_edge_cases;
use shared::{
    a_status_write_seals_only_its_message, appends_cost_one_seal_each,
    assert_every_chunk_reads_back, cipher, seals_for_a_pushed_artifact, stream, task,
};

#[tokio::test]
async fn in_memory_appends_cost_one_seal_each() {
    appends_cost_one_seal_each(Arc::new(InMemoryTaskStore::new())).await;
}

#[tokio::test]
async fn tenant_aware_appends_cost_one_seal_each() {
    appends_cost_one_seal_each(Arc::new(
        a2a_protocol_server::store::InMemoryTaskStore::new(),
    ))
    .await;
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_appends_cost_one_seal_each() {
    let path = std::env::temp_dir().join(format!("a2a-seal-cost-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let store =
        a2a_protocol_server::store::SqliteTaskStore::new(&format!("sqlite://{}", path.display()))
            .await
            .expect("store");
    appends_cost_one_seal_each(Arc::new(store)).await;
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

#[tokio::test]
async fn in_memory_status_writes_seal_only_their_message() {
    a_status_write_seals_only_its_message(Arc::new(InMemoryTaskStore::new())).await;
}

#[tokio::test]
async fn tenant_aware_status_writes_seal_only_their_message() {
    a_status_write_seals_only_its_message(Arc::new(
        a2a_protocol_server::store::InMemoryTaskStore::new(),
    ))
    .await;
}

#[tokio::test]
async fn in_memory_pushes_seal_only_the_pushed_artifact() {
    assert_eq!(
        seals_for_a_pushed_artifact(Arc::new(InMemoryTaskStore::new())).await,
        1
    );
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_pushes_seal_only_the_pushed_artifact() {
    let path = std::env::temp_dir().join(format!("a2a-seal-push-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let store =
        a2a_protocol_server::store::SqliteTaskStore::new(&format!("sqlite://{}", path.display()))
            .await
            .expect("store");
    let sealed = seals_for_a_pushed_artifact(Arc::new(store)).await;
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
    assert_eq!(sealed, 1);
}

/// The store's required methods only: no in-place path at all.
struct WholeWrites(InMemoryTaskStore);

impl a2a_protocol_server::store::TaskRepository for WholeWrites {
    fn save<'a>(&'a self, t: &'a Task) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        self.0.save(t)
    }
    fn get<'a>(
        &'a self,
        id: &'a TaskId,
    ) -> Pin<Box<dyn Future<Output = A2aResult<Option<Task>>> + Send + 'a>> {
        self.0.get(id)
    }
    fn list<'a>(
        &'a self,
        p: &'a ListTasksParams,
    ) -> Pin<Box<dyn Future<Output = A2aResult<TaskListResponse>> + Send + 'a>> {
        self.0.list(p)
    }
    fn insert_if_absent<'a>(
        &'a self,
        t: &'a Task,
    ) -> Pin<Box<dyn Future<Output = A2aResult<bool>> + Send + 'a>> {
        self.0.insert_if_absent(t)
    }
    fn delete<'a>(
        &'a self,
        id: &'a TaskId,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        self.0.delete(id)
    }
}

impl a2a_protocol_server::store::TaskStore for WholeWrites {}

/// A store without the in-place methods still gets a correct record: the
/// wrapper seals the whole task and writes it.
#[tokio::test]
async fn a_store_without_in_place_writes_is_written_whole() {
    let cipher = cipher();
    let store = EncryptedTaskStore::new(
        WholeWrites(InMemoryTaskStore::new()),
        Arc::clone(&cipher) as Arc<dyn AeadCipher>,
    );
    stream(&store, &cipher).await;
    assert_every_chunk_reads_back(&store).await;
}

/// The same for a status write: with no in-place status path, the wrapper
/// writes the task whole and the new status reads back.
#[tokio::test]
async fn a_status_write_to_a_store_without_in_place_writes_is_written_whole() {
    let store = EncryptedTaskStore::new(
        WholeWrites(InMemoryTaskStore::new()),
        cipher() as Arc<dyn AeadCipher>,
    );
    store.save(&task(1)).await.expect("first write");
    let mut next = task(1);
    next.status = TaskStatus::new(TaskState::InputRequired);
    store.save_status_delta(&next).await.expect("status");
    let read = store
        .get(&TaskId::new("t-seal"))
        .await
        .expect("opens")
        .expect("stored");
    assert_eq!(read.status.state, TaskState::InputRequired);
}

/// A store that breaks the in-place contract and writes the task it was
/// handed whole stores placeholders, and the read fails: never plaintext,
/// never a part from another place.
struct WritesTheWholeTask(InMemoryTaskStore);

impl a2a_protocol_server::store::TaskRepository for WritesTheWholeTask {
    fn save<'a>(&'a self, t: &'a Task) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        self.0.save(t)
    }
    fn get<'a>(
        &'a self,
        id: &'a TaskId,
    ) -> Pin<Box<dyn Future<Output = A2aResult<Option<Task>>> + Send + 'a>> {
        self.0.get(id)
    }
    fn list<'a>(
        &'a self,
        p: &'a ListTasksParams,
    ) -> Pin<Box<dyn Future<Output = A2aResult<TaskListResponse>> + Send + 'a>> {
        self.0.list(p)
    }
    fn insert_if_absent<'a>(
        &'a self,
        t: &'a Task,
    ) -> Pin<Box<dyn Future<Output = A2aResult<bool>> + Send + 'a>> {
        self.0.insert_if_absent(t)
    }
    fn delete<'a>(
        &'a self,
        id: &'a TaskId,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        self.0.delete(id)
    }
    fn try_save_artifact_delta<'a>(
        &'a self,
        t: &'a Task,
        _delta: ArtifactDelta,
    ) -> Pin<Box<dyn Future<Output = A2aResult<bool>> + Send + 'a>> {
        Box::pin(async move { self.0.save(t).await.map(|()| true) })
    }
}

impl a2a_protocol_server::store::TaskStore for WritesTheWholeTask {}

#[tokio::test]
async fn a_store_that_writes_the_partial_task_whole_fails_closed() {
    for accept_unsealed in [false, true] {
        let cipher = cipher();
        let mut store = EncryptedTaskStore::new(
            WritesTheWholeTask(InMemoryTaskStore::new()),
            Arc::clone(&cipher) as Arc<dyn AeadCipher>,
        );
        if accept_unsealed {
            store = store.accept_unsealed_parts();
        }
        store.save(&task(1)).await.expect("first write");
        store
            .save_artifact_delta(
                &task(2),
                ArtifactDelta::AppendedParts { index: 0, count: 1 },
            )
            .await
            .expect("the misbehaving write");
        let read = store.get(&TaskId::new("t-seal")).await;
        assert!(
            read.is_err(),
            "accept_unsealed={accept_unsealed}: a placeholder was read back: {read:?}"
        );
    }
}

/// Past its limit the cipher refuses, the write fails, and the count does
/// not move: the budget is enforced, not only counted.
#[tokio::test]
async fn the_seal_limit_is_enforced() {
    let cipher = Aes256GcmCipher::new("k1", [5; AES_256_KEY_LEN])
        .expect("cipher")
        .with_seal_limit(3)
        .into_arc();
    for _ in 0..3 {
        cipher
            .seal(b"x".to_vec(), b"ctx")
            .await
            .expect("within the limit");
    }
    let refused = cipher
        .seal(b"x".to_vec(), b"ctx")
        .await
        .expect_err("past the limit");
    assert!(refused.message.contains("rotate"), "{refused:?}");
    assert_eq!(cipher.seal_count(), 3);

    let store = EncryptedTaskStore::new(InMemoryTaskStore::new(), cipher as Arc<dyn AeadCipher>);
    assert!(
        store.save(&task(1)).await.is_err(),
        "a write past the limit"
    );
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn tenant_sqlite_appends_cost_one_seal_each() {
    use a2a_protocol_server::store::tenant::TenantContext;

    let path = std::env::temp_dir().join(format!("a2a-tenant-seal-cost-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let store = Arc::new(
        a2a_protocol_server::store::SqliteTaskStore::new(&format!("sqlite://{}", path.display()))
            .await
            .expect("tenant sqlite store"),
    );

    TenantContext::scope("acme", async {
        appends_cost_one_seal_each(Arc::clone(&store) as Arc<dyn TaskStore>).await;
    })
    .await;

    TenantContext::scope("beta", async {
        a_status_write_seals_only_its_message(Arc::clone(&store) as Arc<dyn TaskStore>).await;
    })
    .await;

    TenantContext::scope("gamma", async {
        let sealed = seals_for_a_pushed_artifact(Arc::clone(&store) as Arc<dyn TaskStore>).await;
        assert_eq!(
            sealed, 1,
            "pushing one artifact must seal only that artifact"
        );
    })
    .await;

    drop(store);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn tenant_sqlite_delta_edge_cases_multipart_null_literal_and_isolation() {
    use a2a_protocol_server::store::tenant::TenantContext;

    let path =
        std::env::temp_dir().join(format!("a2a-tenant-delta-edge-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let url = format!("sqlite://{}", path.display());
    let store = Arc::new(
        a2a_protocol_server::store::SqliteTaskStore::new(&url)
            .await
            .expect("tenant sqlite"),
    );

    verify_tenant_delta_edge_cases(Arc::clone(&store) as Arc<dyn TaskStore>).await;

    // Also verify `Pushed { index: 0 }` works in place when SQLite row explicitly
    // holds JSON `"artifacts": null` (where `json_type(data, '$.artifacts') = 'null'`,
    // NOT SQL `IS NULL`!).
    let pool = sqlx::SqlitePool::connect(&url).await.expect("pool");
    sqlx::query(
        "INSERT INTO tenant_tasks (tenant_id, id, context_id, state, data) VALUES (?1, ?2, ?3, ?4, ?5)",
    )
    .bind("null-art-tenant")
    .bind("t-null-art")
    .bind("ctx-null")
    .bind("TASK_STATE_WORKING")
    .bind(r#"{"id":"t-null-art","contextId":"ctx-null","status":{"state":"TASK_STATE_WORKING"},"artifacts":null}"#)
    .execute(&pool)
    .await
    .expect("seed null artifacts literal");
    pool.close().await;

    TenantContext::scope("null-art-tenant", async {
        let mut t = Task::new(
            TaskId::new("t-null-art"),
            ContextId::new("ctx-null"),
            TaskStatus::new(TaskState::Working),
        );
        t.artifacts = Some(vec![Artifact::new("first", vec![Part::text("hello")])]);
        let applied = store
            .try_save_artifact_delta(&t, ArtifactDelta::Pushed { index: 0 })
            .await
            .expect("try push over json null");
        assert!(
            applied,
            "Pushed {{ index: 0 }} must apply in place when JSON row has explicit \"artifacts\": null"
        );
        let read = store
            .get(&TaskId::new("t-null-art"))
            .await
            .expect("read")
            .expect("exists");
        assert_eq!(read.artifacts.as_ref().unwrap().len(), 1);
        assert_eq!(read.artifacts.as_ref().unwrap()[0].id.0, "first");
    })
    .await;

    drop(store);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}
