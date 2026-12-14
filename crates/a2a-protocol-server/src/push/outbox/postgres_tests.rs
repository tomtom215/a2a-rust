// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The PostgreSQL outbox against a live database (`A2A_TEST_POSTGRES_URL`;
//! `scripts/run_postgres_suites.py` runs it).
//!
//! One test, run in order, because every case uses the one table: the
//! contract on an emptied table each time, two replicas claiming at once,
//! and rows that outlive the pool that recorded them.

#![cfg(feature = "postgres")]

use std::time::Duration;

use a2a_protocol_types::task::TaskState;

use super::contract::{self, delivery};
use super::*;

async fn emptied(url: &str) -> PostgresPushOutbox {
    let outbox = PostgresPushOutbox::new(url).await.expect("outbox");
    crate::store::pg_retry::retry(&crate::metrics::NoopMetrics, || {
        sqlx::query("TRUNCATE a2a_push_outbox").execute(&outbox.pool)
    })
    .await
    .expect("truncate");
    outbox
}

async fn two_replicas_claim_at_once(url: &str) {
    // Two replicas claim at once: every row is claimed by exactly one.
    let a = emptied(url).await;
    let b = PostgresPushOutbox::new(url).await.expect("outbox");
    let rows: Vec<_> = (0..40)
        .map(|i| delivery("", &format!("c{i}"), TaskState::Working))
        .collect();
    a.record(rows, 10).await.unwrap();
    let lease = Duration::from_secs(60);
    let (mine, theirs) = tokio::join!(a.claim("a", 40, lease), b.claim("b", 40, lease));
    let (mine, theirs) = (mine.unwrap(), theirs.unwrap());
    let mut seqs: Vec<i64> = mine.iter().chain(&theirs).map(|c| c.seq).collect();
    seqs.sort_unstable();
    seqs.dedup();
    assert_eq!(seqs.len(), 40, "every row claimed once");
    assert_eq!(mine.len() + theirs.len(), 40, "and no row twice");
}

async fn a_later_row_waits_for_the_other_replicas_claim(url: &str) {
    let lease = Duration::from_secs(60);
    // A webhook's later row is not claimable while its earlier one is
    // claimed by the other replica.
    let a = emptied(url).await;
    let b = PostgresPushOutbox::new(url).await.expect("outbox");
    a.record(
        vec![
            delivery("", "w", TaskState::Working),
            delivery("", "w", TaskState::Completed),
        ],
        10,
    )
    .await
    .unwrap();
    assert_eq!(a.claim("a", 10, lease).await.unwrap().len(), 1);
    assert!(b.claim("b", 10, lease).await.unwrap().is_empty());
}

async fn rows_outlive_the_pool_that_recorded_them(url: &str) {
    let lease = Duration::from_secs(60);
    // What one pool recorded, a new pool claims once the lease is gone.
    let a = emptied(url).await;
    let row = delivery("t", "a", TaskState::Completed);
    let id = row.delivery_id.clone();
    a.record(vec![row], 10).await.unwrap();
    a.claim("gone", 10, Duration::ZERO).await.unwrap();
    a.pool.close().await;
    let later = PostgresPushOutbox::new(url).await.expect("outbox");
    let claimed = later.claim("next", 10, lease).await.unwrap();
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].delivery.delivery_id, id);
    assert!(claimed[0].age < Duration::from_secs(60));
    assert!(format!("{later:?}").starts_with("PostgresPushOutbox"));
}

async fn another_replica_settles_a_stopped_replicas_reservation(url: &str) {
    let lease = Duration::from_secs(60);
    // A replica reserves, then stops: another replica, not the one that
    // reserved, finds the reservation held, arms it, and claims the row, with
    // the delivery id the first replica gave it (audit H14).
    let a = emptied(url).await;
    let row = delivery("t", "a", TaskState::Working);
    let id = row.delivery_id.clone();
    a.reserve("r1", 5, vec![row], 10, Duration::ZERO)
        .await
        .unwrap();
    a.pool.close().await;
    let b = PostgresPushOutbox::new(url).await.expect("outbox");
    assert!(b.claim("b", 10, lease).await.unwrap().is_empty());
    let held = b.held(10).await.unwrap();
    assert_eq!((held[0].reservation.as_str(), held[0].log_seq), ("r1", 5));
    assert_eq!(b.arm("r1").await.unwrap(), 1);
    assert_eq!(
        b.claim("b", 10, lease).await.unwrap()[0]
            .delivery
            .delivery_id,
        id
    );
}

