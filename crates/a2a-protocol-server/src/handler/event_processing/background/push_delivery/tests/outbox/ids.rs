// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The delivery id of an ending recorded by `record_now` is derived from the
//! row, so the same ending recorded twice is one delivery, or a retry under
//! one id (X2-26).

use super::*;
use crate::handler::event_processing::background::push_delivery::delivery_ids::derived as derived_delivery_id;

/// Every field that names a row changes the id; nothing else does.
#[test]
fn a_derived_id_is_the_rows_and_only_the_rows() {
    let ending = make_status_event("t1", TaskState::Canceled);
    let task = TaskId::new("t1");
    let id = derived_delivery_id("tenant", Some("alice"), &task, "c0", &ending);
    assert_eq!(
        id,
        derived_delivery_id("tenant", Some("alice"), &task, "c0", &ending),
        "the same row, the same id"
    );
    let parsed = uuid::Uuid::parse_str(&id).expect("a UUID");
    assert_eq!(parsed.get_version_num(), 8, "{id}");
    let others = [
        derived_delivery_id("other", Some("alice"), &task, "c0", &ending),
        derived_delivery_id("tenant", Some("bob"), &task, "c0", &ending),
        derived_delivery_id("tenant", None, &task, "c0", &ending),
        derived_delivery_id("tenant", Some(""), &task, "c0", &ending),
        derived_delivery_id("tenant", Some("alice"), &TaskId::new("t2"), "c0", &ending),
        derived_delivery_id("tenant", Some("alice"), &task, "c1", &ending),
        derived_delivery_id(
            "tenant",
            Some("alice"),
            &task,
            "c0",
            &make_status_event("t1", TaskState::Failed),
        ),
        // A field's bytes moved into its neighbour: the lengths tell them apart.
        derived_delivery_id("tenan", Some("talice"), &task, "c0", &ending),
    ];
    let mut all: std::collections::BTreeSet<&String> = others.iter().collect();
    all.insert(&id);
    assert_eq!(all.len(), others.len() + 1, "{id} {others:?}");
    assert_ne!(
        derived_delivery_id("tenant", None, &task, "c0", &ending),
        derived_delivery_id("tenant", Some(""), &task, "c0", &ending),
        "no caller is not an empty caller"
    );
}

/// An ending recorded twice through `record_now` is sent under one delivery
/// id, however the worker interleaves with the second recording, and leaves
/// nothing in the outbox. Before 2026-11-28 each recording was a row of its
/// own, under an id of its own.
#[tokio::test(start_paused = true)]
async fn an_ending_recorded_twice_is_one_delivery_id() {
    let mut s = setup(&["http://a.example.com/h"]).await;
    let lanes = lanes(&s, HandlerLimits::default());
    let ending = make_status_event("t1", TaskState::Canceled);
    for _ in 0..2 {
        let recorded = lanes.record_now(&TaskId::new("t1"), &ending).await;
        assert!(recorded.is_some_and(super::super::super::Recorded::is_durable));
    }
    drained(&s.outbox).await;
    let mut ids = Vec::new();
    while let Ok(seen) = s.seen.try_recv() {
        assert_eq!(seen.state, TaskState::Canceled);
        ids.push(seen.delivery_id.expect("an id"));
    }
    assert!(!ids.is_empty(), "delivered");
    assert!(ids.iter().all(|id| *id == ids[0]), "{ids:?}");
}
