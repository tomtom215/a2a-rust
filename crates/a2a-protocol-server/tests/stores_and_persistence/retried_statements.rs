// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Idempotency of retried `TaskStore` writes on in-memory and SQLite stores.

#[path = "../support/retried_statements.rs"]
mod shared;

use a2a_protocol_server::store::{InMemoryTaskStore, TenantContext};
use shared::every_write_twice;

/// The stores that need no database: the contract is the trait's, not
/// PostgreSQL's.
#[tokio::test]
async fn the_in_memory_stores_too() {
    every_write_twice(&InMemoryTaskStore::new()).await;
    TenantContext::scope("tenant-a", every_write_twice(&InMemoryTaskStore::new())).await;
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn the_sqlite_stores_too() {
    use a2a_protocol_server::store::SqliteTaskStore;
    every_write_twice(
        &SqliteTaskStore::new("sqlite::memory:")
            .await
            .expect("store"),
    )
    .await;
    let tenant = SqliteTaskStore::new("sqlite::memory:")
        .await
        .expect("store");
    TenantContext::scope("tenant-a", every_write_twice(&tenant)).await;
}
