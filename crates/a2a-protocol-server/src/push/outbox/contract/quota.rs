// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The quota every store keeps (X4-4): hard bounds on rows and bytes, per
//! tenant and in total, refused whole and marked, never dropped; headroom for
//! endings under each; one tenant's backlog does not refuse another's below
//! the total; a recording no empty outbox could hold refused for good; a
//! recording made again after a reply was lost is not refused; and room comes
//! back as rows are done.

use a2a_protocol_types::task::TaskState;

use super::super::{OutboxQuota, PushOutbox, is_outbox_full, is_outbox_oversized};
use super::{HOUR, delivery, ids};

/// The stored length of a delivery's body: its event as JSON.
fn body_len(state: TaskState) -> u64 {
    let d = delivery("", "a", state);
    u64::try_from(serde_json::to_string(&d.event).unwrap().len()).unwrap()
}

/// Rows past the quota are refused whole, with the marked error; nothing of a
/// refused recording or reservation is kept.
pub async fn the_quota_is_a_hard_bound_refused_whole(outbox: &dyn PushOutbox) {
    assert_eq!(outbox.quota(), Some(OutboxQuota::new(2, 1 << 20)));
    for config in ["a", "b"] {
        let row = delivery("t", config, TaskState::Working);
        outbox.record(vec![row], usize::MAX).await.unwrap();
    }
    let past = outbox
        .record(vec![delivery("t", "c", TaskState::Working)], usize::MAX)
        .await
        .expect_err("past the quota");
    assert!(is_outbox_full(&past), "{past:?}");
    assert_eq!(outbox.pending().await.unwrap(), 2);
    if outbox.supports_reservations() {
        let refused = outbox
            .reserve(
                "r",
                7,
                vec![delivery("t", "c", TaskState::Working)],
                usize::MAX,
                HOUR,
            )
            .await
            .expect_err("a reservation past the quota");
        assert!(is_outbox_full(&refused), "{refused:?}");
        assert!(
            outbox
                .held_for_task("t", None, "t1")
                .await
                .unwrap()
                .is_empty(),
            "nothing reserved"
        );
    }
    assert_eq!(outbox.pending().await.unwrap(), 2);
}

/// A recording of several rows that fits only in part is refused whole: the
/// row the per-webhook bound dropped for it is back.
pub async fn a_refused_recording_drops_nothing(outbox: &dyn PushOutbox) {
    let (a, c) = (
        delivery("t", "a", TaskState::Working),
        delivery("t", "c", TaskState::Working),
    );
    let (a_id, c_id) = (a.delivery_id.clone(), c.delivery_id.clone());
    outbox.record(vec![a, c], 1).await.unwrap();
    // `b` would drop `a` (one row per webhook); `d` is past the quota of 2.
    let both = vec![
        delivery("t", "a", TaskState::Working),
        delivery("t", "d", TaskState::Working),
    ];
    let refused = outbox.record(both, 1).await.expect_err("past the quota");
    assert!(is_outbox_full(&refused), "{refused:?}");
    // The row it did write, behind `a` on the same webhook, is gone too.
    assert_eq!(outbox.pending().await.unwrap(), 2, "nothing of it is kept");
    let mut claimed = ids(&outbox.claim("me", 10, HOUR).await.unwrap());
    claimed.sort();
    let mut kept = vec![a_id, c_id];
    kept.sort();
    assert_eq!(claimed, kept, "the dropped row is back");
}

/// Endings may use the headroom, and no more; ordinary rows may not use it.
pub async fn endings_use_their_headroom_and_no_more(outbox: &dyn PushOutbox) {
    for config in ["a", "b"] {
        let row = delivery("t", config, TaskState::Working);
        outbox.record(vec![row], usize::MAX).await.unwrap();
    }
    let ordinary = outbox
        .record(vec![delivery("t", "c", TaskState::Working)], usize::MAX)
        .await;
    assert!(ordinary.as_ref().is_err_and(is_outbox_full), "{ordinary:?}");
    let ending = delivery("t", "c", TaskState::Completed);
    assert!(ending.ends_turn);
    outbox.record(vec![ending], usize::MAX).await.unwrap();
    let second = outbox
        .record(vec![delivery("t", "d", TaskState::Failed)], usize::MAX)
        .await;
    assert!(second.as_ref().is_err_and(is_outbox_full), "{second:?}");
    assert_eq!(outbox.pending().await.unwrap(), 3);
}

/// Bytes are bounded as rows are: to exactly the quota, and not one past it.
pub async fn bytes_are_bounded(outbox: &dyn PushOutbox) {
    for config in ["a", "b"] {
        let row = delivery("t", config, TaskState::Working);
        outbox.record(vec![row], usize::MAX).await.unwrap();
    }
    let past = outbox
        .record(vec![delivery("t", "c", TaskState::Working)], usize::MAX)
        .await;
    assert!(past.as_ref().is_err_and(is_outbox_full), "{past:?}");
    assert_eq!(outbox.pending().await.unwrap(), 2);
}

