// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The SQLite outbox against the contract, across a reopen of its file, and
//! with its bodies sealed.

#![cfg(feature = "sqlite")]

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use a2a_protocol_types::error::{A2aError, A2aResult};
use a2a_protocol_types::task::TaskState;

use super::contract::{self, delivery};
use super::*;
use crate::push::PushConfigCipher;

#[tokio::test]
async fn the_sqlite_outbox_keeps_the_contract() {
    contract::run_all(|| async { SqlitePushOutbox::new("sqlite::memory:").await.unwrap() }).await;
}

/// A file outbox in the system's temporary directory, removed on drop.
struct TempDb(std::path::PathBuf);

impl TempDb {
    fn new(name: &str) -> Self {
        Self(std::env::temp_dir().join(format!(
            "a2a-outbox-{name}-{}-{}.db",
            std::process::id(),
            uuid::Uuid::new_v4()
        )))
    }

    fn url(&self) -> String {
        format!("sqlite://{}", self.0.display())
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

/// What one process recorded, another opening the same file claims, with
/// the same delivery id: the restart the outbox exists for.
#[tokio::test]
async fn rows_outlive_the_outbox_that_recorded_them() {
    let db = TempDb::new("reopen");
    let row = delivery("t", "a", TaskState::Completed);
    let id = row.delivery_id.clone();
    {
        let first = SqlitePushOutbox::new(&db.url()).await.unwrap();
        first.record(vec![row], 10).await.unwrap();
        // Claimed and then the process "stops": its lease runs out (zero).
        first.claim("gone", 10, Duration::ZERO).await.unwrap();
        first.pool.close().await;
    }
    let second = SqlitePushOutbox::new(&db.url()).await.unwrap();
    let claimed = second
        .claim("next", 10, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].delivery.delivery_id, id);
    assert_eq!(claimed[0].delivery.tenant, "t");
    assert!(claimed[0].delivery.ends_turn);
    second.pool.close().await;
}

/// A cipher that prefixes the context it sealed under and refuses to open
/// under any other: enough to see the body is sealed and bound to its row.
struct Bound;

impl PushConfigCipher for Bound {
    fn seal<'a>(
        &'a self,
        plaintext: Vec<u8>,
        context: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = A2aResult<Vec<u8>>> + Send + 'a>> {
        Box::pin(async move {
            let mut sealed = u32::try_from(context.len()).unwrap().to_be_bytes().to_vec();
            sealed.extend_from_slice(context);
            sealed.extend(plaintext.iter().map(|b| b ^ 0x5a));
            Ok(sealed)
        })
    }

    fn open<'a>(
        &'a self,
        sealed: Vec<u8>,
        context: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = A2aResult<Vec<u8>>> + Send + 'a>> {
        Box::pin(async move {
            let len = usize::try_from(u32::from_be_bytes(sealed[..4].try_into().unwrap())).unwrap();
            if &sealed[4..4 + len] != context {
                return Err(A2aError::internal("sealed under another context"));
            }
            Ok(sealed[4 + len..].iter().map(|b| b ^ 0x5a).collect())
        })
    }
}

/// With a cipher the body is stored sealed, not as the event's JSON, and
/// comes back as it went in.
#[tokio::test]
async fn a_sealed_body_is_not_stored_as_json_and_opens() {
    let outbox = SqlitePushOutbox::new("sqlite::memory:")
        .await
        .unwrap()
        .with_cipher(Arc::new(Bound));
    let row = delivery("t", "a", TaskState::Working);
    let event = row.event.clone();
    outbox.record(vec![row], 10).await.unwrap();
    let stored: String = sqlx::query_scalar("SELECT event FROM a2a_push_outbox")
        .fetch_one(&outbox.pool)
        .await
        .unwrap();
    assert!(stored.starts_with("a2a-sealed:v1:"), "{stored}");
    assert!(!stored.contains("TASK_STATE_WORKING"));
    let claimed = outbox
        .claim("me", 10, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(&claimed[0].delivery.event).unwrap(),
        serde_json::to_value(&event).unwrap()
    );
}

