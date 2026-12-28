// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The `tck-client-parse` behaviour: ACTS §10 client tests.
//!
//! A client test hands the agent a canonical wire payload and asks what this
//! SDK's *client* makes of it. The runner sends a `send_message` whose text
//! part names `tck-client-parse` and whose data part is
//! `{operation, wire_payload}`; the agent answers with a completed task
//! carrying, in a data part, whatever the client parsed.
//!
//! The payload is served by a loopback fixture, and a real
//! `a2a_protocol_client` client calls it — so the HTTP exchange, the
//! JSON-RPC envelope and id checks, and the decoding into this SDK's types
//! all run, as they would against a real agent. A fixture that answered with
//! a value already decoded would test nothing but `serde`.
//!
//! The fixture answers every request with the payload's `result` (or, for a
//! payload that is not an envelope, the payload itself) in a fresh JSON-RPC
//! envelope carrying the request's own id: the corpus's ids (`"req-001"`)
//! cannot match the id the client chose, and a client that checks ids is
//! right to.

use std::net::SocketAddr;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

use a2a_protocol_client::{ClientBuilder, ClientError};
use a2a_protocol_types::message::{Message, MessageId, Part, PartContent};
use a2a_protocol_types::params::{MessageSendParams, StreamRequest, TaskQueryParams};

/// Parsed input to `tck-client-parse`: either a single `wire_payload` or a
/// sequence of streaming frames (`wire_stream`).
pub(crate) enum ParseRequest {
    Unary {
        operation: String,
        wire_payload: Value,
    },
    Stream {
        operation: String,
        wire_stream: Vec<Value>,
    },
}

/// Reads `{operation, wire_payload | wire_stream}` from the message's data part.
pub(crate) fn request(message: &Message) -> Result<ParseRequest, String> {
    let data = message
        .parts
        .iter()
        .find_map(|p| match &p.content {
            PartContent::Data(v) => Some(v),
            _ => None,
        })
        .ok_or("tck-client-parse needs a data part with {operation, wire_payload|wire_stream}")?;
    let operation = data
        .get("operation")
        .and_then(Value::as_str)
        .ok_or("tck-client-parse: `operation` is missing")?
        .to_owned();
    if let Some(stream) = data.get("wire_stream") {
        let items = stream
            .as_array()
            .ok_or("tck-client-parse: `wire_stream` must be an array")?
            .clone();
        return Ok(ParseRequest::Stream {
            operation,
            wire_stream: items,
        });
    }
    let payload = data
        .get("wire_payload")
        .cloned()
        .ok_or("tck-client-parse: `wire_payload` is missing")?;
    Ok(ParseRequest::Unary {
        operation,
        wire_payload: payload,
    })
}

/// Runs `req` through this SDK's client against a loopback fixture serving the
/// canned wire payload/stream, and returns what the client parsed, as JSON.
pub(crate) async fn parse(req: ParseRequest) -> Result<Value, String> {
    match req {
        ParseRequest::Unary {
            operation,
            wire_payload,
        } => {
            let (addr, fixture) = serve_unary(wire_payload).await?;
            let base = format!("http://{addr}");
            let result = drive_unary(&operation, &base).await;
            fixture.abort();
            result
        }
        ParseRequest::Stream {
            operation,
            wire_stream,
        } => {
            let (addr, fixture) = serve_stream(wire_stream).await?;
            let base = format!("http://{addr}");
            let result = drive_stream(&operation, &base).await;
            fixture.abort();
            result
        }
    }
}

fn reserialize(e: serde_json::Error) -> String {
    format!("re-serializing: {e}")
}

/// What the client made of the payload: the decoded value, or — when the
/// payload was an A2A error — the error as the client surfaced it, in the
/// `{error: {code, message, data}}` shape ACTS compares (CLIENT-PARSE-004).
/// Anything else the client refused with is a parse failure.
fn surfaced(
    result: Result<Result<Value, serde_json::Error>, a2a_protocol_client::ClientError>,
) -> Result<Value, String> {
    match result {
        Ok(value) => value.map_err(reserialize),
        Err(a2a_protocol_client::ClientError::Protocol(e)) => Ok(json!({
            "error": {"code": e.code.as_i32(), "message": e.message, "data": e.data}
        })),
        Err(e) => Err(format!("client refused the response: {e}")),
    }
}