/// One tenant at its quota refuses nothing of another's.
pub async fn tenants_are_bounded_apart(outbox: &dyn PushOutbox) {
    for config in ["a", "b"] {
        let row = delivery("full", config, TaskState::Working);
        outbox.record(vec![row], usize::MAX).await.unwrap();
    }
    for config in ["a", "b"] {
        let row = delivery("other", config, TaskState::Working);
        outbox.record(vec![row], usize::MAX).await.unwrap();
    }
    assert_eq!(outbox.pending().await.unwrap(), 4);
}

/// A recording made again, as after a reply lost once it was committed, is
/// not refused at the quota: its rows are there, and kept once.
pub async fn recording_again_at_the_quota_is_not_refused(outbox: &dyn PushOutbox) {
    let rows = vec![
        delivery("t", "a", TaskState::Working),
        delivery("t", "b", TaskState::Working),
    ];
    outbox.record(rows.clone(), usize::MAX).await.unwrap();
    assert_eq!(outbox.record(rows, usize::MAX).await.unwrap(), 0);
    assert_eq!(outbox.pending().await.unwrap(), 2);
}

/// A row done leaves room for the next.
pub async fn room_comes_back_as_rows_are_done(outbox: &dyn PushOutbox) {
    for config in ["a", "b"] {
        let row = delivery("t", config, TaskState::Working);
        outbox.record(vec![row], usize::MAX).await.unwrap();
    }
    let next = delivery("t", "c", TaskState::Working);
    assert!(
        outbox
            .record(vec![next.clone()], usize::MAX)
            .await
            .is_err_and(|e| is_outbox_full(&e))
    );
    let seq = outbox.claim("me", 1, HOUR).await.unwrap()[0].seq;
    outbox.complete(seq).await.unwrap();
    outbox.record(vec![next], usize::MAX).await.unwrap();
    assert_eq!(outbox.pending().await.unwrap(), 2);
}

/// A recording that would pass the quota with nothing else held is refused
/// as oversized, every time, and nothing of it is kept: no room will be made
/// for it. Until 2026-12-04 a tenant that held nothing took it, and the bound
/// was exceeded by it. An ending may use its headroom, and no more.
pub async fn a_recording_no_room_could_hold_is_refused_for_good(outbox: &dyn PushOutbox) {
    for _ in 0..2 {
        let refused = outbox
            .record(vec![delivery("t", "a", TaskState::Working)], usize::MAX)
            .await;
        assert!(
            refused.as_ref().is_err_and(is_outbox_oversized),
            "{refused:?}"
        );
        assert_eq!(outbox.pending().await.unwrap(), 0, "nothing of it kept");
    }
    if outbox.supports_reservations() {
        let refused = outbox
            .reserve(
                "r",
                7,
                vec![delivery("t", "a", TaskState::Working)],
                usize::MAX,
                HOUR,
            )
            .await;
        assert!(
            refused.as_ref().is_err_and(is_outbox_oversized),
            "{refused:?}"
        );
        assert!(
            outbox
                .held_for_task("t", None, "t1")
                .await
                .unwrap()
                .is_empty()
        );
    }
}

/// Three rows of one recording into a tenant quota of two rows: its own rows
/// pass it, so it is oversized, not full.
pub async fn a_recording_past_its_tenants_rows_is_oversized(outbox: &dyn PushOutbox) {
    let rows = (0..3)
        .map(|i| delivery("u", &format!("c{i}"), TaskState::Working))
        .collect();
    let three = outbox.record(rows, usize::MAX).await;
    assert!(three.as_ref().is_err_and(is_outbox_oversized), "{three:?}");
    assert_eq!(outbox.pending().await.unwrap(), 0);
}

/// Every tenant's rows together are bounded by the total: a tenant holding
/// nothing is refused while others hold it, as full, and fits once a row is
/// done. An ending uses the total's headroom, and no more.
pub async fn the_total_bounds_every_tenant_together(outbox: &dyn PushOutbox) {
    for tenant in ["t", "u"] {
        let row = delivery(tenant, "a", TaskState::Working);
        outbox.record(vec![row], usize::MAX).await.unwrap();
    }
    let third = outbox
        .record(vec![delivery("v", "a", TaskState::Working)], usize::MAX)
        .await;
    assert!(third.as_ref().is_err_and(is_outbox_full), "{third:?}");
    // The total's headroom: one ending, not two.
    outbox
        .record(vec![delivery("v", "e", TaskState::Completed)], usize::MAX)
        .await
        .expect("an ending in the total's headroom");
    let past = outbox
        .record(vec![delivery("w", "e", TaskState::Completed)], usize::MAX)
        .await;
    assert!(past.as_ref().is_err_and(is_outbox_full), "{past:?}");
    assert_eq!(outbox.pending().await.unwrap(), 3);
    let seq = outbox.claim("me", 1, HOUR).await.unwrap()[0].seq;
    outbox.complete(seq).await.unwrap();
    outbox
        .record(vec![delivery("w", "e", TaskState::Completed)], usize::MAX)
        .await
        .expect("room came back");
}

