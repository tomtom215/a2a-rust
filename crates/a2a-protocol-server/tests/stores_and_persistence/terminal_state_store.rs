// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Terminal-state stickiness across in-memory and SQLite stores.

#[path = "../support/terminal_state_store.rs"]
mod shared;

use std::sync::Arc;

use a2a_protocol_server::store::{InMemoryTaskStore, TenantAwareInMemoryTaskStore};
use shared::{interrupted_is_not_sticky, racing_terminal_writers_agree, terminal_is_sticky};

#[tokio::test]
async fn in_memory_terminal_is_sticky() {
    terminal_is_sticky(&InMemoryTaskStore::new()).await;
}

#[tokio::test]
async fn in_memory_interrupted_is_not_sticky() {
    interrupted_is_not_sticky(&InMemoryTaskStore::new()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_memory_racing_terminal_writers_agree() {
    racing_terminal_writers_agree(Arc::new(InMemoryTaskStore::new())).await;
}

#[tokio::test]
async fn tenant_in_memory_terminal_is_sticky() {
    terminal_is_sticky(&TenantAwareInMemoryTaskStore::new()).await;
}

#[tokio::test]
async fn tenant_in_memory_interrupted_is_not_sticky() {
    interrupted_is_not_sticky(&TenantAwareInMemoryTaskStore::new()).await;
}

#[cfg(feature = "sqlite")]
mod sqlite {
    use super::*;
    use a2a_protocol_server::store::{SqliteTaskStore, TenantAwareSqliteTaskStore};

    struct TempDb(std::path::PathBuf);

    impl TempDb {
        fn new(tag: &str) -> Self {
            let db = Self(
                std::env::temp_dir().join(format!("a2a-terminal-{tag}-{}.db", std::process::id())),
            );
            db.cleanup();
            db
        }
        fn url(&self) -> String {
            format!("sqlite://{}", self.0.display())
        }
        fn cleanup(&self) {
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
            }
        }
    }

    impl Drop for TempDb {
        fn drop(&mut self) {
            self.cleanup();
        }
    }

    #[tokio::test]
    async fn sqlite_terminal_is_sticky() {
        let db = TempDb::new("sticky");
        terminal_is_sticky(&SqliteTaskStore::new(&db.url()).await.expect("store")).await;
    }

    #[tokio::test]
    async fn sqlite_interrupted_is_not_sticky() {
        let db = TempDb::new("interrupted");
        interrupted_is_not_sticky(&SqliteTaskStore::new(&db.url()).await.expect("store")).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn sqlite_racing_terminal_writers_agree() {
        let db = TempDb::new("race");
        racing_terminal_writers_agree(Arc::new(
            SqliteTaskStore::new(&db.url()).await.expect("store"),
        ))
        .await;
    }

    #[tokio::test]
    async fn tenant_sqlite_terminal_is_sticky() {
        let db = TempDb::new("tenant-sticky");
        terminal_is_sticky(
            &TenantAwareSqliteTaskStore::new(&db.url())
                .await
                .expect("store"),
        )
        .await;
    }

    #[tokio::test]
    async fn tenant_sqlite_interrupted_is_not_sticky() {
        let db = TempDb::new("tenant-interrupted");
        interrupted_is_not_sticky(
            &TenantAwareSqliteTaskStore::new(&db.url())
                .await
                .expect("store"),
        )
        .await;
    }
}
