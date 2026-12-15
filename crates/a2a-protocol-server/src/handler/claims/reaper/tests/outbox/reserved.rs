// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The abandoned pass reserves its ending's deliveries before it writes the
//! status (ENG-07 step 4), as `CancelTask` and the processor's panic ending
//! do. Until 2026-12-04 it recorded them after the write: a reaper stopped in
//! between left the ending to the next reaper's look alone, through the claim
//! it kept.

use std::sync::Arc;
use std::time::Duration;

use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::task::{TaskId, TaskState};

use super::{delivered, remove_sqlite, rig};
use crate::store::TaskRepository;

#[tokio::test]
async fn the_reaper_reserves_its_ending_before_it_writes_it() {
    let rig = rig(TaskState::Working).await;
    rig.store
        .park_write
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let looking = {
        let reaper = Arc::clone(&rig.reaper);
        tokio::spawn(async move { reaper.look().await })
    };
    tokio::time::timeout(Duration::from_secs(10), rig.store.parked.notified())
        .await
        .expect("the reaper never wrote its ending");
    // The reaper stops: nothing after its write runs.
    looking.abort();
    let _ = looking.await;

    let id = TaskId::new(&*rig.id);
    let stored = rig.store.get(&id).await.unwrap().unwrap();
    assert_eq!(stored.status.state, TaskState::Failed);
    assert_eq!(
        rig.lanes.settle_task(&id).await,
        1,
        "the ending's deliveries were reserved before its status was written"
    );
    let sent = delivered(&rig.sender).await;
    assert!(matches!(
        &sent[0].0,
        StreamResponse::StatusUpdate(e) if e.status.state == TaskState::Failed
    ));
    remove_sqlite(&rig.path);
}
