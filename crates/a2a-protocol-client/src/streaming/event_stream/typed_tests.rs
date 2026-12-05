// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! R-006: a typed source (gRPC, `from_event_channel`) delivers what an SSE
//! source delivers for the same events. Each sequence is run through the
//! typed source and through SSE frames of both HTTP bindings: the JSON-RPC
//! frame the typed path was re-framed as until R-006 (and the frame the
//! WebSocket transport feeds the same parser), and the HTTP+JSON bare frame.
//! What each returns, item by item to the end, must match.

use std::time::Duration;

use a2a_protocol_types::message::{Message, MessageId, MessageRole, Part};
use a2a_protocol_types::{
    ContextId, StreamResponse, TaskId, TaskState, TaskStatus, TaskStatusUpdateEvent,
};
use hyper::body::Bytes;
use tokio::sync::mpsc;

use super::EventStream;
use crate::error::{ClientError, ClientResult};

fn status(task: &str, state: TaskState) -> StreamResponse {
    StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
        TaskId::new(task),
        ContextId::new("c1"),
        TaskStatus::new(state),
    ))
}

/// A working update `pad` bytes of metadata larger.
fn padded(pad: usize) -> StreamResponse {
    let mut update = TaskStatusUpdateEvent::new(
        TaskId::new("t1"),
        ContextId::new("c1"),
        TaskStatus::new(TaskState::Working),
    );
    update.metadata = Some(serde_json::json!({ "pad": "x".repeat(pad) }));
    StreamResponse::StatusUpdate(update)
}

fn message() -> StreamResponse {
    StreamResponse::Message(Message::new(
        MessageId::new("m1"),
        MessageRole::Agent,
        vec![Part::text("done")],
    ))
}

