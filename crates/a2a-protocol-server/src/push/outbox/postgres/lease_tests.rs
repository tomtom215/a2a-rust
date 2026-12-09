// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Deterministic unit tests for [`LeaseState`] in-flight reservation tracking,
//! refill freeze snapshots, and cancellation-safe RAII guards (`F-005`).

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::*;

#[test]
fn in_flight_reservations_survive_refill_freeze_and_prevent_cache_overcredit() {
    let state = Arc::new(LeaseState::new());
    let quota = OutboxQuota::default();
    let exp = Instant::now() + Duration::from_secs(30);

    // Initial refill grants 1,000 rows / 4 MiB and hands 500 rows / 2 MiB to T1.
    let t1 = state.install(quota, (1_000, 4 << 20), (500, 2 << 20), exp);
    assert_eq!(state.lock().rows, 500);
    assert_eq!(state.lock().in_flight_rows, 500);

    // T2 cannot fit (wants 600 > 500 remaining), so it freezes the cache before
    // refilling: cached remainder drops to 0 while T1's 500 rows remain counted.
    let snapshot = state.freeze_and_snapshot_in_flight();
    assert_eq!(snapshot, (500, 2 << 20));
    assert_eq!(state.lock().rows, 0);
    assert!(
        state.try_take(quota, 1, 1).is_none(),
        "frozen cache must not hand out reservations during refill"
    );

    // T2 installs a fresh 1,000-row block (DB reserved in_flight + 1,000 = 1,500)
    // and takes 600 rows; total in-flight is now 500 (T1) + 600 (T2) = 1,100.
    let t2 = state.install(quota, (1_000, 4 << 20), (600, 2 << 20), exp);
    assert_eq!(state.lock().rows, 400);
    assert_eq!(state.lock().in_flight_rows, 1_100);

    // T1 settles from an OLD generation: its in-flight 500 rows are released,
    // and its unused rows MUST NOT be credited into T2's new generation.
    t1.settle(100, 1 << 20);
    assert_eq!(state.lock().in_flight_rows, 600);
    assert_eq!(state.lock().rows, 400);

    // T2 settles in the CURRENT generation having inserted 250 of 600 rows:
    // its 350 unused rows return to the cache and in-flight drops to 0.
    t2.settle(250, 1 << 20);
    assert_eq!(state.lock().in_flight_rows, 0);
    assert_eq!(state.lock().in_flight_bytes, 0);
    assert_eq!(state.lock().rows, 750);
    assert_eq!(state.lock().bytes, 3 << 20);
}

#[test]
fn dropped_guard_decrements_in_flight_without_recrediting_ambiguous_rows() {
    let state = Arc::new(LeaseState::new());
    let quota = OutboxQuota::default();
    let exp = Instant::now() + Duration::from_secs(30);

    let g1 = state.install(quota, (1_000, 4 << 20), (300, 1 << 20), exp);
    assert_eq!(state.lock().rows, 700);
    assert_eq!(state.lock().in_flight_rows, 300);

    // Simulate task cancellation mid-await: dropping `g1` without `settle`
    // clears `in_flight` without returning rows whose commit state is unknown.
    drop(g1);
    assert_eq!(state.lock().in_flight_rows, 0);
    assert_eq!(state.lock().in_flight_bytes, 0);
    assert_eq!(state.lock().rows, 700);
    assert_eq!(state.lock().bytes, 3 << 20);

    // A subsequent `try_take` succeeds from the remaining 700 rows and settles cleanly.
    let g2 = state
        .try_take(quota, 200, 512)
        .expect("remaining cached rows");
    assert_eq!(state.lock().rows, 500);
    assert_eq!(state.lock().in_flight_rows, 200);
    g2.settle(0, 0);
    assert_eq!(state.lock().in_flight_rows, 0);
    assert_eq!(state.lock().rows, 700);
}
