// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Release audit F6: `CancelTask` writes the status and nothing else across
//! in-memory and SQLite stores.

#[path = "../support/cancel_keeps_concurrent_writes.rs"]
mod shared;

use std::sync::Arc;

use a2a_protocol_server::store::InMemoryTaskStore;
use shared::cancel_keeps_the_concurrent_write;

#[tokio::test]
async fn in_memory() {
    cancel_keeps_the_concurrent_write(Arc::new(InMemoryTaskStore::new())).await;
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite() {
    let path = std::env::temp_dir().join(format!("a2a-cancel-delta-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let store =
        a2a_protocol_server::store::SqliteTaskStore::new(&format!("sqlite://{}", path.display()))
            .await
            .expect("store");
    cancel_keeps_the_concurrent_write(Arc::new(store)).await;
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}
