// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

#[path = "../support/stale_write_position/mod.rs"]
mod shared;
use shared::*;

use a2a_protocol_server::store::{InMemoryTaskStore, TaskStore};
use std::sync::Arc;

/// Two handlers in one process can share an `InMemoryTaskStore`, and the race
/// is the same one.
#[tokio::test]
async fn in_memory_a_stale_continuation_save_loses_no_event() {
    let store: Arc<dyn TaskStore> = Arc::new(InMemoryTaskStore::new());
    a_stale_continuation_save_loses_no_event(Stores {
        a: Arc::clone(&store),
        b: Arc::clone(&store),
        c: store,
    })
    .await;
}

#[cfg(feature = "sqlite")]
mod sqlite {
    use super::*;
    use a2a_protocol_server::store::SqliteTaskStore;

    /// A database file removed when dropped, with its WAL siblings.
    struct TempDb(std::path::PathBuf);

    impl TempDb {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("a2a-stale-write-{tag}-{}.db", std::process::id()));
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

    async fn store(db: &TempDb) -> Arc<dyn TaskStore> {
        Arc::new(SqliteTaskStore::new(&db.url()).await.expect("store"))
    }

    #[tokio::test]
    async fn sqlite_a_stale_continuation_save_loses_no_event() {
        let db = TempDb::new("continuation");
        a_stale_continuation_save_loses_no_event(Stores {
            a: store(&db).await,
            b: store(&db).await,
            c: store(&db).await,
        })
        .await;
    }
}