async fn two_replicas_settle_one_reservation(url: &str) {
    // Two replicas settle one reservation at once: arming is idempotent and
    // releasing leaves what is armed.
    let a = emptied(url).await;
    let b = PostgresPushOutbox::new(url).await.expect("outbox");
    a.reserve(
        "r2",
        6,
        vec![delivery("", "a", TaskState::Working)],
        10,
        Duration::ZERO,
    )
    .await
    .unwrap();
    let (armed_a, armed_b) = tokio::join!(a.arm("r2"), b.arm("r2"));
    assert_eq!((armed_a.unwrap(), armed_b.unwrap()), (1, 1));
    b.release("r2").await.unwrap();
    assert_eq!(a.pending().await.unwrap(), 1, "armed rows are not released");
}

const OLD_TABLE_DROPPED_COLUMNS: &[&str] = &[
    "armed",
    "reservation",
    "log_seq",
    "hold_until",
    "bytes",
    "dead_lettered_at",
    "dead_letter_reason",
];

async fn an_older_table_is_upgraded(url: &str) {
    let lease = Duration::from_secs(60);
    // A table an earlier build created, without the two-phase columns, is
    // upgraded in place and its rows are armed.
    let a = emptied(url).await;
    let old = delivery("t", "a", TaskState::Working);
    // An earlier build had no counts for the quota, nor their triggers.
    for statement in [
        "DROP TRIGGER a2a_push_outbox_usage_insert ON a2a_push_outbox",
        "DROP TRIGGER a2a_push_outbox_usage_delete ON a2a_push_outbox",
        "DROP TRIGGER a2a_push_outbox_usage_update ON a2a_push_outbox",
        "DROP TRIGGER a2a_push_outbox_usage_truncate ON a2a_push_outbox",
        "DROP TABLE a2a_push_outbox_usage",
    ] {
        crate::store::pg_retry::retry(&crate::metrics::NoopMetrics, || {
            sqlx::query(statement).execute(&a.pool)
        })
        .await
        .unwrap();
    }
    for column in OLD_TABLE_DROPPED_COLUMNS {
        let drop_column = format!("ALTER TABLE a2a_push_outbox DROP COLUMN {column}");
        crate::store::pg_retry::retry(&crate::metrics::NoopMetrics, || {
            sqlx::query(sqlx::AssertSqlSafe(drop_column.clone())).execute(&a.pool)
        })
        .await
        .unwrap();
    }
    let body = serde_json::to_string(&old.event).unwrap();
    crate::store::pg_retry::retry(&crate::metrics::NoopMetrics, || {
        sqlx::query(
            "INSERT INTO a2a_push_outbox
                (delivery_id, tenant, task_id, config_id, event, ends_turn)
             VALUES ($1, 't', 't1', 'a', $2, FALSE)",
        )
        .bind(&old.delivery_id)
        .bind(&body)
        .execute(&a.pool)
    })
    .await
    .unwrap();
    let upgraded = PostgresPushOutbox::new(url).await.expect("outbox");
    // The counts were made from the rows there: the old row fills a quota of
    // one for its tenant, and for the total.
    let one = upgraded
        .clone()
        .with_quota(OutboxQuota::new(1, 1 << 20).with_total(2, 1 << 20));
    let full = one
        .record(vec![delivery("t", "b", TaskState::Working)], usize::MAX)
        .await;
    assert!(full.as_ref().is_err_and(super::is_outbox_full), "{full:?}");
    one.record(vec![delivery("u", "b", TaskState::Working)], usize::MAX)
        .await
        .expect("another tenant, under the total");
    let total = one
        .record(vec![delivery("v", "b", TaskState::Working)], usize::MAX)
        .await;
    assert!(
        total.as_ref().is_err_and(super::is_outbox_full),
        "{total:?}"
    );
    assert_eq!(upgraded.claim("u", 10, lease).await.unwrap().len(), 2);
    assert!(upgraded.held(10).await.unwrap().is_empty());
}

