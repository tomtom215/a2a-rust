// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The SQLite outbox's quota (X4-4) on a file two processes' pools share:
//! recorders at once admit exactly the quota, a row an earlier build wrote
//! counts its body, and the bound holds across a reopen.

#![cfg(feature = "sqlite")]

use a2a_protocol_types::task::TaskState;

use super::contract::{self, delivery};
use super::{OutboxQuota, PushOutbox, SqlitePushOutbox, is_outbox_full};

/// A database file, removed on drop.
struct File(std::path::PathBuf);

impl File {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("a2a-outbox-quota-{}.db", uuid::Uuid::new_v4())))
    }
    fn url(&self) -> String {
        format!("sqlite://{}?mode=rwc", self.0.display())
    }
}

impl Drop for File {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

#[tokio::test]
async fn the_sqlite_outbox_keeps_the_quota_contract() {
    contract::quota::run_all(|q| async move {
        SqlitePushOutbox::new("sqlite::memory:")
            .await
            .unwrap()
            .with_quota(q)
    })
    .await;
}

/// Sixteen recorders of one tenant on two pools over one file, against a
/// quota of five: exactly five rows; every other recorder refused as full.
#[tokio::test]
async fn recorders_at_once_admit_exactly_the_quota() {
    let f = File::new();
    let quota = OutboxQuota::new(5, 1 << 20);
    let a = SqlitePushOutbox::new(&f.url())
        .await
        .unwrap()
        .with_quota(quota);
    let b = SqlitePushOutbox::new(&f.url())
        .await
        .unwrap()
        .with_quota(quota);
    let results = futures_util::future::join_all((0..16).map(|i| {
        let outbox = if i % 2 == 0 { &a } else { &b };
        let row = delivery("t", &format!("c{i}"), TaskState::Working);
        async move { outbox.record(vec![row], usize::MAX).await }
    }))
    .await;
    let taken = results.iter().filter(|r| r.is_ok()).count();
    let full = results
        .iter()
        .filter(|r| r.as_ref().is_err_and(is_outbox_full))
        .count();
    assert_eq!((taken, full), (5, 11), "{results:?}");
    assert_eq!(a.pending().await.unwrap(), 5);
}

/// A row an earlier build wrote has no `bytes`: its body's length counts.
#[tokio::test]
async fn a_row_an_earlier_build_wrote_counts_its_body() {
    let f = File::new();
    let a = SqlitePushOutbox::new(&f.url()).await.unwrap();
    let old = delivery("t", "a", TaskState::Working);
    let body = serde_json::to_string(&old.event).unwrap();
    sqlx::query(
        "INSERT INTO a2a_push_outbox
            (delivery_id, tenant, task_id, config_id, event, ends_turn, recorded_ms, due_ms)
         VALUES (?1, 't', 't1', 'a', ?2, 0, 0, 0)",
    )
    .bind(&old.delivery_id)
    .bind(&body)
    .execute(&a.pool)
    .await
    .unwrap();
    let len = u64::try_from(body.len()).unwrap();
    let a = a.with_quota(OutboxQuota::new(100, len));
    let next = a
        .record(vec![delivery("t", "b", TaskState::Working)], usize::MAX)
        .await;
    assert!(next.as_ref().is_err_and(is_outbox_full), "{next:?}");
}

/// What the rows hold is the use: the file reopened reads it back.
#[tokio::test]
async fn the_quota_holds_across_a_reopen() {
    let f = File::new();
    let quota = OutboxQuota::new(1, 1 << 20);
    {
        let a = SqlitePushOutbox::new(&f.url())
            .await
            .unwrap()
            .with_quota(quota);
        a.record(vec![delivery("t", "a", TaskState::Working)], usize::MAX)
            .await
            .unwrap();
        a.pool.close().await;
    }
    let reopened = SqlitePushOutbox::new(&f.url())
        .await
        .unwrap()
        .with_quota(quota);
    let next = reopened
        .record(vec![delivery("t", "b", TaskState::Working)], usize::MAX)
        .await;
    assert!(next.as_ref().is_err_and(is_outbox_full), "{next:?}");
}
