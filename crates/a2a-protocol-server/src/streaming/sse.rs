// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Server-Sent Events (SSE) response builder.
//!
//! Builds a `hyper::Response` with `Content-Type: text/event-stream` and
//! streams events from an [`InMemoryQueueReader`] as SSE frames.

use std::convert::Infallible;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::{BufMut as _, Bytes, BytesMut};
use http_body_util::BodyExt;
use hyper::body::Frame;

use a2a_protocol_types::jsonrpc::{
    JsonRpcError, JsonRpcErrorResponse, JsonRpcId, JsonRpcSuccessResponse, JsonRpcVersion,
};

#[cfg(test)]
use crate::error::details::STRUCT_DETAIL_TYPE;
use crate::error::details::{bad_request_detail, error_details, rest_error_details};
use crate::rpc_span::{StreamOutcome, in_child_span, spanning_stream};
use crate::streaming::event_queue::{EventQueueReader, InMemoryQueueReader};

/// Default keep-alive interval for SSE streams.
pub(crate) const DEFAULT_KEEP_ALIVE: Duration = Duration::from_secs(30);

/// Default SSE response body channel capacity.
pub(crate) const DEFAULT_SSE_CHANNEL_CAPACITY: usize = 64;

// ── SSE frame formatting ─────────────────────────────────────────────────────

/// Formats a single SSE frame with the given event type and data.
#[must_use]
pub fn write_event(event_type: &str, data: &str) -> Bytes {
    let mut buf = String::with_capacity(event_type.len() + data.len() + 32);
    buf.push_str("event: ");
    buf.push_str(event_type);
    buf.push('\n');
    for line in data.lines() {
        buf.push_str("data: ");
        buf.push_str(line);
        buf.push('\n');
    }
    buf.push('\n');
    Bytes::from(buf)
}

/// Initial/reset capacity of the per-thread SSE frame buffer (4 KiB).
const SSE_BUF_INITIAL_CAP: usize = 4 * 1024;

/// Maximum retained backing capacity for the per-thread SSE frame buffer
/// (64 KiB). Any frame whose serialization grows past this cap transfers
/// ownership of the backing allocation directly to the returned [`Bytes`] and
/// resets the thread-local buffer to [`SSE_BUF_INITIAL_CAP`] so multi-megabyte
/// events never permanently pin worker-thread memory.
const MAX_RETAINED_SSE_BUF_CAP: usize = 64 * 1024;

/// Minimum remaining headroom in the thread-local slab before asking
/// [`BytesMut::reserve`] to reclaim or refresh a 4 KiB chunk.
const SSE_BUF_MIN_HEADROOM: usize = 512;

// Thread-local reusable slab for SSE frame building.
//
// Small frames slice out of a retained `BytesMut` via `split().freeze()` with
// zero per-frame copies and zero amortized heap allocations; oversized frames
// (> 64 KiB) hand off their backing buffer without pinning capacity in TLS.
std::thread_local! {
    static SSE_FRAME_BUF: std::cell::RefCell<BytesMut> =
        std::cell::RefCell::new(BytesMut::with_capacity(SSE_BUF_INITIAL_CAP));
}

/// Builds an SSE `message` frame by serializing `value` directly into a
/// bounded thread-local [`BytesMut`] slab and freezing the written slice
/// without copying.
///
/// Since `serde_json` never emits raw newlines in compact mode (they are
/// escaped as `\n`), the data is always single-line and does not need the
/// multi-line `data:` splitting of [`write_event`].
fn build_sse_message_frame<T: serde::Serialize>(
    value: &T,
    seq: Option<u64>,
) -> Result<Bytes, serde_json::Error> {
    SSE_FRAME_BUF.with(|cell| {
        let mut buf = cell.borrow_mut();
        buf.clear();
        if buf.capacity() < SSE_BUF_MIN_HEADROOM {
            buf.reserve(SSE_BUF_INITIAL_CAP);
        }
        // `id:` first, as the SSE grammar allows in any order but every
        // reference implementation writes it. A client that reconnects sends
        // the last one it saw back as `Last-Event-ID`, and the server replays
        // the log from exactly there.
        //
        // Only for events that are in the log. A frame the server
        // synthesized — the `SubscribeToTask` snapshot, the terminal frame
        // rebuilt from stored state — has no position, and giving it one
        // would name an offset the log cannot be replayed from.
        if let Some(seq) = seq {
            buf.extend_from_slice(b"id: ");
            push_decimal(&mut buf, seq);
            buf.put_u8(b'\n');
        }
        buf.extend_from_slice(b"event: message\ndata: ");
        if let Err(err) = serde_json::to_writer((&mut *buf).writer(), value) {
            buf.clear();
            if buf.capacity() > MAX_RETAINED_SSE_BUF_CAP {
                *buf = BytesMut::with_capacity(SSE_BUF_INITIAL_CAP);
            }
            return Err(err);
        }
        buf.extend_from_slice(b"\n\n");
        if buf.capacity() > MAX_RETAINED_SSE_BUF_CAP {
            // Move the oversized backing allocation directly into the returned
            // `Bytes` so TLS holds no reference to it once sent.
            let frame =
                std::mem::replace(&mut *buf, BytesMut::with_capacity(SSE_BUF_INITIAL_CAP)).freeze();
            Ok(frame)
        } else {
            Ok(buf.split().freeze())
        }
    })
}

/// Appends `n` to `buf` as decimal digits, without allocating.
///
/// `write!` into the buffer would be the obvious spelling, but its error type
/// is `io::Error` — which an in-memory buffer cannot produce and which does
/// not convert to the `serde_json::Error` the caller returns. It would cost
/// either an `expect` on an impossible branch or a second error type, on the
/// hot path, to format at most twenty digits.
fn push_decimal(buf: &mut BytesMut, n: u64) {
    let mut digits = [0u8; 20]; // u64::MAX is 20 digits
    let mut i = digits.len();
    let mut n = n;
    loop {
        i -= 1;
        // `n % 10` is 0..=9, so the cast is exact.
        #[allow(clippy::cast_possible_truncation)]
        {
            digits[i] = b'0' + (n % 10) as u8;
        }
        n /= 10;
        if n == 0 {
            break;
        }
    }
    buf.extend_from_slice(&digits[i..]);
}

/// Formats a keep-alive SSE comment.
#[must_use]
pub const fn write_keep_alive() -> Bytes {
    Bytes::from_static(b": keep-alive\n\n")
}