async fn drive_unary(operation: &str, base: &str) -> Result<Value, String> {
    match operation {
        "get_agent_card" => {
            let card = a2a_protocol_client::discovery::resolve_agent_card(base)
                .await
                .map_err(|e| format!("client refused the card: {e}"))?;
            serde_json::to_value(&card).map_err(reserialize)
        }
        other => {
            let client = ClientBuilder::new(base)
                .build()
                .map_err(|e| format!("client: {e}"))?;
            match other {
                "send_message" => {
                    let message = Message::user(
                        MessageId::new("client-parse"),
                        vec![Part::text("client parse")],
                    );
                    surfaced(
                        client
                            .send_message(MessageSendParams::new(message))
                            .await
                            .map(|v| serde_json::to_value(&v)),
                    )
                }
                "get_task" => surfaced(
                    client
                        .get_task(TaskQueryParams::new("client-parse"))
                        .await
                        .map(|v| serde_json::to_value(&v)),
                ),
                "get_extended_agent_card" => surfaced(
                    client
                        .get_extended_agent_card()
                        .await
                        .map(|v| serde_json::to_value(&v)),
                ),
                _ => Err(format!("tck-client-parse: no client call for {other}")),
            }
        }
    }
}

async fn drain_events(mut stream: a2a_protocol_client::EventStream) -> Result<Value, String> {
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        match item {
            Ok(ev) => {
                events.push(serde_json::to_value(&ev).map_err(reserialize)?);
            }
            // Canned streaming fixtures (e.g. CLIENT-PARSE-009) may close EOF
            // after a non-terminal event once all fixture frames are sent.
            Err(ClientError::IncompleteStream { .. }) if !events.is_empty() => break,
            Err(e) => return Err(format!("client refused the stream: {e}")),
        }
    }
    Ok(json!({ "events": events }))
}

async fn drive_stream(operation: &str, base: &str) -> Result<Value, String> {
    let client = ClientBuilder::new(base)
        .with_protocol_version(a2a_protocol_types::ProtocolVersion::V1_1)
        .build()
        .map_err(|e| format!("client: {e}"))?;
    match operation {
        "send_streaming_message" => {
            let message = Message::user(
                MessageId::new("client-parse"),
                vec![Part::text("client parse")],
            );
            let stream = client
                .stream_message(MessageSendParams::new(message))
                .await
                .map_err(|e| format!("client refused the stream: {e}"))?;
            drain_events(stream).await
        }
        "subscribe_to_task" => {
            let stream = client
                .subscribe_to_task("client-parse")
                .await
                .map_err(|e| format!("client refused the stream: {e}"))?;
            drain_events(stream).await
        }
        "send_live_message" => {
            let message = Message::user(
                MessageId::new("client-parse"),
                vec![Part::text("client parse")],
            );
            let session = client
                .send_live_message(StreamRequest::request(MessageSendParams::new(message)))
                .await
                .map_err(|e| format!("client refused the live stream: {e}"))?;
            let (_, stream) = session.split();
            drain_events(stream).await
        }
        other => Err(format!(
            "tck-client-parse: no streaming client call for {other}"
        )),
    }
}

/// The body the fixture sends for a request whose JSON-RPC id is `id`.
fn answer(payload: &Value, id: &Value, is_card_path: bool) -> Value {
    if !is_card_path
        && payload.get("jsonrpc").is_some()
        && let Some(error) = payload.get("error")
    {
        return json!({"jsonrpc": "2.0", "id": id, "error": error});
    }
    let inner = payload
        .get("result")
        .filter(|_| payload.get("jsonrpc").is_some())
        .unwrap_or(payload);
    if is_card_path {
        return inner.clone();
    }
    json!({"jsonrpc": "2.0", "id": id, "result": inner})
}

