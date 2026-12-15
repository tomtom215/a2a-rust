// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Kill-switch conformance (`conformance::halt`) for the in-memory and SQLite
//! halt stores, through the public API an adopter calls.

#![cfg(feature = "conformance")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use std::sync::Arc;

use a2a_protocol_server::store::{HaltStore, InMemoryHaltStore};
use a2a_swarm::conformance::halt::{check_handlers, check_store};

#[tokio::test]
async fn the_in_memory_halt_store_conforms() {
    let store = InMemoryHaltStore::new();
    let open = move || {
        let store = store.clone();
        async move { Arc::new(store) as Arc<dyn HaltStore> }
    };
    check_store(&open).await.assert_pass();
    check_handlers(&open).await.assert_pass();
}

/// SQLite does not push, so its two push checks are not applicable and
/// replicas learn of a halt by polling; one file, opened afresh by each
/// handle, stands for a restart.
#[cfg(feature = "sqlite")]
#[tokio::test]
async fn the_sqlite_halt_store_conforms() {
    use a2a_swarm::SqliteHaltStore;
    let path = std::env::temp_dir().join(format!("a2a-halt-conformance-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let url = format!("sqlite://{}?mode=rwc", path.display());
    let open = move || {
        let url = url.clone();
        async move { Arc::new(SqliteHaltStore::new(&url).await.expect("open")) as Arc<dyn HaltStore> }
    };
    let store = check_store(&open).await;
    store.assert_pass();
    assert_eq!(
        store.results().len() - store.graded(),
        2,
        "the push checks: {store}"
    );
    check_handlers(&open).await.assert_pass();
    let _ = std::fs::remove_file(&path);
}
