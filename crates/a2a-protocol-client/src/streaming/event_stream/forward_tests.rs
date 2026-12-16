// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What a stream does with what this client does not recognise (AA22-T5,
//! approved 2026-11-29; SPC-04). Four cases, kept apart:
//!
//! - an unknown **event kind** (a `StreamResponse` member a newer peer
//!   added): skipped, counted, and the stream goes on;
//! - an unknown **field**: ignored, as spec §5.7 says a reader SHOULD;
//! - an unknown **enum value** in a known payload (a `TaskState` or a
//!   `MessageRole` this client lacks): its own error,
//!   [`ClientError::UnrecognizedValue`], never mapped to a known value, and
//!   the stream goes on;
//! - a **malformed** known payload, a frame setting two members, or one
//!   that is not JSON: an error, as before.
//!
//! Each case on the REST framing (a bare `StreamResponse`) and the JSON-RPC
//! framing (an envelope), which is also what the WebSocket and gRPC
//! transports hand the stream.

use a2a_protocol_types::{StreamResponse, TaskState};
use hyper::body::Bytes;
use tokio::sync::mpsc;

use super::EventStream;
use crate::error::{ClientError, ClientResult};

fn status(state: &str) -> String {
    format!(
        r#"{{"statusUpdate":{{"taskId":"t1","contextId":"c1","status":{{"state":"{state}"}}}}}}"#
    )
}