#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn the_postgres_outbox_keeps_the_contract_across_replicas_and_restarts() {
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");

    contract::run_all(|| emptied(&url)).await;
    two_replicas_claim_at_once(&url).await;
    a_later_row_waits_for_the_other_replicas_claim(&url).await;
    rows_outlive_the_pool_that_recorded_them(&url).await;
    another_replica_settles_a_stopped_replicas_reservation(&url).await;
    two_replicas_settle_one_reservation(&url).await;
    an_older_table_is_upgraded(&url).await;
    a_poison_pill_row_is_dead_lettered_without_blocking_subsequent_deliveries(&url).await;
    transient_and_config_mismatch_decode_errors_release_lease_immediately(&url).await;
    per_tenant_claim_fairness_prevents_noisy_tenant_starvation(&url).await;
    renew_seqs_renews_only_specified_active_rows(&url).await;
    contract::quota::run_all(|q| {
        let url = url.clone();
        async move { emptied(&url).await.with_quota(q) }
    })
    .await;
    quota::recorders_at_once_admit_exactly_the_quota(&url, emptied(&url).await).await;
    quota::recorders_of_many_tenants_admit_exactly_the_total(&url, emptied(&url).await).await;
    quota::a_recorder_waits_for_the_quotas_lock(&url, emptied(&url).await).await;
    quota::thirty_two_tenants_scale_concurrently_without_global_lock(&url, emptied(&url).await)
        .await;
    quota::a_row_an_earlier_build_wrote_counts_its_body(emptied(&url).await).await;
    quota::the_quota_holds_across_a_restart(&url, emptied(&url).await).await;
    quota::a_large_backlog_is_counted_and_never_scanned(emptied(&url).await, 20_000).await;
}

#[cfg(test)]
#[path = "postgres_quota_tests.rs"]
mod quota;