/// A sealed body moved to another row does not open there; a sealed body
/// without a cipher, or a plain one with a cipher, is refused: such a row is
/// skipped by the claim, and kept.
#[tokio::test]
async fn a_body_opens_only_in_its_own_row_and_with_its_own_kind_of_store() {
    let sealed = SqlitePushOutbox::new("sqlite::memory:")
        .await
        .unwrap()
        .with_cipher(Arc::new(Bound));
    sealed
        .record(
            vec![
                delivery("t", "a", TaskState::Working),
                delivery("t", "b", TaskState::Working),
            ],
            10,
        )
        .await
        .unwrap();
    sqlx::query(
        "UPDATE a2a_push_outbox SET event = (SELECT event FROM a2a_push_outbox WHERE config_id = 'b')
         WHERE config_id = 'a'",
    )
    .execute(&sealed.pool)
    .await
    .unwrap();
    let claimed = sealed.claim("me", 10, Duration::ZERO).await.unwrap();
    assert_eq!(
        claimed
            .iter()
            .map(|c| c.delivery.config_id.as_str())
            .collect::<Vec<_>>(),
        ["b"],
        "the moved body is skipped, and does not stop the other"
    );

    let plain = SqlitePushOutbox::from_pool(sealed.pool.clone())
        .await
        .unwrap();
    assert!(
        plain
            .claim("me", 10, Duration::ZERO)
            .await
            .unwrap()
            .is_empty(),
        "no cipher"
    );

    let unsealed = SqlitePushOutbox::new("sqlite::memory:").await.unwrap();
    unsealed
        .record(vec![delivery("t", "a", TaskState::Working)], 10)
        .await
        .unwrap();
    let with_cipher = SqlitePushOutbox::from_pool(unsealed.pool.clone())
        .await
        .unwrap()
        .with_cipher(Arc::new(Bound));
    assert!(
        with_cipher
            .claim("me", 10, Duration::ZERO)
            .await
            .unwrap()
            .is_empty(),
        "unsealed"
    );
    assert_eq!(unsealed.pending().await.unwrap(), 1, "skipped, not deleted");
}

#[tokio::test]
async fn the_sqlite_outbox_shows_whether_it_seals() {
    let outbox = SqlitePushOutbox::new("sqlite::memory:").await.unwrap();
    assert!(format!("{outbox:?}").contains("Body { sealed: false }"));
    let outbox = outbox.with_cipher(Arc::new(Bound));
    assert!(format!("{outbox:?}").contains("Body { sealed: true }"));
}