/// Every item of a stream over `events`, framed for REST or JSON-RPC, and
/// the frames it skipped.
async fn items(events: &[String], envelope: bool) -> (Vec<ClientResult<StreamResponse>>, u64) {
    let (tx, rx) = mpsc::channel(16);
    for event in events {
        let body = if envelope {
            format!(r#"{{"jsonrpc":"2.0","id":null,"result":{event}}}"#)
        } else {
            event.clone()
        };
        tx.send(Ok(Bytes::from(format!("data: {body}\n\n"))))
            .await
            .unwrap();
    }
    drop(tx);
    let mut stream = EventStream::new(rx).with_jsonrpc_envelope(envelope);
    let mut out = Vec::new();
    while let Some(item) = stream.next().await {
        out.push(item);
    }
    (out, stream.skipped_frames())
}

fn is_completed(item: &ClientResult<StreamResponse>) -> bool {
    matches!(item, Ok(StreamResponse::StatusUpdate(u)) if u.status.state == TaskState::Completed)
}

#[tokio::test]
async fn an_unknown_event_kind_is_skipped_and_the_stream_goes_on() {
    for envelope in [false, true] {
        let events = [
            r#"{"futureUpdate":{"taskId":"t1"}}"#.to_owned(),
            status("TASK_STATE_COMPLETED"),
        ];
        let (got, skipped) = items(&events, envelope).await;
        assert_eq!(got.len(), 1, "envelope {envelope}: {got:?}");
        assert!(is_completed(&got[0]), "envelope {envelope}: {got:?}");
        assert_eq!(skipped, 1, "envelope {envelope}");
    }
}

#[tokio::test]
async fn an_unknown_enum_value_is_its_own_error_and_is_not_mapped() {
    let role = r#"{"message":{"messageId":"m1","role":"ROLE_FUTURE","parts":[{"text":"hi"}]}}"#;
    for envelope in [false, true] {
        for unknown in [status("TASK_STATE_FUTURE"), role.to_owned()] {
            let events = [unknown.clone(), status("TASK_STATE_COMPLETED")];
            let (got, skipped) = items(&events, envelope).await;
            match &got[0] {
                Err(ClientError::UnrecognizedValue(what)) => {
                    assert!(what.contains("FUTURE"), "names the value: {what}");
                }
                other => panic!("envelope {envelope}, {unknown}: {other:?}"),
            }
            assert!(is_completed(&got[1]), "the stream goes on: {got:?}");
            assert_eq!(skipped, 0, "an unknown value is not skipped in silence");
        }
    }
}

#[tokio::test]
async fn an_unknown_field_is_ignored() {
    for envelope in [false, true] {
        let event = r#"{"statusUpdate":{"taskId":"t1","contextId":"c1","futureField":7,"status":{"state":"TASK_STATE_COMPLETED"}}}"#;
        let (got, _) = items(&[event.to_owned()], envelope).await;
        assert!(is_completed(&got[0]), "envelope {envelope}: {got:?}");
    }
}

#[tokio::test]
async fn malformed_payloads_two_members_and_non_json_are_still_errors() {
    let two = r#"{"task":{"id":"t1","contextId":"c1","status":{"state":"TASK_STATE_WORKING"}},"message":{"messageId":"m","role":"ROLE_AGENT","parts":[]}}"#;
    let malformed =
        r#"{"statusUpdate":{"contextId":"c1","status":{"state":"TASK_STATE_WORKING"}}}"#;
    for envelope in [false, true] {
        let error_frame = r#"{"error":"a string, not an object"}"#;
        for bad in [two, malformed, "not json", error_frame, "{}"] {
            let (got, skipped) = items(&[bad.to_owned()], envelope).await;
            assert!(
                matches!(got.first(), Some(Err(ClientError::Serialization(_)))),
                "envelope {envelope}, {bad}: {got:?}"
            );
            assert_eq!(skipped, 0);
        }
    }
}

#[tokio::test]
async fn unknown_future_event_is_skipped_and_advances_last_event_id() {
    for envelope in [false, true] {
        let (tx, rx) = mpsc::channel(8);
        let future_event = r#"{"futureEvent":{"taskId":"t1","contextId":"c1","detail":"later"}}"#;
        let done = status("TASK_STATE_COMPLETED");
        for (id, payload) in [("10", future_event), ("11", done.as_str())] {
            let body = if envelope {
                format!(r#"{{"jsonrpc":"2.0","id":1,"result":{payload}}}"#)
            } else {
                payload.to_owned()
            };
            tx.send(Ok(Bytes::from(format!("id: {id}\ndata: {body}\n\n"))))
                .await
                .unwrap();
        }
        drop(tx);
        let mut stream = EventStream::new(rx).with_jsonrpc_envelope(envelope);
        let first = stream.next().await.expect("completed event");
        assert!(is_completed(&first), "envelope {envelope}: {first:?}");
        assert_eq!(stream.skipped_frames(), 1, "envelope {envelope}");
        assert_eq!(stream.last_event_id(), Some("11"), "envelope {envelope}");
        assert!(stream.next().await.is_none());
    }
}

#[tokio::test]
async fn v1_1_message_update_is_decoded_and_advances_last_event_id() {
    for envelope in [false, true] {
        let (tx, rx) = mpsc::channel(8);
        let msg_update = r#"{"messageUpdate":{"taskId":"t1","contextId":"c1","message":{"messageId":"m1","role":"ROLE_USER","parts":[{"text":"hi"}]},"generation":"2","timestamp":"2026-01-01T00:00:02Z"}}"#;
        let done = status("TASK_STATE_COMPLETED");
        for (id, payload) in [("10", msg_update), ("11", done.as_str())] {
            let body = if envelope {
                format!(r#"{{"jsonrpc":"2.0","id":1,"result":{payload}}}"#)
            } else {
                payload.to_owned()
            };
            tx.send(Ok(Bytes::from(format!("id: {id}\ndata: {body}\n\n"))))
                .await
                .unwrap();
        }
        drop(tx);
        let mut stream = EventStream::new(rx).with_jsonrpc_envelope(envelope);
        let first = stream.next().await.expect("messageUpdate event");
        match first {
            Ok(StreamResponse::MessageUpdate(ev)) => {
                assert_eq!(ev.task_id.0, "t1");
                assert_eq!(ev.generation, Some(2));
                assert_eq!(ev.message.id.0, "m1");
            }
            other => panic!("envelope {envelope}: expected MessageUpdate, got {other:?}"),
        }
        assert_eq!(stream.last_event_id(), Some("10"), "envelope {envelope}");
        let second = stream.next().await.expect("completed event");
        assert!(is_completed(&second), "envelope {envelope}: {second:?}");
        assert_eq!(stream.skipped_frames(), 0, "envelope {envelope}");
        assert_eq!(stream.last_event_id(), Some("11"), "envelope {envelope}");
        assert!(stream.next().await.is_none());
    }
}

#[tokio::test]
async fn malformed_jsonrpc_envelopes_carrying_unknown_payload_are_not_skipped() {
    let bad_envelopes = [
        r#"{"jsonrpc":"1.0","id":1,"result":{"futureEvent":{"taskId":"t1"}}}"#,
        r#"{"id":1,"result":{"futureEvent":{"taskId":"t1"}}}"#,
        r#"{"jsonrpc":"2.0","id":1,"result":{"futureEvent":{"taskId":"t1"}},"error":{"code":-32000,"message":"both"}}"#,
        r#"{"jsonrpc":"2.0","result":{"futureEvent":{"taskId":"t1"}}}"#,
    ];
    for raw in bad_envelopes {
        let (tx, rx) = mpsc::channel(4);
        tx.send(Ok(Bytes::from(format!("data: {raw}\n\n"))))
            .await
            .unwrap();
        drop(tx);
        let mut stream = EventStream::new(rx).with_jsonrpc_envelope(true);
        let first = stream.next().await.expect("must return error");
        assert!(
            matches!(first, Err(ClientError::Serialization(_))),
            "{raw}: expected Serialization, got {first:?}"
        );
        assert_eq!(stream.skipped_frames(), 0, "{raw}");
    }
}

#[tokio::test]
async fn explicit_sse_error_event_with_unknown_object_is_not_skipped() {
    for envelope in [false, true] {
        let (tx, rx) = mpsc::channel(4);
        let body = if envelope {
            r#"{"jsonrpc":"2.0","id":1,"result":{"customReason":"boom"}}"#
        } else {
            r#"{"customReason":"boom"}"#
        };
        tx.send(Ok(Bytes::from(format!("event: error\ndata: {body}\n\n"))))
            .await
            .unwrap();
        drop(tx);
        let mut stream = EventStream::new(rx).with_jsonrpc_envelope(envelope);
        let first = stream.next().await.expect("must return error");
        assert!(
            matches!(first, Err(ClientError::Serialization(_))),
            "envelope {envelope}: expected Serialization, got {first:?}"
        );
        assert_eq!(stream.skipped_frames(), 0, "envelope {envelope}");
    }
}

#[tokio::test]
async fn explicit_protocol_errors_surface_across_rest_and_jsonrpc_streams() {
    let (tx, rx) = mpsc::channel(4);
    tx.send(Ok(Bytes::from(
        "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"code\":-32001,\"message\":\"gone\"}}\n\n",
    )))
    .await
    .unwrap();
    drop(tx);
    let mut rpc_stream = EventStream::new(rx).with_jsonrpc_envelope(true);
    match rpc_stream.next().await {
        Some(Err(ClientError::Protocol(err))) => {
            assert_eq!(err.code, a2a_protocol_types::ErrorCode::TaskNotFound);
        }
        other => panic!("expected TaskNotFound protocol error, got {other:?}"),
    }
    assert_eq!(rpc_stream.skipped_frames(), 0);

    let (tx, rx) = mpsc::channel(4);
    tx.send(Ok(Bytes::from(
        "event: error\ndata: {\"error\":{\"code\":404,\"status\":\"NOT_FOUND\",\"message\":\"gone\",\"details\":[{\"@type\":\"type.googleapis.com/google.rpc.ErrorInfo\",\"reason\":\"TASK_NOT_FOUND\",\"domain\":\"a2a-protocol.org\"}]}}\n\n",
    )))
    .await
    .unwrap();
    drop(tx);
    let mut rest_stream = EventStream::new(rx).with_jsonrpc_envelope(false);
    match rest_stream.next().await {
        Some(Err(ClientError::Protocol(err))) => {
            assert_eq!(err.code, a2a_protocol_types::ErrorCode::TaskNotFound);
        }
        other => panic!("expected TaskNotFound protocol error, got {other:?}"),
    }
    assert_eq!(rest_stream.skipped_frames(), 0);
}
