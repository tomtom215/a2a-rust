// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The PostgreSQL outbox's quota (X4-4) where replicas share it: recorders of
//! one tenant at once, on two pools, admit exactly the quota; a second waits
//! on the first's lock rather than reading the same room; a row an earlier
//! build wrote counts its body; the bound holds across a restart. Run in
//! order from `postgres_tests.rs`, which owns the table.

use a2a_protocol_types::task::TaskState;

use super::contract::delivery;
use super::{OutboxQuota, PostgresPushOutbox, PushOutbox, is_outbox_full};

fn body_len() -> u64 {
    let d = delivery("t", "a", TaskState::Working);
    u64::try_from(serde_json::to_string(&d.event).unwrap().len()).unwrap()
}

/// Sixteen recorders of one tenant, on two replicas' pools, against a quota
/// of five: exactly five rows, and every other recorder refused as full.
pub async fn recorders_at_once_admit_exactly_the_quota(url: &str, a: PostgresPushOutbox) {
    let quota = OutboxQuota::new(5, 1 << 20);
    let a = a.with_quota(quota);
    let b = PostgresPushOutbox::new(url)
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

/// A recorder waits on the tenant's lock while another transaction holds it,
/// and records once that one ends: it does not read room another is filling.
pub async fn a_recorder_waits_for_the_tenants_lock(url: &str, a: PostgresPushOutbox) {
    let holder = sqlx::PgPool::connect(url).await.unwrap();
    let mut tx = holder.begin().await.unwrap();
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('a2a_push_outbox_quota:' || $1, 0))",
    )
    .bind("t")
    .execute(&mut *tx)
    .await
    .unwrap();
    let a = std::sync::Arc::new(a);
    let recording = tokio::spawn({
        let a = std::sync::Arc::clone(&a);
        async move {
            a.record(vec![delivery("t", "a", TaskState::Working)], usize::MAX)
                .await
        }
    });
    // Until the server shows it waiting on an advisory lock: a condition, not
    // a length of time.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid
             WHERE l.locktype = 'advisory' AND NOT l.granted
               AND a.query LIKE '%a2a_push_outbox_quota%'",
        )
        .fetch_one(&holder)
        .await
        .unwrap();
        if waiting > 0 {
            break;
        }
        assert!(
            !recording.is_finished(),
            "the recorder finished while another transaction held the tenant's lock"
        );
        assert!(tokio::time::Instant::now() < deadline, "never waited");
        tokio::task::yield_now().await;
    }
    assert!(!recording.is_finished());
    tx.commit().await.unwrap();
    recording
        .await
        .unwrap()
        .expect("recorded once the lock was free");
    assert_eq!(a.pending().await.unwrap(), 1);
    holder.close().await;
}

/// A row an earlier build wrote has no `bytes`: its body's length counts.
pub async fn a_row_an_earlier_build_wrote_counts_its_body(a: PostgresPushOutbox) {
    let old = delivery("t", "a", TaskState::Working);
    let body = serde_json::to_string(&old.event).unwrap();
    crate::store::pg_retry::retry(&crate::metrics::NoopMetrics, || {
        sqlx::query(
            "INSERT INTO a2a_push_outbox (delivery_id, tenant, task_id, config_id, event, ends_turn)
             VALUES ($1, 't', 't1', 'a', $2, FALSE)",
        )
        .bind(&old.delivery_id)
        .bind(&body)
        .execute(&a.pool)
    })
    .await
    .unwrap();
    let a = a.with_quota(OutboxQuota::new(100, body_len()));
    let next = a
        .record(vec![delivery("t", "b", TaskState::Working)], usize::MAX)
        .await;
    assert!(next.as_ref().is_err_and(is_outbox_full), "{next:?}");
}

/// What the rows hold is the use: a restarted replica reads it back.
pub async fn the_quota_holds_across_a_restart(url: &str, a: PostgresPushOutbox) {
    let quota = OutboxQuota::new(1, 1 << 20);
    a.with_quota(quota)
        .record(vec![delivery("t", "a", TaskState::Working)], usize::MAX)
        .await
        .unwrap();
    let restarted = PostgresPushOutbox::new(url)
        .await
        .unwrap()
        .with_quota(quota);
    let next = restarted
        .record(vec![delivery("t", "b", TaskState::Working)], usize::MAX)
        .await;
    assert!(next.as_ref().is_err_and(is_outbox_full), "{next:?}");
}
