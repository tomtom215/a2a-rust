// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Spec §13.4 caller data erasure across in-memory and SQLite stores.

#[path = "../support/erase_caller.rs"]
mod shared;

use std::sync::Arc;

use a2a_protocol_server::push::TenantAwareInMemoryPushConfigStore;
use a2a_protocol_server::store::TenantAwareInMemoryTaskStore;
use a2a_protocol_server::store::caller_keys::CallerErasure;
use shared::{alice_is_erased_and_bob_is_not, handler};

#[tokio::test]
async fn erase_caller_removes_a_callers_data_from_the_in_memory_stores() {
    let tasks = Arc::new(TenantAwareInMemoryTaskStore::new());
    let push = Arc::new(TenantAwareInMemoryPushConfigStore::new());
    let h = handler(tasks.clone(), push.clone());
    let erase = Box::pin(async {
        (
            tasks.erase_caller("bearer:alice").await,
            push.erase_caller("bearer:alice").await,
        )
    });
    alice_is_erased_and_bob_is_not(&h, erase).await;
    assert_eq!(
        tasks.erase_caller("bearer:alice").await,
        CallerErasure::default(),
        "a second run finds nothing"
    );
    assert_eq!(tasks.erase_caller("").await, CallerErasure::default());
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn erase_caller_removes_a_callers_data_from_the_sqlite_stores() {
    use a2a_protocol_server::push::TenantAwareSqlitePushConfigStore;
    use a2a_protocol_server::store::TenantAwareSqliteTaskStore;

    let tasks = Arc::new(
        TenantAwareSqliteTaskStore::new("sqlite::memory:")
            .await
            .expect("task store"),
    );
    let push = Arc::new(
        TenantAwareSqlitePushConfigStore::new("sqlite::memory:")
            .await
            .expect("push store"),
    );
    let h = handler(tasks.clone(), push.clone());
    let erase = Box::pin(async {
        (
            tasks.erase_caller("bearer:alice").await.expect("tasks"),
            push.erase_caller("bearer:alice").await.expect("webhooks"),
        )
    });
    alice_is_erased_and_bob_is_not(&h, erase).await;
}