/// A loopback HTTP/1.1 listener answering every unary request from `payload`.
/// Aborting the returned handle stops it.
async fn serve_unary(payload: Value) -> Result<(SocketAddr, tokio::task::JoinHandle<()>), String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("fixture bind: {e}"))?;
    let addr = listener
        .local_addr()
        .map_err(|e| format!("fixture addr: {e}"))?;
    let handle = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let payload = payload.clone();
            tokio::spawn(async move {
                let Some((head, body)) = read_request(&mut stream).await else {
                    return;
                };
                let is_card_path = head
                    .lines()
                    .next()
                    .is_some_and(|l| l.contains("/.well-known/agent-card.json"));
                let id = serde_json::from_slice::<Value>(&body)
                    .ok()
                    .and_then(|v| v.get("id").cloned())
                    .unwrap_or(Value::Null);
                let body = answer(&payload, &id, is_card_path).to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    Ok((addr, handle))
}

/// A loopback HTTP/1.1 SSE listener answering each streaming request with the
/// frames in `frames`, re-issued under the caller's JSON-RPC request ID.
async fn serve_stream(
    frames: Vec<Value>,
) -> Result<(SocketAddr, tokio::task::JoinHandle<()>), String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("fixture bind: {e}"))?;
    let addr = listener
        .local_addr()
        .map_err(|e| format!("fixture addr: {e}"))?;
    let handle = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let frames = frames.clone();
            tokio::spawn(async move {
                let Some((_head, body)) = read_request(&mut stream).await else {
                    return;
                };
                let id = serde_json::from_slice::<Value>(&body)
                    .ok()
                    .and_then(|v| v.get("id").cloned())
                    .unwrap_or(Value::Null);
                let mut sse = String::from(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                     Cache-Control: no-cache\r\nConnection: close\r\n\r\n",
                );
                for frame in &frames {
                    let item = answer(frame, &id, false).to_string();
                    sse.push_str("data: ");
                    sse.push_str(&item);
                    sse.push_str("\n\n");
                }
                let _ = stream.write_all(sse.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    Ok((addr, handle))
}

/// Reads one request: the head as text, and a body of `Content-Length`
/// bytes. `None` on anything malformed or over 1 MiB.
async fn read_request(stream: &mut tokio::net::TcpStream) -> Option<(String, Vec<u8>)> {
    const LIMIT: usize = 1 << 20;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        if buf.len() > LIMIT {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let length = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())?
        })
        .unwrap_or(0)
        .min(LIMIT);
    let mut body = buf[head_end..].to_vec();
    while body.len() < length {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Some((head, body))
}

#[cfg(test)]
mod tests {
    use super::{ParseRequest, answer, parse};
    use serde_json::json;

    #[test]
    fn an_envelope_is_re_issued_under_the_request_id() {
        let payload = json!({"jsonrpc": "2.0", "id": "req-001", "result": {"x": 1}});
        let body = answer(&payload, &json!(7), false);
        assert_eq!(body, json!({"jsonrpc": "2.0", "id": 7, "result": {"x": 1}}));
    }

    #[test]
    fn a_card_is_served_bare_on_the_well_known_path() {
        let card = json!({"name": "A"});
        assert_eq!(answer(&card, &json!(null), true), card);
    }

    #[test]
    fn an_error_envelope_stays_an_error() {
        let payload = json!({"jsonrpc": "2.0", "id": "req-004",
                             "error": {"code": -32001, "message": "Task not found"}});
        let body = answer(&payload, &json!(3), false);
        assert_eq!(body["error"]["code"], -32001);
        assert!(body.get("result").is_none(), "{body}");
    }

    /// CLIENT-PARSE-004: an A2A error the client surfaces is the parse
    /// result, not a failure to parse.
    #[tokio::test]
    async fn the_client_surfaces_a_golden_error_through_http() {
        let payload = json!({"jsonrpc": "2.0", "id": "req-004",
                             "error": {"code": -32001, "message": "Task not found"}});
        let parsed = parse(ParseRequest::Unary {
            operation: "get_task".to_owned(),
            wire_payload: payload,
        })
        .await
        .expect("surfaced");
        assert_eq!(parsed["error"]["code"], -32001);
        assert!(
            parsed["error"]["message"]
                .as_str()
                .unwrap()
                .contains("not found")
        );
    }

    #[tokio::test]
    async fn the_client_parses_a_golden_task_through_http() {
        let payload = json!({
            "jsonrpc": "2.0", "id": "req-003",
            "result": {
                "id": "task-1", "contextId": "ctx-1",
                "status": {"state": "TASK_STATE_COMPLETED", "timestamp": "2025-05-25T20:00:00Z"}
            }
        });
        let parsed = parse(ParseRequest::Unary {
            operation: "get_task".to_owned(),
            wire_payload: payload,
        })
        .await
        .expect("parsed");
        assert_eq!(parsed["id"], "task-1");
        assert_eq!(parsed["status"]["state"], "TASK_STATE_COMPLETED");
    }

    #[tokio::test]
    async fn the_client_skips_unknown_stream_events_and_parses_stream_error() {
        let frames = vec![
            json!({
                "jsonrpc": "2.0", "id": "req-011",
                "result": {
                    "task": {
                        "id": "task-se-001", "contextId": "ctx-se-001",
                        "status": {"state": "TASK_STATE_WORKING"},
                        "generation": "2"
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0", "id": "req-011",
                "result": {
                    "futureEvent": {"taskId": "task-se-001", "detail": "future"}
                }
            }),
            json!({
                "jsonrpc": "2.0", "id": "req-011",
                "result": {
                    "error": {
                        "taskId": "task-se-001",
                        "code": "INVALID_ARGUMENT",
                        "message": "rejected",
                        "referenceId": "msg-se-1"
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0", "id": "req-011",
                "result": {
                    "statusUpdate": {
                        "taskId": "task-se-001", "contextId": "ctx-se-001",
                        "status": {"state": "TASK_STATE_COMPLETED"},
                        "generation": "3"
                    }
                }
            }),
        ];
        let parsed = parse(ParseRequest::Stream {
            operation: "send_live_message".to_owned(),
            wire_stream: frames,
        })
        .await
        .expect("parsed stream");
        let events = parsed["events"].as_array().expect("events array");
        assert_eq!(events.len(), 3, "{parsed}");
        assert_eq!(events[1]["error"]["code"], "INVALID_ARGUMENT");
        assert_eq!(events[1]["error"]["referenceId"], "msg-se-1");
        assert_eq!(
            events[2]["statusUpdate"]["status"]["state"],
            "TASK_STATE_COMPLETED"
        );
    }
}
