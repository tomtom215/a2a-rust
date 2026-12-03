// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The resume cursor, [`EventStream::last_event_id`] (R-010): it names the
//! last event the stream accepted, so a resume from it replays the first
//! event the consumer was not given. It moves when an event is delivered
//! (decoded, and its content and REQUIRED fields checked) and when an event
//! of a kind this client does not know is skipped, as AA22-T5 has it. It
//! does not move for a frame that ends in an error: a malformed known
//! payload, a value this client does not know, a frame that is not JSON, an
//! error frame, or content refused. Until 2026-12-02 it moved before the
//! frame was decoded, so the first three left it past an event no consumer
//! was given, and a strict resume from it lost that event.
//!
//! After a recoverable error the stream goes on, as before; a consumer that
//! reads on has chosen to skip the event the error reported, and the cursor
//! moves past it with the next event accepted.
//!
//! Each case is read through the inherent `next()` and through
//! `futures_core::Stream`, which share one poll.

use a2a_protocol_types::StreamResponse;
use futures_util::StreamExt;
use hyper::body::Bytes;
use tokio::sync::mpsc;

use super::EventStream;
use crate::error::{ClientError, ClientResult};

fn status(state: &str) -> String {
    format!(
        r#"{{"statusUpdate":{{"taskId":"t1","contextId":"c1","status":{{"state":"{state}"}}}}}}"#
    )
}

fn working() -> String {
    status("TASK_STATE_WORKING")
}

/// A REST frame with `id` (no `id:` field when `None`) and `data`.
fn frame(id: Option<&str>, data: &str) -> String {
    id.map_or_else(
        || format!("data: {data}\n\n"),
        |id| format!("id: {id}\ndata: {data}\n\n"),
    )
}

/// What a read through one of the two interfaces saw: each item, and the
/// cursor right after it.
type Seen = Vec<(Result<(), String>, Option<String>)>;

/// Reads `body` (one chunk) to its end through `next()` (`combinator`
/// false) or `StreamExt::next`; the sender is dropped, so the stream ends.
async fn read(body: &str, combinator: bool) -> Seen {
    let (tx, rx) = mpsc::channel(4);
    tx.send(Ok(Bytes::from(body.to_owned()))).await.unwrap();
    drop(tx);
    let mut stream = EventStream::new(rx).with_jsonrpc_envelope(false);
    let mut seen = Vec::new();
    loop {
        let item: Option<ClientResult<StreamResponse>> = if combinator {
            StreamExt::next(&mut stream).await
        } else {
            stream.next().await
        };
        let Some(item) = item else { break };
        let cursor = stream.last_event_id().map(str::to_owned);
        seen.push((item.map(drop).map_err(|e| kind(&e)), cursor));
        assert!(seen.len() < 16, "the stream does not end: {seen:?}");
    }
    seen
}

fn kind(e: &ClientError) -> String {
    match e {
        ClientError::Serialization(_) => "malformed".into(),
        ClientError::UnrecognizedValue(_) => "unknown value".into(),
        ClientError::Protocol(_) => "protocol".into(),
        ClientError::InvalidAgentResponse(_) => "refused".into(),
        ClientError::IncompleteStream { .. } => "incomplete".into(),
        other => format!("{other:?}"),
    }
}

fn ok(cursor: &str) -> (Result<(), String>, Option<String>) {
    (Ok(()), Some(cursor.to_owned()))
}

fn err(what: &str, cursor: &str) -> (Result<(), String>, Option<String>) {
    (Err(what.to_owned()), Some(cursor.to_owned()))
}

/// Both interfaces see `want` for `body`.
async fn both(body: &str, want: &Seen) {
    for combinator in [false, true] {
        assert_eq!(
            &read(body, combinator).await,
            want,
            "combinator {combinator}"
        );
    }
}

/// The packet's case: 1 valid, 2 a malformed known payload, 3 valid. Right
/// after the error the cursor is still 1, so a resume replays 2.
#[tokio::test]
async fn a_malformed_known_event_does_not_move_the_cursor() {
    let malformed =
        r#"{"statusUpdate":{"contextId":"c1","status":{"state":"TASK_STATE_WORKING"}}}"#;
    let body = [
        frame(Some("1"), &working()),
        frame(Some("2"), malformed),
        frame(Some("3"), &status("TASK_STATE_COMPLETED")),
    ]
    .concat();
    both(&body, &vec![ok("1"), err("malformed", "1"), ok("3")]).await;
}