/// A reservation outlives the process that made it: the file, reopened, lists
/// it as held and arming it from there makes its row claimable. This is the
/// state a crash between "reserve" and "arm" leaves behind (audit H14).
#[tokio::test]
async fn a_reservation_outlives_the_outbox_that_made_it() {
    let db = TempDb::new("reserved");
    let row = delivery("t", "a", TaskState::Working);
    let id = row.delivery_id.clone();
    {
        let first = SqlitePushOutbox::new(&db.url()).await.unwrap();
        first
            .reserve("r1", 9, vec![row], 10, Duration::ZERO)
            .await
            .unwrap();
        assert!(
            first
                .claim("x", 10, Duration::from_secs(60))
                .await
                .unwrap()
                .is_empty()
        );
        first.pool.close().await;
    }
    let second = SqlitePushOutbox::new(&db.url()).await.unwrap();
    let held = second.held(10).await.unwrap();
    assert_eq!(held.len(), 1);
    assert_eq!((held[0].reservation.as_str(), held[0].log_seq), ("r1", 9));
    assert_eq!(second.arm("r1").await.unwrap(), 1);
    let claimed = second
        .claim("y", 10, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(claimed[0].delivery.delivery_id, id);
}

/// A table an earlier build created, without the two-phase columns, is
/// upgraded in place and its rows stay armed.
#[tokio::test]
async fn a_table_without_the_reservation_columns_is_upgraded() {
    let db = TempDb::new("upgrade");
    let pool = crate::sqlite_pool::sqlite_pool(&db.url()).await.unwrap();
    sqlx::query(
        "CREATE TABLE a2a_push_outbox (
            seq INTEGER PRIMARY KEY AUTOINCREMENT, delivery_id TEXT NOT NULL UNIQUE,
            tenant TEXT NOT NULL, caller TEXT, task_id TEXT NOT NULL, config_id TEXT NOT NULL,
            event TEXT NOT NULL, ends_turn INTEGER NOT NULL, attempts INTEGER NOT NULL DEFAULT 0,
            recorded_ms INTEGER NOT NULL, due_ms INTEGER NOT NULL, owner TEXT, lease_ms INTEGER)",
    )
    .execute(&pool)
    .await
    .unwrap();
    let old = delivery("t", "a", TaskState::Working);
    let body = serde_json::to_string(&old.event).unwrap();
    sqlx::query(
        "INSERT INTO a2a_push_outbox (delivery_id, tenant, task_id, config_id, event, ends_turn,
            recorded_ms, due_ms) VALUES (?1, 't', 't1', 'a', ?2, 0, 0, 0)",
    )
    .bind(&old.delivery_id)
    .bind(body)
    .execute(&pool)
    .await
    .unwrap();

    let outbox = SqlitePushOutbox::from_pool(pool).await.unwrap();
    // Opening it again changes nothing: the counts are made once.
    SqlitePushOutbox::from_pool(outbox.pool.clone())
        .await
        .unwrap();
    // The counts were made from the rows there: the old row fills a quota of
    // one for its tenant, and for the total.
    let one = outbox
        .clone()
        .with_quota(crate::push::OutboxQuota::new(1, 1 << 20).with_total(2, 1 << 20));
    let full = one
        .record(vec![delivery("t", "b", TaskState::Working)], usize::MAX)
        .await;
    assert!(
        full.as_ref().is_err_and(crate::push::is_outbox_full),
        "{full:?}"
    );
    one.record(vec![delivery("u", "b", TaskState::Working)], usize::MAX)
        .await
        .expect("another tenant, under the total");
    let total = one
        .record(vec![delivery("v", "b", TaskState::Working)], usize::MAX)
        .await;
    assert!(
        total.as_ref().is_err_and(crate::push::is_outbox_full),
        "{total:?}"
    );
    let claimed = outbox
        .claim("me", 10, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(
        claimed.len(),
        2,
        "the row from before the columns existed is armed, beside the new one"
    );
    assert!(outbox.held(10).await.unwrap().is_empty());
}

