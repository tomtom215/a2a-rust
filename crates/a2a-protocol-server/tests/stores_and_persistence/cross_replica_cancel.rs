// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

#[path = "../support/cross_replica_cancel/mod.rs"]
mod shared;
use shared::*;

use a2a_protocol_server::store::{InMemoryTaskStore, TaskStore};
use std::sync::Arc;

// ── In-memory: one store shared by two handlers ─────────────────────────────

fn in_memory_pair() -> Pair {
    let store: Arc<dyn TaskStore> = Arc::new(InMemoryTaskStore::new());
    pair(Arc::clone(&store), store)
}

#[tokio::test]
async fn in_memory_streaming_cancel_on_the_other_replica_sticks() {
    streaming_cancel_race(in_memory_pair()).await;
}

#[tokio::test]
async fn in_memory_blocking_cancel_on_the_other_replica_sticks() {
    blocking_cancel_race(in_memory_pair()).await;
}

// ── SQLite: two pools on one database file ──────────────────────────────────

#[cfg(feature = "sqlite")]
mod sqlite {
    use super::*;
    use a2a_protocol_server::store::SqliteTaskStore;

    /// A database file removed when dropped, with its WAL siblings.
    struct TempDb(std::path::PathBuf);

    impl TempDb {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("a2a-cross-replica-{tag}-{}.db", std::process::id()));
            let db = Self(path);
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

    async fn sqlite_pair(db: &TempDb) -> Pair {
        let a: Arc<dyn TaskStore> =
            Arc::new(SqliteTaskStore::new(&db.url()).await.expect("store A"));
        let b: Arc<dyn TaskStore> =
            Arc::new(SqliteTaskStore::new(&db.url()).await.expect("store B"));
        pair(a, b)
    }

    #[tokio::test]
    async fn sqlite_streaming_cancel_on_the_other_replica_sticks() {
        let db = TempDb::new("stream");
        streaming_cancel_race(sqlite_pair(&db).await).await;
    }

    #[tokio::test]
    async fn sqlite_blocking_cancel_on_the_other_replica_sticks() {
        let db = TempDb::new("block");
        blocking_cancel_race(sqlite_pair(&db).await).await;
    }
}