#[tokio::test]
async fn a_frame_that_is_not_json_does_not_move_the_cursor() {
    let body = [
        frame(Some("1"), &working()),
        frame(Some("2"), "not json"),
        frame(Some("3"), &status("TASK_STATE_COMPLETED")),
    ]
    .concat();
    both(&body, &vec![ok("1"), err("malformed", "1"), ok("3")]).await;
}

/// An unknown enum value is its own error and the stream goes on (AA22-T5);
/// the cursor stays at the last event accepted until the consumer reads on.
#[tokio::test]
async fn an_unknown_value_does_not_move_the_cursor() {
    let body = [
        frame(Some("1"), &working()),
        frame(Some("2"), &status("TASK_STATE_FUTURE")),
        frame(Some("3"), &status("TASK_STATE_COMPLETED")),
    ]
    .concat();
    both(&body, &vec![ok("1"), err("unknown value", "1"), ok("3")]).await;
}

/// An unknown event kind is skipped deliberately (AA22-T5): the skip is
/// committed, so the cursor moves past it, and a resume does not replay it.
#[tokio::test]
async fn a_skipped_unknown_kind_moves_the_cursor() {
    let body = [
        frame(Some("1"), &working()),
        frame(Some("2"), r#"{"futureUpdate":{"taskId":"t1"}}"#),
    ]
    .concat();
    both(&body, &vec![ok("1"), err("incomplete", "2")]).await;
}

/// An error frame ends the stream: the cursor stays, and an event buffered
/// behind it is not delivered.
#[tokio::test]
async fn a_protocol_error_frame_ends_the_stream_without_moving_the_cursor() {
    let error = r#"{"error":{"code":500,"status":"INTERNAL","message":"boom"}}"#;
    let body = [
        frame(Some("1"), &working()),
        frame(Some("2"), error),
        frame(Some("3"), &working()),
    ]
    .concat();
    both(&body, &vec![ok("1"), err("protocol", "1")]).await;
}

/// An event missing a REQUIRED field is refused and ends the stream, as
/// content that does not verify does: the cursor stays, nothing buffered
/// behind it is delivered.
#[tokio::test]
async fn a_refused_event_ends_the_stream_without_moving_the_cursor() {
    let missing = r#"{"statusUpdate":{"taskId":"","contextId":"c1","status":{"state":"TASK_STATE_WORKING"}}}"#;
    let body = [
        frame(Some("1"), &working()),
        frame(Some("2"), missing),
        frame(Some("3"), &working()),
    ]
    .concat();
    both(&body, &vec![ok("1"), err("refused", "1")]).await;
}

/// A terminal event ends the stream: what is buffered behind it is not
/// delivered, and the cursor names the terminal event.
#[tokio::test]
async fn frames_buffered_behind_a_terminal_event_are_not_delivered() {
    let body = [
        frame(Some("1"), &working()),
        frame(Some("2"), &status("TASK_STATE_COMPLETED")),
        frame(Some("3"), &working()),
    ]
    .concat();
    both(&body, &vec![ok("1"), ok("2")]).await;
}

/// SSE's id rules (§9.2.6) are kept: an empty `id:` sets the cursor to the
/// empty id (no `Last-Event-ID` is sent from it), one holding a NUL is
/// ignored, and an event with no `id:` keeps the last one.
#[tokio::test]
async fn empty_and_nul_ids_follow_sse() {
    let body = [
        frame(Some("1"), &working()),
        frame(Some("2\u{0}x"), &working()),
        frame(None, &working()),
        frame(Some(""), &status("TASK_STATE_COMPLETED")),
    ]
    .concat();
    both(&body, &vec![ok("1"), ok("1"), ok("1"), ok("")]).await;
}

/// A malformed event that carries no `id:` of its own after an accepted
/// one: the cursor is unchanged either way.
#[tokio::test]
async fn a_malformed_event_without_an_id_leaves_the_cursor() {
    let body = [
        frame(Some("1"), &working()),
        frame(None, "not json"),
        frame(Some("3"), &status("TASK_STATE_COMPLETED")),
    ]
    .concat();
    both(&body, &vec![ok("1"), err("malformed", "1"), ok("3")]).await;
}
