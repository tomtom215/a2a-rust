// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Idempotency key request-content binding on in-memory and SQLite stores.

#[path = "../support/idempotency_fingerprint.rs"]
mod shared;

use std::sync::Arc;

use a2a_protocol_server::store::InMemoryTaskStore;
use shared::contract;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_memory_keys_are_bound_to_the_request() {
    contract(Arc::new(InMemoryTaskStore::new())).await;
}

#[cfg(feature = "sqlite")]
mod sqlite {
    use super::shared::{B, KEY, binds, claim, contract};
    use std::sync::Arc;

    use a2a_protocol_server::store::tenant::TenantContext;
    use a2a_protocol_server::store::tenant_sqlite_store::TenantAwareSqliteTaskStore;
    use a2a_protocol_server::store::{IdempotencyClaim, SqliteTaskStore, TaskStore};
    use a2a_protocol_types::task::TaskId;

    struct SqliteFile(std::path::PathBuf);

    impl SqliteFile {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!("a2a-x413-{}.db", uuid::Uuid::new_v4())))
        }
        fn url(&self) -> String {
            format!("sqlite:{}?mode=rwc", self.0.display())
        }
    }

    impl Drop for SqliteFile {
        fn drop(&mut self) {
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn sqlite_keys_are_bound_to_the_request() {
        let file = SqliteFile::new();
        contract(Arc::new(SqliteTaskStore::new(&file.url()).await.unwrap())).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn tenant_sqlite_keys_are_bound_to_the_request() {
        let file = SqliteFile::new();
        let store: Arc<dyn TaskStore> =
            Arc::new(TenantAwareSqliteTaskStore::new(&file.url()).await.unwrap());
        TenantContext::scope("acme", contract(Arc::clone(&store))).await;
        // Another tenant's key space: the same key is free there.
        TenantContext::scope("other", async {
            assert_eq!(
                claim(&*store, "m9", "t9", &B).await,
                IdempotencyClaim::Claimed
            );
        })
        .await;
    }

    /// The statements an earlier release ran: its insert names no fingerprint.
    async fn earlier_release_sqlite(url: &str, table: &str, tenant: Option<&str>) {
        let pool = sqlx::SqlitePool::connect(url).await.unwrap();
        let sql = match tenant {
            Some(_) => format!(
                "INSERT INTO {table} (tenant_id, key, message_id, task_id) VALUES (?3, ?1, 'm1', 't1')"
            ),
            None => {
                format!("INSERT INTO {table} (key, message_id, task_id) VALUES (?1, 'm1', 't1')")
            }
        };
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(KEY)
            .bind(0)
            .bind(tenant.unwrap_or(""))
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
    }

    async fn drop_fingerprint_sqlite(url: &str, table: &str) {
        let pool = sqlx::SqlitePool::connect(url).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE {table} DROP COLUMN fingerprint"
        )))
        .execute(&pool)
        .await
        .unwrap();
        pool.close().await;
    }

    /// A key written by an earlier release, into a table that release created
    /// without the column, answers by message identity once this release opens
    /// the store; a key this release claims after it is bound.
    #[tokio::test]
    async fn sqlite_keys_of_an_earlier_release_answer_by_message_identity() {
        let file = SqliteFile::new();
        let url = file.url();
        drop(SqliteTaskStore::new(&url).await.unwrap());
        drop_fingerprint_sqlite(&url, "idempotency_keys").await;
        earlier_release_sqlite(&url, "idempotency_keys", None).await;

        let store = SqliteTaskStore::new(&url).await.expect("adds the column");
        assert_eq!(
            claim(&store, "m1", "t2", &B).await,
            IdempotencyClaim::Replay(TaskId::new("t1"))
        );
        store.release_idempotency_key(KEY).await.unwrap();
        binds(&store).await;
    }

    #[tokio::test]
    async fn tenant_sqlite_keys_of_an_earlier_release_answer_by_message_identity() {
        let file = SqliteFile::new();
        let url = file.url();
        drop(TenantAwareSqliteTaskStore::new(&url).await.unwrap());
        drop_fingerprint_sqlite(&url, "tenant_idempotency_keys").await;
        earlier_release_sqlite(&url, "tenant_idempotency_keys", Some("acme")).await;

        let store = TenantAwareSqliteTaskStore::new(&url)
            .await
            .expect("adds the column");
        TenantContext::scope("acme", async {
            assert_eq!(
                claim(&store, "m1", "t2", &B).await,
                IdempotencyClaim::Replay(TaskId::new("t1"))
            );
            store.release_idempotency_key(KEY).await.unwrap();
            binds(&store).await;
        })
        .await;
    }
}
