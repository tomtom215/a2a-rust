// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The PostgreSQL outbox's quota (X4-4) where replicas share it: recorders of
//! one tenant at once, on two pools, admit exactly the quota, and recorders of
//! many tenants exactly the total; a second waits on the first's lock rather
//! than reading the same room; a row an earlier build wrote counts its body;
//! the bound holds across a restart. Run in order from `postgres_tests.rs`,
//! which owns the table.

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

/// Sixteen recorders of sixteen tenants, on two replicas' pools, against a
/// total of five and a tenant quota that would take them all: exactly five
/// rows, and every other recorder refused as full.
pub async fn recorders_of_many_tenants_admit_exactly_the_total(url: &str, a: PostgresPushOutbox) {
    let quota = OutboxQuota::new(5, 1 << 20).with_total(5, 1 << 20);
    let a = a.with_quota(quota);
    let b = PostgresPushOutbox::new(url)
        .await
        .unwrap()
        .with_quota(quota);
    let results = futures_util::future::join_all((0..16).map(|i| {
        let outbox = if i % 2 == 0 { &a } else { &b };
        let row = delivery(&format!("t{i}"), "a", TaskState::Working);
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

/// A recorder for tenant `"t"` waits on `"t"`'s per-tenant advisory lock while
/// another transaction holds it, while a concurrent recorder for a different
/// tenant `"other"` completes immediately without blocking (`F-005`).
pub async fn a_recorder_waits_for_the_quotas_lock(url: &str, a: PostgresPushOutbox) {
    // Prime the replica's pre-allocated global quota lease so subsequent writes
    // run on the per-tenant advisory lock fast path without taking the global
    // `a2a_push_outbox_quota` lock.
    a.record(vec![delivery("seed", "s0", TaskState::Working)], usize::MAX)
        .await
        .expect("prime global lease");

    let holder = sqlx::PgPool::connect(url).await.unwrap();
    let mut tx = holder.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('a2a_push_outbox:t', 0))")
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
    // Until the server shows it waiting on the per-tenant advisory lock.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid
             WHERE l.locktype = 'advisory' AND NOT l.granted
               AND a.query LIKE '%a2a_push_outbox:%'",
        )
        .fetch_one(&holder)
        .await
        .unwrap();
        if waiting > 0 {
            break;
        }
        assert!(
            !recording.is_finished(),
            "the recorder finished while another transaction held tenant t's lock"
        );
        assert!(tokio::time::Instant::now() < deadline, "never waited");
        tokio::task::yield_now().await;
    }
    // Meanwhile, a different tenant proceeds without blocking on tenant t.
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        a.record(vec![delivery("other", "a", TaskState::Working)], usize::MAX),
    )
    .await
    .expect("different tenant must not block on tenant t's lock")
    .expect("other tenant recorded");
    assert!(!recording.is_finished());
    tx.commit().await.unwrap();
    recording
        .await
        .unwrap()
        .expect("recorded once tenant t's lock was free");
    assert_eq!(a.pending().await.unwrap(), 3);
    holder.close().await;
}

/// Thirty-two tenants recording concurrently across two replicas under the
/// default production quota scale without global-lock serialization, preserve
/// exact per-tenant and global trigger counts, and batch multi-row inserts via
/// `unnest` (`F-005`).
pub async fn thirty_two_tenants_scale_concurrently_without_global_lock(
    url: &str,
    a: PostgresPushOutbox,
) {
    let b = PostgresPushOutbox::new(url).await.unwrap();
    // Prime both replicas' global quota leases.
    a.record(
        vec![delivery("warm-a", "w", TaskState::Working)],
        usize::MAX,
    )
    .await
    .unwrap();
    b.record(
        vec![delivery("warm-b", "w", TaskState::Working)],
        usize::MAX,
    )
    .await
    .unwrap();

    // Hold the global lock in a separate session: leased replicas MUST still
    // admit 32 concurrent tenants' batches without touching the global lock!
    let holder = sqlx::PgPool::connect(url).await.unwrap();
    let mut tx = holder.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('a2a_push_outbox_quota', 0))")
        .execute(&mut *tx)
        .await
        .unwrap();

    let results = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        futures_util::future::join_all((0..32).map(|t| {
            let outbox = if t % 2 == 0 { &a } else { &b };
            async move {
                let batch: Vec<_> = (0..8)
                    .map(|i| delivery(&format!("t{t:02}"), &format!("c{i}"), TaskState::Working))
                    .collect();
                outbox.record(batch, usize::MAX).await
            }
        })),
    )
    .await
    .expect("32 leased tenants completed while global lock was held");

    tx.commit().await.unwrap();
    holder.close().await;

    for r in &results {
        assert!(r.is_ok(), "unexpected refusal: {r:?}");
    }
    assert_eq!(a.pending().await.unwrap(), 32 * 8 + 2);
    assert_eq!(
        counts_differ(&a.pool).await,
        0,
        "trigger counts match all 258 rows"
    );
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

/// A backlog of `n` rows over 64 tenants, written in one statement as a
/// replica that keeps no counts would: what the triggers counted equals what a
/// scan of the rows finds, per tenant and in total. The quota's read touches
/// no row of the outbox, so its cost does not grow with the backlog (its plan,
/// from `EXPLAIN`, names only the counts table). Removed in one statement,
/// every count returns to nothing.
pub async fn a_large_backlog_is_counted_and_never_scanned(a: PostgresPushOutbox, n: i64) {
    let body = serde_json::to_string(&delivery("t", "a", TaskState::Working).event).unwrap();
    sqlx::query(
        "INSERT INTO a2a_push_outbox (delivery_id, tenant, task_id, config_id, event, ends_turn)
         SELECT 'q' || g, 'q' || (g % 64), 't1', 'c' || g, $2, FALSE FROM generate_series(1, $1) g",
    )
    .bind(n)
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
        "UPDATE a2a_push_outbox SET tenant = 'moved', bytes = octet_length(event) + 7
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
    let plan: String = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (FORMAT JSON) {}",
        super::postgres::USAGE_READ.replace("$1", "'q1'")
    )))
    .fetch_one(&a.pool)
    .await
    .map(|v: serde_json::Value| v.to_string())
    .unwrap();
    assert!(plan.contains("a2a_push_outbox_usage"), "{plan}");
    assert!(
        !plan.contains("\"Relation Name\":\"a2a_push_outbox\""),
        "the quota's read scans the outbox: {plan}"
    );
    let full = OutboxQuota::new(u64::MAX, u64::MAX).with_total(u64::try_from(n).unwrap(), u64::MAX);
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
async fn counts_differ(pool: &sqlx::PgPool) -> i64 {
    sqlx::query_scalar(
        "WITH r AS (SELECT tenant, COALESCE(bytes, octet_length(event))::BIGINT AS b FROM a2a_push_outbox)
         SELECT COUNT(*) FROM (
             (SELECT 't:' || tenant, COUNT(*), SUM(b) FROM r GROUP BY tenant
              UNION ALL SELECT 'total', COUNT(*), SUM(b) FROM r)
             EXCEPT
             (SELECT scope, rows, bytes FROM a2a_push_outbox_usage WHERE scope LIKE 't:%' AND rows > 0
              UNION ALL SELECT 'total', SUM(rows), SUM(bytes) FROM a2a_push_outbox_usage WHERE scope LIKE 's:%')) d",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}
