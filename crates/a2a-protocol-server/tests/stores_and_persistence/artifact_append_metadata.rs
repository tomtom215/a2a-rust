// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Metadata an artifact chunk carries when it is appended is kept across
//! in-memory and SQLite stores.

#[path = "../support/artifact_append_metadata.rs"]
mod shared;

use std::sync::Arc;

use a2a_protocol_server::store::InMemoryTaskStore;
use shared::keeps_appended_metadata;

#[tokio::test]
async fn the_in_memory_store_keeps_appended_metadata() {
    keeps_appended_metadata(Arc::new(InMemoryTaskStore::new())).await;
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn the_sqlite_store_keeps_appended_metadata() {
    let store = a2a_protocol_server::store::SqliteTaskStore::new("sqlite::memory:")
        .await
        .expect("store");
    keeps_appended_metadata(Arc::new(store)).await;
}

#[cfg(all(feature = "sqlite", feature = "encryption"))]
#[tokio::test]
async fn the_encrypted_sqlite_store_keeps_appended_metadata() {
    use a2a_protocol_server::store::encrypted::{
        AES_256_KEY_LEN, Aes256GcmCipher, EncryptedTaskStore,
    };
    let inner = a2a_protocol_server::store::SqliteTaskStore::new("sqlite::memory:")
        .await
        .expect("store");
    let cipher = Arc::new(Aes256GcmCipher::new("k1", [3; AES_256_KEY_LEN]).expect("cipher"));
    keeps_appended_metadata(Arc::new(EncryptedTaskStore::new(inner, cipher))).await;
}
