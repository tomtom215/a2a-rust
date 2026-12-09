// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! 64-shard `LISTEN`/`NOTIFY` routing, jittered reconnect/resync, idle
//! `UNLISTEN`, and terminal-status wake tests (`F-012`).

use super::*;

#[test]
fn shard_hashing_spreads_keys_deterministically_across_64_channels() {
    let mut counts = [0usize; super::super::SHARD_COUNT];
    for i in 0..6_400 {
        let k = format!("0:task-{i}");
        let shard = super::super::shard_for_key(&k);
        assert_eq!(shard, super::super::shard_for_key(&k), "deterministic");
        let ch = super::super::channel_for_key(&k);
        assert_eq!(ch, format!("a2a_task_log_{shard}"));
        counts[usize::from(shard)] += 1;
    }
    assert!(
        counts.iter().all(|&c| c > 0),
        "all 64 shards receive keys: {counts:?}"
    );
}

#[test]
fn reconnect_backoff_and_stagger_stay_within_bounds() {
    assert_eq!(
        super::super::reconnect_delay(0, 0.0),
        Duration::from_millis(125)
    );
    assert_eq!(
        super::super::reconnect_delay(0, 0.5),
        Duration::from_millis(250)
    );
    assert_eq!(
        super::super::reconnect_delay(0, 1.0),
        Duration::from_millis(375)
    );
    assert_eq!(
        super::super::reconnect_delay(10, 1.0),
        Duration::from_secs(15)
    );
    assert!(super::super::reconnect_delay(10, 0.0) >= Duration::from_millis(7_500));

    let mut offsets = std::collections::HashSet::new();
    for shard in 0..64u8 {
        let ms = super::super::stagger_offset_ms(shard, 42);
        assert!(ms < 500, "stagger must stay under 500ms: {ms}");
        offsets.insert(ms);
    }
    assert!(offsets.len() >= 32, "shards stagger across the window");
}

/// Terminal status updates (`save_status_delta` and `save`) wake a subscriber
/// on another replica immediately without needing an `append_event` (`F-012`).
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn terminal_status_writes_wake_remote_watchers_without_event_append() {
    let db = Scratch::new("logwake").await;
    let (a, b) = (
        announcing(&db, LogListen::Pool).await,
        announcing(&db, LogListen::Pool).await,
    );
    a.save(&task("parked")).await.unwrap();
    let watch = watch_when_listening(&b, "parked").await;

    let mut canceled = task("parked");
    canceled.status = TaskStatus::new(TaskState::Canceled);
    a.save_status_delta(&canceled).await.unwrap();

    assert_eq!(woken(watch).await, LogWake::Notified);
    db.drop_database().await;
}

/// An idle shard runs `UNLISTEN` after the grace period, releasing its
/// subscription on PostgreSQL until a new waiter registers on that shard (`F-012`).
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn idle_shards_unlisten_after_grace_and_resubscribe_lazily() {
    let db = Scratch::new("logwake").await;
    let pool = db.pool(6).await;
    let notify = super::super::LogNotify::with_unlisten_grace(
        pool.clone(),
        LogListen::Direct(db.url.clone()),
        Duration::from_millis(100),
    );
    let w = notify.watch("", "ephemeral").expect("watching");
    assert_eq!(woken(w).await, LogWake::Resynced);
    // Drop the last watch on this shard and wait until PostgreSQL observes UNLISTEN.
    tokio::time::timeout(GUARD, async {
        loop {
            let unlistened: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity \
                 WHERE datname = current_database() AND query ILIKE 'UNLISTEN%'",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            if unlistened > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("idle shard issued UNLISTEN after grace");
    // Re-watching the same shard must re-issue LISTEN and deliver a fresh Resynced.
    let w2 = notify.watch("", "ephemeral").expect("re-watching");
    assert_eq!(woken(w2).await, LogWake::Resynced);
    let w3 = notify.watch("", "ephemeral").expect("steady watch");
    let ch = super::super::channel_for_key("0:ephemeral");
    sqlx::query("SELECT pg_notify($1, $2)")
        .bind(ch)
        .bind("0:ephemeral")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(woken(w3).await, LogWake::Notified);
    drop(notify);
    db.drop_database().await;
}
