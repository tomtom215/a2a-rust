// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The quota every store keeps (X4-4): a hard per-tenant bound on rows and
//! bytes, refused whole and marked, never dropped; headroom for endings; one
//! tenant's backlog does not refuse another's; a recording made again after a
//! reply was lost is not refused; and room comes back as rows are done.

use a2a_protocol_types::task::TaskState;

use super::super::{OutboxQuota, PushOutbox, is_outbox_full};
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

/// A tenant that holds nothing takes one recording larger than its quota, so
/// such an event waits for a backlog to drain, not forever; then nothing more.
pub async fn an_empty_tenant_takes_one_recording_past_its_quota(outbox: &dyn PushOutbox) {
    outbox
        .record(vec![delivery("t", "a", TaskState::Working)], usize::MAX)
        .await
        .expect("alone");
    let next = outbox
        .record(vec![delivery("t", "b", TaskState::Working)], usize::MAX)
        .await;
    assert!(next.as_ref().is_err_and(is_outbox_full), "{next:?}");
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
    an_empty_tenant_takes_one_recording_past_its_quota(&fresh(OutboxQuota::new(100, 1)).await)
        .await;
}