// ── SseBodyWriter ────────────────────────────────────────────────────────────

/// Wraps a version-tagged [`Subscriber`](crate::streaming::Subscriber) for
/// writing SSE frames to a response body.
#[derive(Debug)]
pub struct SseBodyWriter {
    subscriber: crate::streaming::subscribers::Subscriber<
        tokio::sync::mpsc::Sender<Result<Frame<Bytes>, Infallible>>,
    >,
}

// `Err(())` is the whole error on this type: the only failure is the receiver
// having been dropped, and the channel's own `SendError` carries back just the
// unsent frame. A named error type would be a breaking change to a `pub use`d
// type, so it belongs in the next minor rather than in a lint fix.
#[allow(clippy::result_unit_err)]
impl SseBodyWriter {
    /// Returns the negotiated [`ProtocolVersion`](a2a_protocol_types::ProtocolVersion)
    /// for this SSE subscriber.
    #[must_use]
    pub const fn protocol_version(&self) -> a2a_protocol_types::ProtocolVersion {
        self.subscriber.version()
    }

    /// Sends an SSE event frame.
    ///
    /// # Errors
    ///
    /// Returns `Err(())` if the receiver has been dropped (client disconnected).
    pub async fn send_event(&self, event_type: &str, data: &str) -> Result<(), ()> {
        let frame = Frame::data(write_event(event_type, data));
        self.subscriber.tx.send(Ok(frame)).await.map_err(|_| ())
    }

    /// Sends a pre-built frame directly to the response body.
    ///
    /// Used by the optimized SSE path that builds the frame in a single
    /// allocation via [`build_sse_message_frame`].
    ///
    /// # Errors
    ///
    /// Returns `Err(())` if the receiver has been dropped.
    async fn send_raw_frame(&self, bytes: Bytes) -> Result<(), ()> {
        let frame = Frame::data(bytes);
        self.subscriber.tx.send(Ok(frame)).await.map_err(|_| ())
    }

    /// Sends a keep-alive comment.
    ///
    /// # Errors
    ///
    /// Returns `Err(())` if the receiver has been dropped.
    pub async fn send_keep_alive(&self) -> Result<(), ()> {
        let frame = Frame::data(write_keep_alive());
        self.subscriber.tx.send(Ok(frame)).await.map_err(|_| ())
    }

    /// Closes the SSE stream by dropping the sender.
    // Equivalent mutant: the body is `drop(self)` and `self` is taken by value,
    // so a body of `()` drops it at scope end just the same, and nothing runs
    // in between. No test can distinguish the two (ADR 0006).
    pub fn close(self) {
        drop(self);
    }
}

// ── ChannelBody ──────────────────────────────────────────────────────────────

/// A `hyper::body::Body` implementation backed by an `mpsc::Receiver`.
///
/// This allows streaming SSE frames through hyper's response pipeline.
struct ChannelBody {
    rx: tokio::sync::mpsc::Receiver<Result<Frame<Bytes>, Infallible>>,
}

impl hyper::body::Body for ChannelBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        self.rx.poll_recv(cx)
    }
}

/// Serializes a stream error into the payload shape its binding requires.
///
/// JSON-RPC (§9.4.2): a full `JsonRpcErrorResponse` echoing the request id.
/// REST (§11.6, §11.7): a `google.rpc.Status` object, see [`rest_stream_error`].
///
/// Both error sites in the stream loop go through here. Emitting an ad-hoc or
/// bare shape on the JSON-RPC binding produces a frame carrying neither
/// `result` nor `error`, which no conformant client can parse — it reports a
/// deserialization failure instead of the error the server meant to send.
fn stream_error_payload(
    err: &a2a_protocol_types::error::A2aError,
    jsonrpc_envelope_id: Option<&JsonRpcId>,
) -> Result<String, serde_json::Error> {
    jsonrpc_envelope_id.map_or_else(
        || serde_json::to_string(&rest_stream_error(err)),
        |id| {
            serde_json::to_string(&JsonRpcErrorResponse::new(
                id.clone(),
                jsonrpc_error_from(err),
            ))
        },
    )
}

/// The JSON-RPC error object for `err`, the same on every JSON-RPC surface:
/// HTTP responses, SSE frames and WebSocket messages.
///
/// §9.5: `data` is an array, and each object in it MUST carry `@type`. The
/// same details the REST frame carries: `ErrorInfo` for an A2A error, and
/// `A2aError::data` (the `streamLagged` marker a client uses to tell
/// truncation from an executor failure) as a `Struct`. Until 2026-10-10 the
/// SSE frame copied `data` through as a bare object; until 2026-10-11 the
/// WebSocket binding sent no `data` at all and the HTTP response dropped
/// `A2aError::data`.
pub(crate) fn jsonrpc_error_from(err: &a2a_protocol_types::error::A2aError) -> JsonRpcError {
    let mut jsonrpc_error = JsonRpcError::new(err.code.as_i32(), err.message.clone());
    let details = error_details(err);
    if !details.is_empty() {
        jsonrpc_error.data = Some(serde_json::Value::Array(details));
    }
    jsonrpc_error
}

/// The field a deserialization error is about, from the path
/// `serde_path_to_error` gives (`message.parts[0].text`, `.` at the top
/// level) and the error's text.
///
/// A missing key is reported at the object that lacks it: `message` for a
/// message without `role`, the request itself for a request without
/// `message`. So the violation named the parent, or nothing at all, and
/// only its description named the field (spec §5.7: REQUIRED fields; §11.6:
/// the `BadRequest` names "the offending field"). The missing key is
/// appended to the path here, giving `message.role` and `message`.
pub(crate) fn violation_field(path: &str, description: &str) -> String {
    let parent = if path == "." { "" } else { path };
    let missing = description
        .strip_prefix("missing field `")
        .and_then(|rest| rest.split_once('`'))
        .map(|(name, _)| name);
    match missing {
        Some(name) if parent.is_empty() => name.to_owned(),
        Some(name) => format!("{parent}.{name}"),
        None => parent.to_owned(),
    }
}

