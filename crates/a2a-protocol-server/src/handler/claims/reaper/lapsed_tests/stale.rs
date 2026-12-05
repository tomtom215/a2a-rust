// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A grant made after the pass read its list, at the deadline the list
//! showed (R-032): the pass acts on the grant it read, by its generation,
//! and leaves the new one. Until R-032 the commit point told grants apart by
//! deadline alone and the cleanup released by key, so each changed the new
//! grant.

use super::*;

/// The commit point does not expire the new grant, and the task, which the
/// new grant protects, is not canceled.
#[tokio::test]
async fn the_commit_point_leaves_a_grant_made_after_the_list() {
    let f = fixture(Hook::Returns);
    f.task("asks", TaskState::InputRequired, lapsed()).await;
    f.leases.regrant_after_list.store(true, Ordering::SeqCst);
    f.reaper.look_parked().await.unwrap();
    assert_eq!(f.state("asks").await, TaskState::InputRequired);
    assert_eq!(f.executor.cancels.load(Ordering::SeqCst), 0);
    assert!(
        f.leases
            .inner
            .renew("", "asks", now_unix_ms())
            .await
            .unwrap(),
        "the new grant is not expired"
    );
    assert!(f.claim_is_free("asks").await);
}

/// The cleanup of a finished task's lapsed lease does not delete the new
/// grant.
#[tokio::test]
async fn the_cleanup_leaves_a_grant_made_after_the_list() {
    let f = fixture(Hook::Returns);
    let past = past_the_margin();
    f.task("done", TaskState::Completed, past).await;
    f.leases.regrant_after_list.store(true, Ordering::SeqCst);
    f.reaper.look_parked().await.unwrap();
    assert_eq!(f.lease("done").await, Some(past), "the new grant is kept");
    assert_eq!(f.state("done").await, TaskState::Completed);
}