/// A record made while another connection holds the database's write lock
/// waits for it and lands. Before 2026-11-29 the record's transaction was
/// deferred and read before it wrote, so the other connection's commit made
/// its snapshot stale and the write failed at once with
/// `SQLITE_BUSY_SNAPSHOT` (517), which no busy timeout waits out: the
/// outbox refused a delivery it could have taken. Found as 2 of 3 refusals,
/// the third plain `SQLITE_BUSY` (5), in 160 runs of the killed-replica
/// outbox test under load; here the interleaving is set by hand.
#[tokio::test]
async fn a_record_waits_for_another_writer_instead_of_failing_on_a_stale_snapshot() {
    let db = TempDb::new("busy");
    let outbox = Arc::new(SqlitePushOutbox::new(&db.url()).await.unwrap());
    // A row first, so the record's read of the table has something to see.
    outbox
        .record(vec![delivery("t", "a", TaskState::Working)], 10)
        .await
        .unwrap();
    let other = crate::sqlite_pool::sqlite_pool(&db.url()).await.unwrap();
    let mut writer = other.begin_with("BEGIN IMMEDIATE").await.unwrap();
    sqlx::query("UPDATE a2a_push_outbox SET attempts = attempts")
        .execute(&mut *writer)
        .await
        .unwrap();
    let recording = tokio::spawn({
        let outbox = Arc::clone(&outbox);
        async move {
            outbox
                .record(vec![delivery("t", "b", TaskState::Completed)], 10)
                .await
        }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    writer.commit().await.unwrap();
    let recorded = recording.await.unwrap();
    assert!(recorded.is_ok(), "{recorded:?}");
    assert_eq!(outbox.pending().await.unwrap(), 2);
    other.close().await;
}

/// A corrupt / undecryptable poison-pill row is dead-lettered once and never
/// head-of-line blocks subsequent valid deliveries for the SAME webhook (F-008).
#[tokio::test]
async fn a_poison_pill_row_is_dead_lettered_without_blocking_subsequent_deliveries() {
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
    let outbox = SqlitePushOutbox::new("sqlite::memory:")
        .await
        .unwrap()
        .with_cipher(Arc::new(Bound))
        .with_metrics(Arc::clone(&metrics) as Arc<dyn crate::metrics::Metrics>);

    // Three rows for the EXACT SAME webhook `(tenant, caller, task_id, config_id)`.
    let d1 = delivery("t1", "wh-same", TaskState::Working);
    let d2 = delivery("t1", "wh-same", TaskState::Working);
    let d3 = delivery("t1", "wh-same", TaskState::Completed);
    let (id1, id2, id3) = (
        d1.delivery_id.clone(),
        d2.delivery_id.clone(),
        d3.delivery_id.clone(),
    );
    outbox.record(vec![d1, d2, d3], 10).await.unwrap();

    // Corrupt row 1's ciphertext to simulate key rotation loss or storage corruption.
    sqlx::query("UPDATE a2a_push_outbox SET event = 'a2a-sealed:v1:!!!not-base64!!!' WHERE delivery_id = ?1")
        .bind(&id1)
        .execute(&outbox.pool)
        .await
        .unwrap();

    // First claim encounters poison row 1, quarantines it once, and returns empty.
    let first = outbox.claim("w1", 10, Duration::ZERO).await.unwrap();
    assert!(first.is_empty(), "poison row must not be delivered");
    assert_eq!(outbox.dead_lettered().await.unwrap(), 1);
    assert_eq!(outbox.pending().await.unwrap(), 2);
    assert_eq!(metrics.0.load(Ordering::Relaxed), 1);

    // Next claims deliver valid rows 2 and 3 in FIFO order; poison row 1 is never re-claimed.
    let second = outbox
        .claim("w1", 10, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].delivery.delivery_id, id2);
    outbox.complete(second[0].seq).await.unwrap();

    let third = outbox
        .claim("w1", 10, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(third.len(), 1);
    assert_eq!(third[0].delivery.delivery_id, id3);
    outbox.complete(third[0].seq).await.unwrap();

    assert_eq!(outbox.pending().await.unwrap(), 0);
    assert_eq!(outbox.dead_lettered().await.unwrap(), 1);
    assert_eq!(metrics.0.load(Ordering::Relaxed), 1, "dead-lettered once");
    assert!(
        outbox
            .claim("w1", 10, Duration::ZERO)
            .await
            .unwrap()
            .is_empty()
    );
}

/// A transient cipher unavailability error does NOT permanently dead-letter the row.
#[tokio::test]
async fn a_transient_cipher_error_does_not_dead_letter_the_row() {
    struct FlakyKms;
    impl PushConfigCipher for FlakyKms {
        fn seal<'a>(
            &'a self,
            plain: Vec<u8>,
            _context: &'a [u8],
        ) -> Pin<Box<dyn Future<Output = A2aResult<Vec<u8>>> + Send + 'a>> {
            Box::pin(async move { Ok(plain) })
        }
        fn open<'a>(
            &'a self,
            _sealed: Vec<u8>,
            _context: &'a [u8],
        ) -> Pin<Box<dyn Future<Output = A2aResult<Vec<u8>>> + Send + 'a>> {
            Box::pin(async { Err(A2aError::unavailable("kms temporarily unavailable")) })
        }
    }

    let outbox = SqlitePushOutbox::new("sqlite::memory:")
        .await
        .unwrap()
        .with_cipher(Arc::new(FlakyKms));
    outbox
        .record(vec![delivery("t1", "wh", TaskState::Working)], 10)
        .await
        .unwrap();
    assert!(
        outbox
            .claim("w1", 10, Duration::ZERO)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(outbox.dead_lettered().await.unwrap(), 0);
    assert_eq!(outbox.pending().await.unwrap(), 1);
}