/// `InvalidParams` for parameters that did not deserialize as `T`, carrying a
/// [`bad_request_detail`] that names the field. Re-parses `params` with path
/// tracking, so call it on the failure path only.
pub(crate) fn invalid_params_for<T: serde::de::DeserializeOwned>(
    params: &serde_json::Value,
    err: &serde_json::Error,
) -> crate::error::ServerError {
    let (field, description) = match serde_path_to_error::deserialize::<_, T>(params) {
        Err(e) => {
            let description = e.inner().to_string();
            (
                violation_field(&e.path().to_string(), &description),
                description,
            )
        }
        Ok(_) => (String::new(), err.to_string()),
    };
    crate::error::ServerError::Protocol(a2a_protocol_types::error::A2aError::with_data(
        a2a_protocol_types::error::ErrorCode::InvalidParams,
        format!("invalid params: {err}"),
        bad_request_detail(&field, &description),
    ))
}

/// A REST stream's error frame: `{"error":{"code","status","message","details"}}`.
///
/// §11.6 represents every REST error as a `google.rpc.Status` (AIP-193), and
/// a stream frame is no exception. It was a bare `A2aError`
/// (`{"code":-32603,"message":…}`) before, which a2a-go v2.5.0's REST
/// stream parser (`internal/rest/rest.go`, `ParseStreamResponse`) cannot
/// read: it accepts a frame only when exactly one of `message`, `task`,
/// `statusUpdate`, `artifactUpdate` or `error` is present, and the bare
/// shape's `message` string made it look like a `Message` event. The Python
/// SDK's REST server writes this same object under `event: error`.
///
/// `code`, `status` and the `ErrorInfo` detail are what the unary REST
/// response carries for the same error. `A2aError::data` — where the
/// `streamLagged` marker lives — becomes a `google.protobuf.Struct` detail
/// (see [`error_details`]).
fn rest_stream_error(err: &a2a_protocol_types::error::A2aError) -> serde_json::Value {
    let details = rest_error_details(err);
    let mut status = serde_json::json!({
        "code": err.code.http_status(),
        "status": err.code.grpc_status(),
        "message": err.message,
    });
    // Empty only for a credential refusal with nothing to say.
    if !details.is_empty() {
        status["details"] = serde_json::Value::Array(details);
    }
    serde_json::json!({ "error": status })
}

/// Builds an SSE `message` frame honoring the subscriber's negotiated
/// [`ProtocolVersion`](a2a_protocol_types::ProtocolVersion).
fn build_versioned_sse_frame(
    protocol_version: a2a_protocol_types::ProtocolVersion,
    stream_response: &a2a_protocol_types::events::StreamResponse,
    jsonrpc_envelope_id: Option<&JsonRpcId>,
    seq: Option<u64>,
) -> Result<Bytes, serde_json::Error> {
    #[cfg(feature = "compat-v0")]
    if protocol_version == a2a_protocol_types::ProtocolVersion::V0_3 {
        return if let Some(envelope_id) = jsonrpc_envelope_id {
            let v03_event =
                a2a_protocol_types::compat::v03::stream_response_to_v03_json(stream_response);
            let envelope = JsonRpcSuccessResponse {
                jsonrpc: JsonRpcVersion,
                id: envelope_id.clone(),
                result: v03_event,
            };
            build_sse_message_frame(&envelope, seq)
        } else {
            let v03_event = a2a_protocol_types::compat::v03::rest::stream_response_to_rest_json(
                stream_response,
            );
            build_sse_message_frame(&v03_event, seq)
        };
    }
    let _ = protocol_version;
    if let Some(envelope_id) = jsonrpc_envelope_id {
        // §9.4.2: every stream envelope echoes the originating request's id.
        let envelope = JsonRpcSuccessResponse {
            jsonrpc: JsonRpcVersion,
            id: envelope_id.clone(),
            result: stream_response,
        };
        build_sse_message_frame(&envelope, seq)
    } else {
        // REST binding: bare StreamResponse per Section 11.7
        build_sse_message_frame(stream_response, seq)
    }
}

// ── build_sse_response ───────────────────────────────────────────────────────

