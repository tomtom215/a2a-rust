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

/// A backlog of rows over 64 tenants, written in one statement as a replica
/// that keeps no counts would: what the triggers counted equals what a scan of
/// the rows finds, per tenant and in total. The quota's read touches no row of
/// the outbox (its plan names only the counts table), so its cost does not grow
/// with the backlog. Removed in one statement, every count returns to nothing.
#[tokio::test]
async fn a_large_backlog_is_counted_and_never_scanned() {
    let a = SqlitePushOutbox::new("sqlite::memory:").await.unwrap();
    let body = serde_json::to_string(&delivery("t", "a", TaskState::Working).event).unwrap();
    sqlx::query(
        "WITH RECURSIVE g(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM g WHERE i < 20000)
         INSERT INTO a2a_push_outbox
            (delivery_id, tenant, task_id, config_id, event, ends_turn, recorded_ms, due_ms)
         SELECT 'q' || i, 'q' || (i % 64), 't1', 'c' || i, ?1, 0, 0, 0 FROM g",
    )
    .bind(&body)
    .execute(&a.pool)
    .await
    .unwrap();
    assert_eq!(
        counts_differ(&a.pool).await,
        0,
        "the counts differ from the rows"
    );
    // No release's own writes change a row's tenant or size once written; an
    // edit by hand, or a later writer, does, and the counts follow it.
    sqlx::query(
        "UPDATE a2a_push_outbox SET tenant = 'moved', bytes = length(CAST(event AS BLOB)) + 7
         WHERE delivery_id LIKE 'q1%'",
    )
    .execute(&a.pool)
    .await
    .unwrap();
    assert_eq!(
        counts_differ(&a.pool).await,
        0,
        "an update's counts differ from the rows"
    );
    reads_the_counts_only(&a.pool).await;
    let full = OutboxQuota::new(u64::MAX, u64::MAX).with_total(20_000, u64::MAX);
    let pool = a.pool.clone();
    let next = a
        .with_quota(full)
        .record(vec![delivery("t", "b", TaskState::Working)], usize::MAX)
        .await;
    assert!(next.as_ref().is_err_and(is_outbox_full), "{next:?}");
    sqlx::query("DELETE FROM a2a_push_outbox")
        .execute(&pool)
        .await
        .unwrap();
    let left: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM a2a_push_outbox_usage WHERE rows <> 0 OR bytes <> 0",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(left, 0, "a count outlived its rows");
}

/// How many per-tenant counts, and the total, differ from a scan of the rows.
async fn counts_differ(pool: &sqlx::SqlitePool) -> i64 {
    sqlx::query_scalar(
        "WITH r AS (SELECT tenant, COALESCE(bytes, length(CAST(event AS BLOB))) AS b FROM a2a_push_outbox)
         SELECT COUNT(*) FROM (
             SELECT 't:' || tenant, COUNT(*), SUM(b) FROM r GROUP BY tenant
             UNION ALL SELECT '*', COUNT(*), SUM(b) FROM r
             EXCEPT SELECT scope, rows, bytes FROM a2a_push_outbox_usage WHERE rows > 0)",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The quota's read plans the counts table and no row of the outbox.
async fn reads_the_counts_only(pool: &sqlx::SqlitePool) {
    let plan: Vec<String> = sqlx::query(sqlx::AssertSqlSafe(format!(
        "EXPLAIN QUERY PLAN {}",
        super::sqlite::USAGE_READ.replace("?1", "'q1'")
    )))
    .fetch_all(pool)
    .await
    .unwrap()
    .iter()
    .map(|r| sqlx::Row::get::<String, _>(r, "detail"))
    .collect();
    assert!(
        plan.iter().any(|d| d.contains("a2a_push_outbox_usage")),
        "{plan:?}"
    );
    assert!(
        plan.iter()
            .all(|d| !d.contains("a2a_push_outbox ") && !d.ends_with("a2a_push_outbox")),
        "the quota's read scans the outbox: {plan:?}"
    );
}