/// One recording whose own rows pass the total is oversized, though each
/// tenant's quota would take it.
pub async fn a_recording_past_the_total_is_oversized(outbox: &dyn PushOutbox) {
    let rows = (0..3)
        .map(|i| delivery("t", &format!("c{i}"), TaskState::Working))
        .collect();
    let refused = outbox.record(rows, usize::MAX).await;
    assert!(
        refused.as_ref().is_err_and(is_outbox_oversized),
        "{refused:?}"
    );
    assert_eq!(outbox.pending().await.unwrap(), 0);
}

/// Many tenants recording in turn, each under its own quota, are bounded
/// together by the total: exactly `total` rows are taken, every one past it
/// refused as full. Done to the last row, the outbox takes exactly `total`
/// again, so what is counted returns to nothing with the rows.
pub async fn many_tenants_fill_the_total_and_drain_to_nothing(outbox: &dyn PushOutbox, total: u64) {
    for round in 0..2 {
        let mut taken = 0u64;
        for i in 0..4 * total {
            let row = delivery(
                &format!("t{}", i % 16),
                &format!("r{round}c{i}"),
                TaskState::Working,
            );
            match outbox.record(vec![row], usize::MAX).await {
                Ok(_) => taken += 1,
                Err(e) => assert!(is_outbox_full(&e), "{e:?}"),
            }
        }
        assert_eq!(taken, total, "round {round}");
        assert_eq!(
            outbox.pending().await.unwrap(),
            usize::try_from(total).unwrap()
        );
        loop {
            let claimed = outbox.claim("me", 64, HOUR).await.unwrap();
            if claimed.is_empty() {
                break;
            }
            for row in claimed {
                outbox.complete(row.seq).await.unwrap();
            }
        }
        assert_eq!(outbox.pending().await.unwrap(), 0, "round {round}");
    }
}

/// Every quota rule, on a fresh outbox each with the quota it states: `fresh`
/// makes one keeping the quota it is given.
pub async fn run_all<F, Fut, O>(fresh: F)
where
    F: Fn(OutboxQuota) -> Fut,
    Fut: std::future::Future<Output = O>,
    O: PushOutbox,
{
    let rows2 = OutboxQuota::new(2, 1 << 20);
    the_quota_is_a_hard_bound_refused_whole(&fresh(rows2).await).await;
    a_refused_recording_drops_nothing(&fresh(rows2).await).await;
    let headroom = rows2.with_ending_headroom(1, 1 << 20);
    endings_use_their_headroom_and_no_more(&fresh(headroom).await).await;
    let two_bodies = 2 * body_len(TaskState::Working);
    bytes_are_bounded(&fresh(OutboxQuota::new(100, two_bodies)).await).await;
    tenants_are_bounded_apart(&fresh(rows2).await).await;
    recording_again_at_the_quota_is_not_refused(&fresh(rows2).await).await;
    room_comes_back_as_rows_are_done(&fresh(rows2).await).await;
    let one_body =
        OutboxQuota::new(2, body_len(TaskState::Working) - 1).with_ending_headroom(0, 1 << 20);
    a_recording_no_room_could_hold_is_refused_for_good(&fresh(one_body).await).await;
    a_recording_past_its_tenants_rows_is_oversized(&fresh(rows2).await).await;
    let total = OutboxQuota::new(10, 1 << 20)
        .with_ending_headroom(10, 1 << 20)
        .with_total(2, 1 << 20)
        .with_total_ending_headroom(1, 1 << 20);
    the_total_bounds_every_tenant_together(&fresh(total).await).await;
    a_recording_past_the_total_is_oversized(
        &fresh(OutboxQuota::new(10, 1 << 20).with_total(2, 1 << 20)).await,
    )
    .await;
    // The total binds by rows, and then by bytes, before any tenant's quota.
    let by_rows = OutboxQuota::new(8, 1 << 20).with_total(40, 1 << 30);
    many_tenants_fill_the_total_and_drain_to_nothing(&fresh(by_rows).await, 40).await;
    let by_bytes = OutboxQuota::new(8, 1 << 20).with_total(1000, 30 * body_len(TaskState::Working));
    many_tenants_fill_the_total_and_drain_to_nothing(&fresh(by_bytes).await, 30).await;
}