/// What the input to a stream does, step by step.
#[derive(Clone)]
enum Step {
    Event(Box<StreamResponse>),
    Error(&'static str),
}

fn ev(event: StreamResponse) -> Step {
    Step::Event(Box::new(event))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Binding {
    Typed,
    JsonRpc,
    Rest,
}

fn jsonrpc_frame(event: &StreamResponse) -> Bytes {
    let json = serde_json::to_string(event).unwrap();
    Bytes::from(format!(
        "data: {{\"jsonrpc\":\"2.0\",\"id\":null,\"result\":{json}}}\n\n"
    ))
}

fn rest_frame(event: &StreamResponse) -> Bytes {
    Bytes::from(format!(
        "data: {}\n\n",
        serde_json::to_string(event).unwrap()
    ))
}

/// Every item `binding` yields for `steps` (the input then closed, unless
/// `keep_open`), to the stream's end, each as a comparable string.
async fn run(
    binding: Binding,
    steps: &[Step],
    keep_open: bool,
    limit: Option<usize>,
) -> Vec<String> {
    let typed_tx;
    let sse_tx;
    let mut stream = if binding == Binding::Typed {
        let (tx, rx) = mpsc::channel(steps.len().max(1));
        for step in steps {
            let item = match step {
                Step::Event(ev) => Ok(ev.as_ref().clone()),
                Step::Error(m) => Err(ClientError::Transport((*m).to_owned())),
            };
            tx.send(item).await.unwrap();
        }
        typed_tx = Some(tx);
        sse_tx = None;
        EventStream::from_event_channel(rx)
    } else {
        let (tx, rx) = mpsc::channel(steps.len().max(1));
        for step in steps {
            let item = match step {
                Step::Event(ev) if binding == Binding::JsonRpc => Ok(jsonrpc_frame(ev)),
                Step::Event(ev) => Ok(rest_frame(ev)),
                Step::Error(m) => Err(ClientError::Transport((*m).to_owned())),
            };
            tx.send(item).await.unwrap();
        }
        typed_tx = None;
        sse_tx = Some(tx);
        EventStream::new(rx).with_jsonrpc_envelope(binding == Binding::JsonRpc)
    };
    if !keep_open {
        drop(typed_tx);
        drop(sse_tx);
    }
    if let Some(limit) = limit {
        stream = stream.with_max_event_size(limit);
    }
    let mut out = Vec::new();
    loop {
        let item = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("a stream whose input is all there does not wait");
        match item {
            None => break,
            Some(Ok(ev)) => out.push(format!("event {}", serde_json::to_string(&ev).unwrap())),
            Some(Err(e)) => out.push(format!("error {e:?}")),
        }
        assert!(out.len() <= steps.len() + 1, "the stream ends: {out:?}");
    }
    assert_eq!(stream.last_event_id(), None, "no frame here carries an id");
    out
}

/// `steps` through all three bindings: the typed source's items equal the
/// JSON-RPC frames' exactly, and the HTTP+JSON frames' too.
async fn same_everywhere(steps: &[Step], keep_open: bool) -> Vec<String> {
    let typed = run(Binding::Typed, steps, keep_open, None).await;
    let jsonrpc = run(Binding::JsonRpc, steps, keep_open, None).await;
    let rest = run(Binding::Rest, steps, keep_open, None).await;
    assert_eq!(typed, jsonrpc, "typed vs JSON-RPC SSE");
    assert_eq!(typed, rest, "typed vs HTTP+JSON SSE");
    typed
}

#[tokio::test]
async fn a_terminal_event_ends_the_stream_with_its_input_open() {
    let out = same_everywhere(
        &[
            ev(status("t1", TaskState::Working)),
            ev(status("t1", TaskState::Completed)),
            ev(status("t1", TaskState::Working)),
        ],
        true,
    )
    .await;
    assert_eq!(out.len(), 2, "{out:?}");
}

#[tokio::test]
async fn an_end_before_a_final_event_is_incomplete() {
    let out = same_everywhere(&[ev(status("t1", TaskState::Working))], false).await;
    assert_eq!(out.len(), 2, "{out:?}");
    assert!(out[1].starts_with("error IncompleteStream"), "{out:?}");
    let none = same_everywhere(&[], false).await;
    assert!(none[0].contains("before any event"), "{none:?}");
}

#[tokio::test]
async fn an_end_after_a_final_event_is_a_completion() {
    for last in [message(), status("t1", TaskState::InputRequired)] {
        let out = same_everywhere(&[ev(last)], false).await;
        assert_eq!(out.len(), 1, "{out:?}");
    }
}

#[tokio::test]
async fn an_error_on_the_input_ends_the_stream() {
    let out = same_everywhere(
        &[
            ev(status("t1", TaskState::Working)),
            Step::Error("decode failed"),
            ev(status("t1", TaskState::Working)),
        ],
        true,
    )
    .await;
    assert_eq!(out.len(), 2, "{out:?}");
    assert!(out[1].contains("decode failed"), "{out:?}");
}

/// An event missing a REQUIRED field (here its task id) is refused by the
/// one check every binding's events pass through, and ends the stream.
#[tokio::test]
async fn an_event_missing_a_required_field_is_refused() {
    let out = same_everywhere(
        &[
            ev(status("", TaskState::Working)),
            ev(status("t1", TaskState::Completed)),
        ],
        true,
    )
    .await;
    assert_eq!(out.len(), 1, "{out:?}");
    assert!(out[0].starts_with("error InvalidAgentResponse"), "{out:?}");
}

/// The size limit, at its edge: an event whose JSON-RPC frame value is
/// exactly the limit is taken, one byte over is refused with the same
/// error, and the stream carries on, as on the JSON-RPC binding.
#[tokio::test]
async fn the_size_limit_matches_the_json_rpc_frame_at_its_edge() {
    let big = padded(4096);
    let value = jsonrpc_frame(&big).len() - "data: \n\n".len();
    for limit in [value, value - 1] {
        let steps = [
            ev(status("t1", TaskState::Working)),
            ev(big.clone()),
            ev(status("t1", TaskState::Completed)),
        ];
        let typed = run(Binding::Typed, &steps, true, Some(limit)).await;
        let jsonrpc = run(Binding::JsonRpc, &steps, true, Some(limit)).await;
        assert_eq!(typed, jsonrpc, "limit {limit}");
        assert_eq!(typed.len(), 3, "{typed:?}");
        let refused = typed[1].starts_with("error Transport");
        assert_eq!(refused, limit < value, "limit {limit}: {typed:?}");
        if refused {
            assert!(typed[1].contains(&format!("{value}")), "{typed:?}");
        }
    }
}

/// Once the stream finishes, whether on a terminal event, a refused event
/// or a silence bound, or is dropped, the typed channel is closed at once:
/// the sender's next `send` fails. Until R-006 the bridge task was aborted
/// instead, and the channel closed only when the runtime next ran it, so
/// the first assertion failed.
#[tokio::test(start_paused = true)]
async fn a_finished_typed_stream_lets_its_sender_go() {
    let (tx, rx) = mpsc::channel(4);
    let mut stream = EventStream::from_event_channel(rx);
    tx.send(Ok(status("t1", TaskState::Completed)))
        .await
        .unwrap();
    assert!(stream.next().await.unwrap().is_ok());
    assert!(tx.is_closed(), "after a terminal event");

    let (tx, rx) = mpsc::channel(4);
    let mut stream = EventStream::from_event_channel(rx);
    tx.send(Ok(status("", TaskState::Working))).await.unwrap();
    assert!(stream.next().await.unwrap().is_err());
    assert!(
        tx.is_closed(),
        "after an event refused by the content check"
    );

    let (tx, rx) = mpsc::channel::<ClientResult<StreamResponse>>(4);
    let mut stream =
        EventStream::from_event_channel(rx).with_first_event_timeout(Duration::from_secs(1));
    assert!(matches!(
        stream.next().await,
        Some(Err(ClientError::Timeout(_)))
    ));
    assert!(tx.is_closed(), "after a silence bound");

    let (tx, rx) = mpsc::channel::<ClientResult<StreamResponse>>(4);
    drop(EventStream::from_event_channel(rx));
    assert!(tx.is_closed(), "after a drop");
}

/// The silence bounds hold on a typed source as on an SSE one: an event
/// resets the idle clock, and silence past it ends the stream.
#[tokio::test(start_paused = true)]
async fn the_idle_bound_holds_on_a_typed_source() {
    let (tx, rx) = mpsc::channel(4);
    let mut stream =
        EventStream::from_event_channel(rx).with_idle_timeout(Some(Duration::from_secs(10)));
    tokio::time::sleep(Duration::from_secs(8)).await;
    tx.send(Ok(status("t1", TaskState::Working))).await.unwrap();
    assert!(stream.next().await.unwrap().is_ok());
    tokio::time::sleep(Duration::from_secs(8)).await;
    tx.send(Ok(status("t1", TaskState::Working))).await.unwrap();
    assert!(stream.next().await.unwrap().is_ok(), "the clock was reset");
    let silent = stream.next().await;
    assert!(
        matches!(&silent, Some(Err(ClientError::Timeout(m))) if m.contains("idle")),
        "{silent:?}"
    );
    assert!(stream.next().await.is_none());
}

/// A typed stream needs no task and so no runtime to be built: an
/// out-of-tree transport may build one anywhere. Until R-006 this panicked
/// ("there is no reactor running"), as the bridge was spawned here.
#[test]
fn a_typed_stream_is_built_without_a_runtime() {
    let (_tx, rx) = mpsc::channel::<ClientResult<StreamResponse>>(1);
    drop(EventStream::from_event_channel(rx));
}