#[tokio::test]
async fn transient_and_config_mismatch_decode_errors_release_lease_immediately() {
    use std::sync::atomic::{AtomicBool, Ordering};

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

    // 1. Transient KMS error inside claim() must immediately release the lease (not hold for 60s).
    let kms = Arc::new(ToggleKms {
        fail_open: AtomicBool::new(true),
    });
    let outbox = SqlitePushOutbox::new("sqlite::memory:")
        .await
        .unwrap()
        .with_cipher(Arc::clone(&kms) as Arc<dyn PushConfigCipher>);
    let d1 = delivery("t1", "wh-kms", TaskState::Working);
    let id1 = d1.delivery_id.clone();
    outbox.record(vec![d1], 10).await.unwrap();

    assert!(
        outbox
            .claim("w1", 10, Duration::from_secs(60))
            .await
            .unwrap()
            .is_empty(),
        "transient decode failure must not return row"
    );
    kms.fail_open.store(false, Ordering::SeqCst);
    let reclaimed = outbox
        .claim("w2", 10, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(
        reclaimed.len(),
        1,
        "row failing Transient decode must be released immediately, not held as a 60s zombie lease"
    );
    assert_eq!(reclaimed[0].delivery.delivery_id, id1);
    outbox.complete(reclaimed[0].seq).await.unwrap();

    // 2. ConfigMismatch (unsealed replica claiming sealed row) must immediately release the lease.
    let d2 = delivery("t1", "wh-mismatch", TaskState::Completed);
    let id2 = d2.delivery_id.clone();
    outbox.record(vec![d2], 10).await.unwrap();
    let misconfigured = SqlitePushOutbox::from_pool(outbox.pool.clone())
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
        "row failing ConfigMismatch must be released immediately so a healthy replica can claim it"
    );
    assert_eq!(healthy[0].delivery.delivery_id, id2);
}

#[tokio::test]
async fn per_tenant_claim_fairness_prevents_noisy_tenant_starvation() {
    let outbox = SqlitePushOutbox::new("sqlite::memory:").await.unwrap();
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
        "quiet tenant must not be starved by noisy tenant backlog (got quiet={quiet_count}, noisy={noisy_count})"
    );
    assert_eq!(noisy_count, 5);
}

#[tokio::test]
async fn renew_seqs_renews_only_specified_active_rows() {
    let outbox = SqlitePushOutbox::new("sqlite::memory:").await.unwrap();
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
    // Wait for dropped_seq's 200ms lease to expire while active_seq stays leased for 60s.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let reclaimed = outbox
        .claim("w2", 10, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(reclaimed.len(), 1);
    assert_eq!(reclaimed[0].seq, dropped_seq);
}

#[tokio::test]
async fn single_slot_refill_prefers_tenant_with_fewer_active_leases() {
    let outbox = SqlitePushOutbox::new("sqlite::memory:").await.unwrap();
    let noisy: Vec<_> = (0..20)
        .map(|i| delivery("noisy-tenant", &format!("n{i}"), TaskState::Working))
        .collect();
    outbox.record(noisy, 10).await.unwrap();

    let initial = outbox
        .claim("worker-1", 10, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(initial.len(), 10);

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
            "SQLite refill {step} must prefer tenant with fewer active leases"
        );
    }
}