/// A corrupt / undecryptable poison-pill row is dead-lettered once and never
/// head-of-line blocks subsequent valid deliveries for the same webhook (F-008).
async fn a_poison_pill_row_is_dead_lettered_without_blocking_subsequent_deliveries(url: &str) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountDeadLetter(AtomicUsize);
    impl crate::metrics::Metrics for CountDeadLetter {
        fn on_push_delivery(&self, outcome: &str) {
            if outcome == crate::metrics::push_outcome::DEAD_LETTERED {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    let metrics = Arc::new(CountDeadLetter(AtomicUsize::new(0)));
    let outbox = emptied(url)
        .await
        .with_metrics(Arc::clone(&metrics) as Arc<dyn crate::metrics::Metrics>);
    let d1 = delivery("t1", "wh-same", TaskState::Working);
    let d2 = delivery("t1", "wh-same", TaskState::Completed);
    let (id1, id2) = (d1.delivery_id.clone(), d2.delivery_id.clone());
    outbox.record(vec![d1, d2], 10).await.unwrap();

    sqlx::query("UPDATE a2a_push_outbox SET event = '{not-json' WHERE delivery_id = $1")
        .bind(&id1)
        .execute(&outbox.pool)
        .await
        .unwrap();

    assert!(
        outbox
            .claim("w1", 10, Duration::ZERO)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(outbox.dead_lettered().await.unwrap(), 1);
    assert_eq!(outbox.pending().await.unwrap(), 1);
    assert_eq!(metrics.0.load(Ordering::Relaxed), 1);

    let next = outbox
        .claim("w1", 10, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].delivery.delivery_id, id2);
    outbox.complete(next[0].seq).await.unwrap();
    assert_eq!(outbox.pending().await.unwrap(), 0);
    assert_eq!(outbox.dead_lettered().await.unwrap(), 1);
    assert_eq!(metrics.0.load(Ordering::Relaxed), 1);
}

async fn transient_and_config_mismatch_decode_errors_release_lease_immediately(url: &str) {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use a2a_protocol_types::error::{A2aError, A2aResult};

    use crate::push::PushConfigCipher;

    struct ToggleKms {
        fail_open: AtomicBool,
    }
    impl PushConfigCipher for ToggleKms {
        fn seal<'a>(
            &'a self,
            plain: Vec<u8>,
            _context: &'a [u8],
        ) -> Pin<Box<dyn Future<Output = A2aResult<Vec<u8>>> + Send + 'a>> {
            Box::pin(async move { Ok(plain) })
        }
        fn open<'a>(
            &'a self,
            sealed: Vec<u8>,
            _context: &'a [u8],
        ) -> Pin<Box<dyn Future<Output = A2aResult<Vec<u8>>> + Send + 'a>> {
            let fail = self.fail_open.load(Ordering::SeqCst);
            Box::pin(async move {
                if fail {
                    Err(A2aError::unavailable("kms temporarily unavailable"))
                } else {
                    Ok(sealed)
                }
            })
        }
    }

    let kms = Arc::new(ToggleKms {
        fail_open: AtomicBool::new(true),
    });
    let outbox = emptied(url)
        .await
        .with_cipher(Arc::clone(&kms) as Arc<dyn PushConfigCipher>);
    let d1 = delivery("t1", "wh-kms", TaskState::Working);
    let id1 = d1.delivery_id.clone();
    outbox.record(vec![d1], 10).await.unwrap();

    assert!(
        outbox
            .claim("w1", 10, Duration::from_secs(60))
            .await
            .unwrap()
            .is_empty()
    );
    kms.fail_open.store(false, Ordering::SeqCst);
    let reclaimed = outbox
        .claim("w2", 10, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(
        reclaimed.len(),
        1,
        "PG18: Transient decode error must immediately release lease"
    );
    assert_eq!(reclaimed[0].delivery.delivery_id, id1);
    outbox.complete(reclaimed[0].seq).await.unwrap();

    let d2 = delivery("t1", "wh-mismatch", TaskState::Completed);
    let id2 = d2.delivery_id.clone();
    outbox.record(vec![d2], 10).await.unwrap();
    let misconfigured = PostgresPushOutbox::from_pool(outbox.pool.clone())
        .await
        .unwrap();
    assert!(
        misconfigured
            .claim("bad-replica", 10, Duration::from_secs(60))
            .await
            .unwrap()
            .is_empty()
    );
    let healthy = outbox
        .claim("good-replica", 10, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(
        healthy.len(),
        1,
        "PG18: ConfigMismatch decode error must immediately release lease"
    );
    assert_eq!(healthy[0].delivery.delivery_id, id2);
}

async fn per_tenant_claim_fairness_prevents_noisy_tenant_starvation(url: &str) {
    let outbox = emptied(url).await;
    let mut rows = Vec::new();
    for i in 0..40 {
        rows.push(delivery(
            "noisy-tenant",
            &format!("c{i}"),
            TaskState::Working,
        ));
    }
    for i in 0..5 {
        rows.push(delivery(
            "quiet-tenant",
            &format!("q{i}"),
            TaskState::Working,
        ));
    }
    outbox.record(rows, 10).await.unwrap();

    let claimed = outbox
        .claim("worker-1", 10, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(claimed.len(), 10);
    let quiet_count = claimed
        .iter()
        .filter(|c| c.delivery.tenant == "quiet-tenant")
        .count();
    let noisy_count = claimed
        .iter()
        .filter(|c| c.delivery.tenant == "noisy-tenant")
        .count();
    assert_eq!(
        quiet_count, 5,
        "PG18: quiet tenant must not be starved by noisy tenant backlog (got quiet={quiet_count}, noisy={noisy_count})"
    );
    assert_eq!(noisy_count, 5);

    // Continuous 1-slot refill fairness: when noisy-tenant already holds active
    // leases and earlier-seq rows wait, a newly arriving quiet-tenant with 0
    // active leases must win single-slot refills.
    let outbox = emptied(url).await;
    let noisy: Vec<_> = (0..20)
        .map(|i| delivery("noisy-tenant", &format!("n{i}"), TaskState::Working))
        .collect();
    outbox.record(noisy, 10).await.unwrap();
    assert_eq!(
        outbox
            .claim("worker-1", 10, Duration::from_secs(60))
            .await
            .unwrap()
            .len(),
        10
    );
    let quiet: Vec<_> = (0..3)
        .map(|i| delivery("quiet-tenant", &format!("q{i}"), TaskState::Working))
        .collect();
    outbox.record(quiet, 10).await.unwrap();
    for step in 0..3 {
        let refill = outbox
            .claim("worker-1", 1, Duration::from_secs(60))
            .await
            .unwrap();
        assert_eq!(refill.len(), 1);
        assert_eq!(
            refill[0].delivery.tenant, "quiet-tenant",
            "PG18 refill {step} must prefer tenant with fewer active leases"
        );
    }
}

async fn renew_seqs_renews_only_specified_active_rows(url: &str) {
    let outbox = emptied(url).await;
    outbox
        .record(
            vec![
                delivery("t", "a", TaskState::Working),
                delivery("t", "b", TaskState::Working),
            ],
            10,
        )
        .await
        .unwrap();
    let claimed = outbox
        .claim("w1", 10, Duration::from_millis(200))
        .await
        .unwrap();
    assert_eq!(claimed.len(), 2);
    let (active_seq, dropped_seq) = (claimed[0].seq, claimed[1].seq);

    assert_eq!(
        outbox
            .renew_seqs("w1", &[], Duration::from_secs(60))
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        outbox
            .renew_seqs("w1", &[active_seq, active_seq], Duration::from_secs(60))
            .await
            .unwrap(),
        1
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    let reclaimed = outbox
        .claim("w2", 10, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(reclaimed.len(), 1, "PG18: only dropped_seq should expire");
    assert_eq!(reclaimed[0].seq, dropped_seq);
}
