// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A resume from the cursor an error left replays the event the error
//! reported (R-010), through the client's HTTP transport on both bindings.
//!
//! The stub keeps an event log as this repository's server does
//! (`resume_e2e_tests.rs` proves that server replays the events after a
//! `Last-Event-ID`): a request without the header gets events 1, 2 and 3,
//! with 2 sent malformed; one with the header gets the events after it,
//! well formed. Until 2026-12-02 the cursor had moved to 2 when 2 failed to
//! decode, so the resume asked for the events after 2 and event 2 was never
//! delivered.

use crate::common;

use std::time::Duration;

use a2a_protocol_client::{ClientBuilder, ClientError, EventStream};
use a2a_protocol_types::StreamResponse;
use common::{LAST_CHUNK, SSE_HEAD, chunk, serve, write};

const GUARD: Duration = Duration::from_secs(20);

fn status(n: u64, state: &str) -> String {
    format!(
        r#"{{"statusUpdate":{{"taskId":"t","contextId":"c","status":{{"state":"{state}"}},"metadata":{{"n":{n}}}}}}}"#
    )
}

/// Event `n` of the log as the stub sends it, framed for `binding`; event
/// 2 malformed (no `taskId`) when `corrupt`.
fn event(binding: &str, n: u64, corrupt: bool) -> String {
    let state = if n == 3 {
        "TASK_STATE_COMPLETED"
    } else {
        "TASK_STATE_WORKING"
    };
    let payload = if corrupt && n == 2 {
        r#"{"statusUpdate":{"contextId":"c","status":{"state":"TASK_STATE_WORKING"}}}"#.to_owned()
    } else {
        status(n, state)
    };
    let data = if binding == "JSONRPC" {
        format!(r#"{{"jsonrpc":"2.0","id":1,"result":{payload}}}"#)
    } else {
        payload
    };
    format!("id: {n}\ndata: {data}\n\n")
}

/// The `Last-Event-ID` a request carried, if any.
fn last_event_id(request: &str) -> Option<u64> {
    request.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("last-event-id")
            .then(|| value.trim().parse().ok())
            .flatten()
    })
}

async fn next(
    stream: &mut EventStream,
) -> Option<a2a_protocol_client::ClientResult<StreamResponse>> {
    tokio::time::timeout(GUARD, stream.next())
        .await
        .expect("guard")
}

/// `n` from the event's metadata.
fn n(event: &StreamResponse) -> u64 {
    match event {
        StreamResponse::StatusUpdate(u) => u.metadata.as_ref().and_then(|m| m["n"].as_u64()),
        _ => None,
    }
    .expect("a status update carrying n")
}

#[tokio::test]
async fn a_resume_from_the_cursor_an_error_left_replays_the_event() {
    for binding in ["JSONRPC", "HTTP+JSON"] {
        let url = serve(move |mut s, request| async move {
            let after = last_event_id(&request);
            write(&mut s, SSE_HEAD).await;
            for n in after.unwrap_or(0) + 1..=3 {
                write(&mut s, &chunk(&event(binding, n, after.is_none()))).await;
            }
            write(&mut s, LAST_CHUNK).await;
        })
        .await;
        let client = ClientBuilder::new(&url)
            .with_protocol_binding(binding)
            .build()
            .expect("build");

        let mut first = client.subscribe_to_task("t").await.expect("subscribe");
        let one = next(&mut first).await.expect("an item").expect("event 1");
        assert_eq!(n(&one), 1, "{binding}");
        assert_eq!(first.last_event_id(), Some("1"), "{binding}");
        match next(&mut first).await {
            Some(Err(ClientError::Serialization(_))) => {}
            other => panic!("{binding}: event 2 is malformed, got {other:?}"),
        }
        assert_eq!(
            first.last_event_id(),
            Some("1"),
            "{binding}: event 2 was not delivered, so the cursor is still 1"
        );
        let cursor = first.last_event_id().expect("a cursor").to_owned();
        drop(first);

        let mut resumed = client
            .subscribe_to_task_from("t", &cursor)
            .await
            .expect("resubscribe");
        let mut seen = Vec::new();
        while let Some(item) = next(&mut resumed).await {
            seen.push(n(&item.expect("the replay is well formed")));
        }
        assert_eq!(seen, vec![2, 3], "{binding}: event 2 is replayed, then 3");
        assert_eq!(resumed.last_event_id(), Some("3"), "{binding}");
    }
}