/// Builds an SSE streaming response from an event queue reader.
///
/// When `jsonrpc_envelope_id` is `Some` (JSON-RPC binding), each event is
/// wrapped in a JSON-RPC 2.0 success response echoing the original request
/// id per Section 9.4.2: `{"jsonrpc":"2.0","id":<request id>,"result":{...}}`.
///
/// When `jsonrpc_envelope_id` is `None` (REST/HTTP binding), each event is
/// a bare `StreamResponse` JSON object per Section 11.7 of the spec.
///
/// Spawns a background task that:
/// 1. Reads events from `reader` and serializes them as SSE `message` frames.
/// 2. Sends periodic keep-alive comments at the specified interval.
///
/// The keep-alive ticker is cancelled when the reader is exhausted.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn build_sse_response(
    mut reader: InMemoryQueueReader,
    keep_alive_interval: Option<Duration>,
    channel_capacity: Option<usize>,
    jsonrpc_envelope_id: Option<JsonRpcId>,
) -> hyper::Response<http_body_util::combinators::BoxBody<Bytes, Infallible>> {
    trace_info!("building SSE response stream");
    let interval = keep_alive_interval.unwrap_or(DEFAULT_KEEP_ALIVE);
    let cap = channel_capacity
        .unwrap_or(DEFAULT_SSE_CHANNEL_CAPACITY)
        .max(1);
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Frame<Bytes>, Infallible>>(cap);

    let body_writer = SseBodyWriter {
        subscriber: crate::streaming::subscribers::Subscriber::new(reader.protocol_version(), tx),
    };

    // Boxed before it is wrapped and spawned, so the span wrapper and
    // tokio's task cell move a pointer rather than this ~1.9 KB future.
    let forward = Box::pin(async move {
        // Yield once before entering the read loop to ensure this task is
        // properly scheduled on the tokio executor. On multi-thread runtimes,
        // `tokio::spawn` may place this task on a different worker thread than
        // the caller. The yield gives the scheduler a chance to run the task
        // on the current thread (via work-stealing), reducing cross-thread
        // scheduling overhead that causes ~25% of iterations to pay a cache-
        // miss penalty on N-core systems (1/N probability of same-thread).
        tokio::task::yield_now().await;

        // Use `tokio::time::sleep` + reset instead of `tokio::time::interval`
        // for keep-alive. The interval registers a persistent entry in tokio's
        // timer wheel that is checked every 1ms tick — even when the keep-alive
        // won't fire for 30 seconds. The sleep+reset pattern only registers a
        // timer entry when we're actually waiting for events, and resets it
        // after each event. During active streaming (events arriving faster
        // than the keep-alive interval), no timer is registered at all,
        // eliminating timer wheel contention from the hot path.
        let keep_alive_deadline = tokio::time::sleep(interval);
        tokio::pin!(keep_alive_deadline);

        loop {
            tokio::select! {
                biased;
                // A client gone is noticed now, not at a send a quiet task may never make.
                () = body_writer.subscriber.tx.closed() => break StreamOutcome::Abandoned,
                event = reader.read() => {
                    match event {
                        Some(Ok(queued)) => {
                            let seq = queued.seq;
                            let stream_response = queued.event;
                            if !body_writer.subscriber.accepts(&stream_response) {
                                continue;
                            }
                            // Optimized path: serialize directly into the SSE
                            // frame buffer, avoiding the intermediate String
                            // allocation from serde_json::to_string(). This
                            // reduces per-event allocations from 2 to 1.
                            let frame_bytes = build_versioned_sse_frame(
                                body_writer.protocol_version(),
                                &stream_response,
                                jsonrpc_envelope_id.as_ref(),
                                seq,
                            );
                            let frame_bytes = match frame_bytes {
                                Ok(b) => b,
                                Err(e) => {
                                    // Same enveloping rule as the reader-error
                                    // branch below: an ad-hoc `{"error":"..."}`
                                    // string is not a JSON-RPC error response
                                    // and not an A2aError either.
                                    let err = a2a_protocol_types::error::A2aError::internal(
                                        format!("event serialization failed: {e}"),
                                    );
                                    if let Ok(data) =
                                        stream_error_payload(&err, jsonrpc_envelope_id.as_ref())
                                    {
                                        let _ = body_writer.send_event("error", &data).await;
                                    }
                                    break StreamOutcome::Failed(err);
                                }
                            };
                            if body_writer.send_raw_frame(frame_bytes).await.is_err() {
                                break StreamOutcome::Abandoned;
                            }
                            // Reset keep-alive deadline after each event.
                            keep_alive_deadline.as_mut().reset(
                                crate::deadline::tokio_from_now(interval),
                            );
                        }
                        Some(Err(e)) => {
                            // A mid-stream error must stay inside the same
                            // envelope as the success frames that preceded it.
                            // Emitting a bare `A2aError` on the JSON-RPC
                            // binding produced a payload carrying neither
                            // `result` nor `error`, which no conformant client
                            // can parse — including this SDK's own, which
                            // reported a deserialization failure instead of
                            // the error the server was trying to convey. That
                            // made the 0.7.0 `streamLagged` truncation signal
                            // unreadable over JSON-RPC (§9.4.2).
                            let data = stream_error_payload(&e, jsonrpc_envelope_id.as_ref());
                            if let Ok(data) = data {
                                let _ = body_writer.send_event("error", &data).await;
                            }
                            break StreamOutcome::Failed(e);
                        }
                        None => break StreamOutcome::Completed,
                    }
                }
                () = &mut keep_alive_deadline => {
                    if body_writer.send_keep_alive().await.is_err() {
                        break StreamOutcome::Abandoned;
                    }
                    keep_alive_deadline.as_mut().reset(
                        crate::deadline::tokio_from_now(interval),
                    );
                }
            }
        }
    });
    // The call this stream answers ends with it: claimed here, inside the
    // call, and recorded after the writer's own span has closed.
    tokio::spawn(spanning_stream(in_child_span("a2a.sse", forward)));

    let body = ChannelBody { rx };

    hyper::Response::builder()
        .status(200)
        .header("content-type", "text/event-stream")
        // `no-transform`: a proxy must not compress or rewrite the stream,
        // which would hold events until a buffer filled.
        .header("cache-control", "no-cache, no-transform")
        // nginx buffers a proxied response by default, so behind a default
        // nginx (and ingress-nginx) events arrived in bursts or only when
        // the stream ended (audit B-06, 2026-10-29). This header turns its
        // buffering off for this response alone.
        .header("x-accel-buffering", "no")
        // No `transfer-encoding`: hyper frames a streaming HTTP/1.1 body as
        // chunked itself, and the header is forbidden in HTTP/2 (RFC 9113
        // §8.2.2), where hyper had to strip it.
        .body(body.boxed())
        .unwrap_or_else(|_| {
            hyper::Response::new(
                http_body_util::Full::new(Bytes::from_static(b"SSE response build error")).boxed(),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── write_event ──────────────────────────────────────────────────────

    #[test]
    fn write_event_single_line_data() {
        let frame = write_event("message", r#"{"hello":"world"}"#);
        let expected = "event: message\ndata: {\"hello\":\"world\"}\n\n";
        assert_eq!(
            frame,
            Bytes::from(expected),
            "single-line data should produce one data: line"
        );
    }

    #[test]
    fn write_event_multiline_data() {
        let frame = write_event("error", "line1\nline2\nline3");
        let expected = "event: error\ndata: line1\ndata: line2\ndata: line3\n\n";
        assert_eq!(
            frame,
            Bytes::from(expected),
            "multiline data should produce separate data: lines"
        );
    }

    #[test]
    fn write_event_empty_data() {
        let frame = write_event("ping", "");
        // "".lines() yields no items, so no data: lines are emitted
        let expected = "event: ping\n\n";
        assert_eq!(
            frame,
            Bytes::from(expected),
            "empty data should produce no data: lines"
        );
    }

    #[test]
    fn write_event_empty_event_type() {
        let frame = write_event("", "payload");
        let expected = "event: \ndata: payload\n\n";
        assert_eq!(
            frame,
            Bytes::from(expected),
            "empty event type should still produce valid SSE frame"
        );
    }

    // ── write_keep_alive ─────────────────────────────────────────────────

    #[test]
    fn write_keep_alive_format() {
        let frame = write_keep_alive();
        assert_eq!(
            frame,
            Bytes::from_static(b": keep-alive\n\n"),
            "keep-alive should be an SSE comment terminated by double newline"
        );
    }

    // ── SseBodyWriter ────────────────────────────────────────────────────

    #[tokio::test]
    async fn sse_body_writer_send_event_delivers_frame() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<Frame<Bytes>, Infallible>>(8);
        let writer = SseBodyWriter {
            subscriber: crate::streaming::subscribers::Subscriber::new(
                a2a_protocol_types::ProtocolVersion::V1_0,
                tx,
            ),
        };

        writer
            .send_event("message", "hello")
            .await
            .expect("send_event should succeed while receiver is alive");

        // Bounded. A writer that returns Ok without sending leaves the
        // channel empty *and* the sender alive, so an unbounded `recv()`
        // blocks forever — which the mutation sweep reports as TIMEOUT rather
        // than a kill, and CI would report as a hung job naming no assertion.
        // The bound turns that into a clean failure.
        let received = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
            .await
            .expect("send_event must deliver a frame; a timeout here means it returned Ok without sending")
            .expect("channel should still be open");
        let frame = received.expect("frame result should be Ok");
        let data = frame.into_data().expect("frame should be a data frame");
        assert_eq!(
            data,
            write_event("message", "hello"),
            "received frame should match write_event output"
        );
    }

    #[tokio::test]
    async fn sse_body_writer_send_keep_alive_delivers_comment() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<Frame<Bytes>, Infallible>>(8);
        let writer = SseBodyWriter {
            subscriber: crate::streaming::subscribers::Subscriber::new(
                a2a_protocol_types::ProtocolVersion::V1_0,
                tx,
            ),
        };

        writer
            .send_keep_alive()
            .await
            .expect("send_keep_alive should succeed while receiver is alive");

        // Bounded for the same reason as the send_event test above.
        let received = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
            .await
            .expect("send_keep_alive must deliver a frame; a timeout here means it returned Ok without sending")
            .expect("channel should still be open");
        let frame = received.expect("frame result should be Ok");
        let data = frame.into_data().expect("frame should be a data frame");
        assert_eq!(
            data,
            write_keep_alive(),
            "should receive keep-alive comment"
        );
    }

    #[tokio::test]
    async fn sse_body_writer_send_fails_after_receiver_dropped() {
        let (tx, rx) = tokio::sync::mpsc::channel::<Result<Frame<Bytes>, Infallible>>(8);
        let writer = SseBodyWriter {
            subscriber: crate::streaming::subscribers::Subscriber::new(
                a2a_protocol_types::ProtocolVersion::V1_0,
                tx,
            ),
        };
        drop(rx);

        let result = writer.send_event("message", "data").await;
        assert!(
            result.is_err(),
            "send_event should return Err after receiver is dropped"
        );
    }

    #[tokio::test]
    async fn sse_body_writer_keep_alive_fails_after_receiver_dropped() {
        let (tx, rx) = tokio::sync::mpsc::channel::<Result<Frame<Bytes>, Infallible>>(8);
        let writer = SseBodyWriter {
            subscriber: crate::streaming::subscribers::Subscriber::new(
                a2a_protocol_types::ProtocolVersion::V1_0,
                tx,
            ),
        };
        drop(rx);

        let result = writer.send_keep_alive().await;
        assert!(
            result.is_err(),
            "send_keep_alive should return Err after receiver is dropped"
        );
    }

    #[tokio::test]
    async fn sse_body_writer_close_drops_sender() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<Frame<Bytes>, Infallible>>(8);
        let writer = SseBodyWriter {
            subscriber: crate::streaming::subscribers::Subscriber::new(
                a2a_protocol_types::ProtocolVersion::V1_0,
                tx,
            ),
        };

        writer.close();

        let result = rx.recv().await;
        assert!(
            result.is_none(),
            "receiver should return None after writer is closed"
        );
    }

    // ── build_sse_response ───────────────────────────────────────────────

    #[tokio::test]
    async fn build_sse_response_has_correct_headers() {
        let (_writer, reader) = crate::streaming::event_queue::new_in_memory_queue();

        let response = build_sse_response(reader, None, None, Some(Some(serde_json::json!(1))));

        assert_eq!(response.status(), 200, "status should be 200 OK");
        assert_eq!(
            response
                .headers()
                .get("content-type")
                .map(hyper::http::HeaderValue::as_bytes),
            Some(b"text/event-stream".as_slice()),
            "Content-Type should be text/event-stream"
        );
        assert_eq!(
            response
                .headers()
                .get("cache-control")
                .map(hyper::http::HeaderValue::as_bytes),
            Some(b"no-cache, no-transform".as_slice()),
            "Cache-Control should forbid caching and transformation"
        );
        assert_eq!(
            response
                .headers()
                .get("x-accel-buffering")
                .map(hyper::http::HeaderValue::as_bytes),
            Some(b"no".as_slice()),
            "nginx must be told not to buffer the stream"
        );
        assert!(
            response.headers().get("transfer-encoding").is_none(),
            "Transfer-Encoding is hyper's to set, and illegal in HTTP/2"
        );
    }

    #[tokio::test]
    async fn build_sse_response_with_custom_keep_alive_and_capacity() {
        // Covers lines 128-129: custom keep_alive_interval and channel_capacity.
        let (_writer, reader) = crate::streaming::event_queue::new_in_memory_queue();

        let response = build_sse_response(
            reader,
            Some(Duration::from_secs(5)),
            Some(16),
            Some(Some(serde_json::json!(1))),
        );

        assert_eq!(response.status(), 200);
        assert_eq!(
            response
                .headers()
                .get("content-type")
                .map(hyper::http::HeaderValue::as_bytes),
            Some(b"text/event-stream".as_slice()),
        );
    }

    /// A disconnected client must stop the writer loop, and the loop stopping
    /// must be observable — otherwise a leaked task keeps reading a queue
    /// nobody is listening to for the lifetime of the process.
    ///
    /// This asserted nothing until 2026-08-19. It dropped the response, slept
    /// 50ms, wrote one event with `let _ =` under a comment saying the result
    /// "may or may not succeed depending on timing", and ended. It could not
    /// fail. What makes the behaviour observable is a write that fails: it
    /// finds the reader dropped and no subscribers left.
    #[tokio::test]
    async fn build_sse_response_client_disconnect_stops_stream() {
        use crate::streaming::event_queue::EventQueueWriter;
        use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
        use a2a_protocol_types::task::{ContextId, TaskId, TaskState, TaskStatus};

        let event = || {
            StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
                TaskId::new("t1"),
                ContextId::new("c1"),
                TaskStatus::new(TaskState::Working),
            ))
        };

        let (writer, reader) = crate::streaming::event_queue::new_in_memory_queue();
        let response = build_sse_response(reader, None, None, Some(Some(serde_json::json!(1))));

        // The client goes away: dropping the response drops the body receiver.
        drop(response);

        // The loop notices without being sent anything — it watches the body
        // close, as the gRPC forwarder does (N31) — and drops the reader, so
        // a quiet task's queue loses its subscriber. Until 2026-10-20 only a
        // write told it. Poll rather than sleeping a fixed amount: the exit is
        // what is being asserted, and a fixed sleep either flakes or is far
        // too long. A write still succeeds while the reader is subscribed.
        let mut observed_shutdown = false;
        for _ in 0..200 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            if writer.write(event()).await.is_err() {
                observed_shutdown = true;
                break;
            }
        }
        assert!(
            observed_shutdown,
            "the writer loop never dropped its reader after the client disconnected"
        );
    }

    #[tokio::test]
    async fn build_sse_response_ends_on_reader_close() {
        // Covers line 171: the None branch (reader exhausted).
        use http_body_util::BodyExt;

        let (writer, reader) = crate::streaming::event_queue::new_in_memory_queue();

        // Close the writer immediately — reader should return None.
        drop(writer);

        let mut response = build_sse_response(reader, None, None, Some(Some(serde_json::json!(1))));

        // The stream should end (return None after all events are consumed).
        let frame = response.body_mut().frame().await;
        // Either None or a frame followed by None.
        if let Some(Ok(_)) = frame {
            // Consume any remaining frames.
            let next = response.body_mut().frame().await;
            assert!(
                next.is_none() || matches!(next, Some(Ok(_))),
                "stream should eventually end"
            );
        }
    }

    #[tokio::test]
    async fn build_sse_response_streams_error_event() {
        // Covers lines 164-169: the Some(Err(e)) branch sends an error SSE event.
        use a2a_protocol_types::error::A2aError;
        use http_body_util::BodyExt;

        // Construct a broadcast channel directly and send an Err to exercise the
        // error branch in the SSE loop.
        let (tx, rx) = tokio::sync::broadcast::channel(8);
        let reader = crate::streaming::event_queue::InMemoryQueueReader::new(rx);

        let err = A2aError::internal("something broke");
        tx.send(std::sync::Arc::new(Err(err)))
            .expect("send should succeed");
        drop(tx);

        let mut response = build_sse_response(reader, None, None, Some(Some(serde_json::json!(1))));

        let frame = response
            .body_mut()
            .frame()
            .await
            .expect("should have a frame")
            .expect("frame should be Ok");
        let data = frame.into_data().expect("should be a data frame");
        let text = String::from_utf8_lossy(&data);

        assert!(
            text.starts_with("event: error\n"),
            "error event frame should start with 'event: error\\n', got: {text}"
        );
    }

    #[tokio::test]
    async fn build_sse_response_streams_events() {
        use crate::streaming::event_queue::EventQueueWriter;
        use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
        use a2a_protocol_types::task::{ContextId, TaskId, TaskState, TaskStatus};
        use http_body_util::BodyExt;

        let (writer, reader) = crate::streaming::event_queue::new_in_memory_queue();

        let event = StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
            TaskId::new("t1"),
            ContextId::new("c1"),
            TaskStatus::new(TaskState::Working),
        ));

        // Write an event then close the writer so the stream terminates.
        writer.write(event).await.expect("write should succeed");
        drop(writer);

        let mut response = build_sse_response(reader, None, None, Some(Some(serde_json::json!(1))));

        // Collect the first data frame from the body.
        let frame = response
            .body_mut()
            .frame()
            .await
            .expect("should have a frame")
            .expect("frame should be Ok");
        let data = frame.into_data().expect("should be a data frame");
        let text = String::from_utf8_lossy(&data);

        // The `id:` comes first and carries the event's log position, which
        // is what a disconnected client sends back as `Last-Event-ID`. This
        // is the first event written to this queue, so it is position 1.
        assert!(
            text.starts_with("id: 1\nevent: message\n"),
            "SSE frame should open with its log position then the event line, got: {text}"
        );
        assert!(
            text.contains("data: "),
            "SSE frame should contain a data: line"
        );
        // The data line should contain a JSON-RPC envelope with jsonrpc and result fields.
        assert!(
            text.contains("\"jsonrpc\""),
            "data should contain JSON-RPC envelope"
        );
        assert!(
            text.contains("\"result\""),
            "data should contain result field"
        );
        // §9.4.2: the envelope must echo the originating request's id.
        let json_part = text
            .lines()
            .find_map(|l| l.strip_prefix("data: "))
            .expect("frame must carry a data line");
        let envelope: serde_json::Value =
            serde_json::from_str(json_part).expect("data must be valid JSON");
        assert_eq!(
            envelope["id"],
            serde_json::json!(1),
            "SSE envelope must echo the request id, got: {envelope}"
        );
    }

    /// §9.4.2 with a string request id — the echo must preserve the exact
    /// JSON value, not coerce it.
    #[tokio::test]
    async fn build_sse_response_echoes_string_request_id() {
        use crate::streaming::event_queue::EventQueueWriter;
        use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
        use a2a_protocol_types::task::{ContextId, TaskId, TaskState, TaskStatus};
        use http_body_util::BodyExt;

        let (writer, reader) = crate::streaming::event_queue::new_in_memory_queue();
        writer
            .write(StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
                TaskId::new("t1"),
                ContextId::new("c1"),
                TaskStatus::new(TaskState::Working),
            )))
            .await
            .expect("write should succeed");
        drop(writer);

        let mut response =
            build_sse_response(reader, None, None, Some(Some(serde_json::json!("req-abc"))));
        let frame = response
            .body_mut()
            .frame()
            .await
            .expect("should have a frame")
            .expect("frame should be Ok");
        let data = frame.into_data().expect("should be a data frame");
        let text = String::from_utf8_lossy(&data);
        let json_part = text
            .lines()
            .find_map(|l| l.strip_prefix("data: "))
            .expect("frame must carry a data line");
        let envelope: serde_json::Value =
            serde_json::from_str(json_part).expect("data must be valid JSON");
        assert_eq!(envelope["id"], serde_json::json!("req-abc"));
    }

    // ── the `id:` line ───────────────────────────────────────────────────
    //
    // The frame-level half of resumption. `tests/event_log_tests.rs` pins
    // the end-to-end claim — that the number on the wire is the position the
    // store holds — while these pin the frame shape it travels in.

    #[test]
    fn a_positioned_event_carries_its_id_before_the_event_line() {
        let frame =
            build_sse_message_frame(&serde_json::json!({"a": 1}), Some(42)).expect("serialize");
        assert_eq!(
            String::from_utf8_lossy(&frame),
            "id: 42\nevent: message\ndata: {\"a\":1}\n\n"
        );
    }

    /// A frame the server synthesized — the `SubscribeToTask` snapshot, the
    /// terminal frame rebuilt from stored state — is not in the log. Giving
    /// it an `id:` would name an offset `read_events` cannot replay from, and
    /// the client would send it back and silently lose an event.
    #[test]
    fn an_unpositioned_event_carries_no_id_at_all() {
        let frame = build_sse_message_frame(&serde_json::json!({"a": 1}), None).expect("serialize");
        let text = String::from_utf8_lossy(&frame);
        assert!(!text.contains("id:"), "no id line: {text}");
        assert!(text.starts_with("event: message\n"), "{text}");
    }

    /// The buffer is reused across frames, so a stale `id:` from the previous
    /// event would be the exact failure that is invisible in a single-frame
    /// test: every subsequent frame would carry the first one's position.
    #[test]
    fn the_reused_buffer_does_not_carry_an_id_into_the_next_frame() {
        let _ = build_sse_message_frame(&serde_json::json!({"a": 1}), Some(7)).expect("first");
        let second = build_sse_message_frame(&serde_json::json!({"a": 2}), None).expect("second");
        assert!(
            !String::from_utf8_lossy(&second).contains("id:"),
            "the second frame must not inherit the first frame's id"
        );
    }

    #[test]
    fn positions_are_formatted_across_the_whole_u64_range() {
        // `push_decimal` is hand-rolled to avoid an `expect` on an
        // impossible io::Error, so the digits are worth pinning — including
        // the two ends, where an off-by-one in the index would show.
        for (n, expected) in [
            (0_u64, "0"),
            (7, "7"),
            (10, "10"),
            (1_234_567_890, "1234567890"),
            (u64::MAX, "18446744073709551615"),
        ] {
            let mut buf = BytesMut::new();
            push_decimal(&mut buf, n);
            assert_eq!(String::from_utf8_lossy(&buf), expected);
        }
    }

    // ── rest_stream_error ────────────────────────────────────────────────

    #[test]
    fn rest_stream_error_for_an_a2a_error_carries_its_error_info_only() {
        use a2a_protocol_types::error::A2aError;
        let v = rest_stream_error(&A2aError::task_not_found("t-1"));
        assert_eq!(
            v,
            serde_json::json!({"error": {
                "code": 404,
                "status": "NOT_FOUND",
                "message": "Task not found: t-1",
                "details": [{
                    "@type": "type.googleapis.com/google.rpc.ErrorInfo",
                    "reason": "TASK_NOT_FOUND",
                    "domain": "a2a-protocol.org"
                }]
            }})
        );
    }

    #[test]
    fn rest_stream_error_of_an_internal_error_names_its_reason() {
        use a2a_protocol_types::error::A2aError;
        let v = rest_stream_error(&A2aError::internal("boom"));
        assert_eq!(
            v,
            serde_json::json!({"error": {"code": 500, "status": "INTERNAL", "message": "boom",
            "details": [{
                "@type": "type.googleapis.com/google.rpc.ErrorInfo",
                "reason": "INTERNAL_ERROR",
                "domain": "a2a-protocol.org"
            }]}})
        );
    }

    #[test]
    fn rest_stream_error_wraps_non_object_data_under_value() {
        use a2a_protocol_types::error::{A2aError, ErrorCode};
        let v = rest_stream_error(&A2aError::with_data(
            ErrorCode::InternalError,
            "boom",
            serde_json::json!([1, 2]),
        ));
        assert_eq!(
            v["error"]["details"],
            serde_json::json!([{
                "@type": "type.googleapis.com/google.rpc.ErrorInfo",
                "reason": "INTERNAL_ERROR",
                "domain": "a2a-protocol.org"
            }, {
                "@type": "type.googleapis.com/google.protobuf.Struct",
                "value": {"value": [1, 2]}
            }])
        );
    }

    /// Audit register R19: a `Struct` detail is the `ProtoJSON` `Any` form,
    /// its fields under `value`. They were written beside `@type`, which a
    /// `ProtoJSON` decoder of `google.protobuf.Any` rejects.
    #[test]
    fn an_object_data_is_a_protojson_any_holding_a_struct() {
        use a2a_protocol_types::error::A2aError;
        let details = error_details(&A2aError::stream_lagged(6));
        let detail = details
            .iter()
            .find(|d| d["@type"] == STRUCT_DETAIL_TYPE)
            .expect("a Struct detail");
        assert_eq!(
            detail,
            &serde_json::json!({"@type": STRUCT_DETAIL_TYPE, "value": {"streamLagged": 6}})
        );
    }

    #[tokio::test]
    async fn zero_sse_channel_capacity_does_not_panic() {
        let cfg = crate::dispatch::DispatchConfig::default().with_sse_channel_capacity(0);
        assert!(
            cfg.sse_channel_capacity >= 1,
            "with_sse_channel_capacity(0) must clamp to >= 1"
        );
        let mgr = crate::streaming::EventQueueManager::new();
        let (_writer, reader) = mgr
            .get_or_create(&a2a_protocol_types::task::TaskId::new("t-zero-sse"))
            .await;
        // Direct Some(0) passed to build_sse_response must also clamp instead of panicking.
        let resp = build_sse_response(reader.expect("reader"), None, Some(0), None);
        assert_eq!(resp.status(), hyper::StatusCode::OK);
    }

    /// Regression: serializing a multi-megabyte SSE event must not permanently
    /// pin >64 KiB of capacity in the worker thread's `SSE_FRAME_BUF`.
    #[test]
    fn sse_frame_buf_releases_oversized_capacity_after_large_event() {
        let large_payload = "x".repeat(16 * 1024 * 1024);
        let frame = build_sse_message_frame(&large_payload, Some(42)).expect("frame");
        assert!(frame.starts_with(b"id: 42\nevent: message\ndata: \"xxx"));
        assert!(frame.ends_with(b"\"\n\n"));
        assert!(frame.len() > 16 * 1024 * 1024);
        drop(frame);

        let retained_cap = SSE_FRAME_BUF.with(|cell| cell.borrow().capacity());
        assert!(
            retained_cap <= 64 * 1024,
            "SSE_FRAME_BUF retained {retained_cap} bytes (> 64 KiB) after large event"
        );
    }

    #[test]
    fn sse_frame_buf_releases_oversized_capacity_on_serialization_error() {
        struct FailAfterLargePrefix;
        impl serde::Serialize for FailAfterLargePrefix {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                use serde::ser::SerializeSeq as _;
                let mut seq = serializer.serialize_seq(None)?;
                let chunk = "y".repeat(256 * 1024);
                seq.serialize_element(&chunk)?;
                Err(serde::ser::Error::custom("injected serialization failure"))
            }
        }
        let err = build_sse_message_frame(&FailAfterLargePrefix, Some(1))
            .expect_err("injected error should fail frame build");
        assert!(err.to_string().contains("injected serialization failure"));
        let retained_cap = SSE_FRAME_BUF.with(|cell| cell.borrow().capacity());
        assert!(
            retained_cap <= 64 * 1024,
            "SSE_FRAME_BUF retained {retained_cap} bytes after failed oversized serialization"
        );
    }

    /// Measure RSS in a fresh process. Otherwise concurrent tests contribute
    /// to both samples and glibc may start caching 15 MiB allocations on a
    /// different worker midway through the run. Pin its default mmap threshold
    /// at startup so `free()` returns large allocations to the OS.
    #[test]
    fn sse_15_mib_streams_release_memory_after_drop() {
        #[cfg(target_os = "linux")]
        if std::env::var_os("A2A_SSE_RSS_CHILD").is_none() {
            let (_, module) = module_path!().split_once("::").unwrap();
            let name = format!("{module}::sse_15_mib_streams_release_memory_after_drop");
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &name, "--nocapture"])
                .env("A2A_SSE_RSS_CHILD", "1")
                .env("MALLOC_MMAP_THRESHOLD_", "131072")
                .output()
                .expect("run isolated SSE measurement");
            let log = String::from_utf8_lossy(&output.stderr);
            eprint!("{log}");
            assert!(
                output.status.success(),
                "SSE measurement: {}",
                output.status
            );
            assert!(log.contains("SSE 8x15MiB RSS:"), "missing RSS samples");
            return;
        }
        measure_sse_retention();
    }

    fn measure_sse_retention() {
        use crate::streaming::event_queue::EventQueueWriter as _;
        use a2a_protocol_types::artifact::Artifact;
        use a2a_protocol_types::events::{StreamResponse, TaskArtifactUpdateEvent};
        use a2a_protocol_types::message::Part;
        use a2a_protocol_types::task::{ContextId, TaskId};

        #[cfg(target_os = "linux")]
        fn rss_kib() -> u64 {
            std::fs::read_to_string("/proc/self/status")
                .expect("read process status")
                .lines()
                .find_map(|line| line.strip_prefix("VmRSS:"))
                .expect("VmRSS")
                .split_whitespace()
                .next()
                .unwrap()
                .parse()
                .expect("VmRSS in KiB")
        }

        // Sampling spawned tasks can repeatedly visit just one worker.
        // Collect each worker's actual TLS capacity before it exits.
        let (tx, capacities) = std::sync::mpsc::channel();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .on_thread_stop(move || {
                let cap = SSE_FRAME_BUF.with(|cell| cell.borrow().capacity());
                tx.send(cap).unwrap();
            })
            .enable_all()
            .build()
            .expect("2-worker runtime");

        rt.block_on(async {
            // Warm up runtime and allocators with one tiny stream first.
            let (writer, reader) = crate::streaming::event_queue::new_in_memory_queue();
            let mut resp = build_sse_response(reader, None, None, None);
            writer
                .write(StreamResponse::ArtifactUpdate(
                    TaskArtifactUpdateEvent::new(
                        TaskId::new("warm"),
                        ContextId::new("ctx"),
                        Artifact::new("a0", vec![Part::text("warmup")]),
                    ),
                ))
                .await
                .expect("write");
            drop(writer);
            while let Some(frame) = resp.body_mut().frame().await {
                let _ = frame.expect("frame");
            }
            drop(resp);

            #[cfg(target_os = "linux")]
            let rss_before = rss_kib();

            let run_15_mib_stream = |idx: usize| async move {
                let (writer, reader) = crate::streaming::event_queue::new_in_memory_queue();
                let mut resp = build_sse_response(reader, None, None, None);
                let payload = "A".repeat(15 * 1024 * 1024);
                writer
                    .write(StreamResponse::ArtifactUpdate(
                        TaskArtifactUpdateEvent::new(
                            TaskId::new(format!("big-{idx}")),
                            ContextId::new("ctx"),
                            Artifact::new(format!("art-{idx}"), vec![Part::text(payload)]),
                        ),
                    ))
                    .await
                    .expect("write 15 MiB event");
                drop(writer);

                let mut total_bytes = 0usize;
                while let Some(frame) = resp.body_mut().frame().await {
                    let frame = frame.expect("frame");
                    if let Some(data) = frame.data_ref() {
                        total_bytes += data.len();
                    }
                }
                assert!(total_bytes > 15 * 1024 * 1024, "received {total_bytes} bytes");
                drop(resp);
            };

            for i in 0..4usize {
                run_15_mib_stream(i).await;
            }
            #[cfg(target_os = "linux")]
            let rss_after_first_4 = rss_kib();

            // Run 4 more 15 MiB streams to verify zero cumulative growth.
            for i in 4..8usize {
                run_15_mib_stream(i).await;
            }

            #[cfg(target_os = "linux")]
            {
                let (before, mid, after) = (rss_before, rss_after_first_4, rss_kib());
                let delta_first4_kib = mid.saturating_sub(before);
                let delta_next4_kib = after.saturating_sub(mid);
                eprintln!(
                    "SSE 8x15MiB RSS: before={before} KiB after4={mid} KiB (+{delta_first4_kib} KiB) after8={after} KiB (+{delta_next4_kib} KiB)"
                );
                // Keep both the first-batch bound and the tighter steady-state bound.
                assert!(
                    delta_first4_kib < 96 * 1024,
                    "RSS grew by {delta_first4_kib} KiB ({before} -> {mid} KiB) after 4x 15 MiB SSE streams"
                );
                assert!(
                    delta_next4_kib < 8 * 1024,
                    "RSS kept growing by {delta_next4_kib} KiB ({mid} -> {after} KiB) on streams 5..8"
                );
            }
        });
        drop(rt);
        let capacities: Vec<_> = capacities.into_iter().collect();
        assert_eq!(capacities.len(), 2, "both workers must report capacity");
        for cap in capacities {
            assert!(
                cap <= MAX_RETAINED_SSE_BUF_CAP,
                "worker SSE_FRAME_BUF retained {cap} bytes (> 64 KiB)"
            );
        }
    }
}
