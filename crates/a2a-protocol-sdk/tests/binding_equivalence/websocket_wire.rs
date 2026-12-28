// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Outside-in wire-level conformance checks for the §12 WebSocket custom
//! binding.
//!
//! Unlike the client-driven equivalence modules, every request here speaks
//! raw JSON-RPC 2.0 text frames directly over `tokio-tungstenite` so wire
//! envelope structure, `TASK_STATE_*` spelling, streaming frame correlation,
//! push-config CRUD, malformed-frame recovery, and HTTP upgrade auth/version
//! negotiation are verified independently of `a2a-protocol-client`.

use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::{Error as WsError, Message as WsMessage};

use crate::functionality::{HOOK, uuid_like};
use crate::harness::{Binding, HOLD, TOKEN, serve};

const VALID_TASK_STATES: &[&str] = &[
    "TASK_STATE_UNSPECIFIED",
    "TASK_STATE_SUBMITTED",
    "TASK_STATE_WORKING",
    "TASK_STATE_INPUT_REQUIRED",
    "TASK_STATE_AUTH_REQUIRED",
    "TASK_STATE_COMPLETED",
    "TASK_STATE_FAILED",
    "TASK_STATE_CANCELED",
    "TASK_STATE_REJECTED",
];

fn make_send_params(text: &str, context_id: Option<&str>) -> Value {
    let mut message = json!({
        "role": "ROLE_USER",
        "parts": [{"text": text}],
        "messageId": uuid_like(),
    });
    if let Some(ctx) = context_id {
        message["contextId"] = json!(ctx);
    }
    json!({ "message": message })
}

async fn ws_connect_with_headers(
    ws_url: &str,
    version: Option<&str>,
    bearer: Option<&str>,
) -> Result<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    u16,
> {
    let mut req = ws_url.into_client_request().expect("valid ws url");
    if let Some(v) = version {
        req.headers_mut()
            .insert("a2a-version", v.parse().expect("valid a2a-version header"));
    }
    if let Some(tok) = bearer {
        req.headers_mut().insert(
            "authorization",
            format!("Bearer {tok}")
                .parse()
                .expect("valid authorization header"),
        );
    }
    match tokio_tungstenite::connect_async(req).await {
        Ok((stream, _)) => Ok(stream),
        Err(WsError::Http(resp)) => Err(resp.status().as_u16()),
        Err(other) => panic!("unexpected websocket connect error for {ws_url}: {other}"),
    }
}

async fn ws_rpc_with_id(
    ws_url: &str,
    id: &str,
    method: &str,
    params: Value,
    bearer: Option<&str>,
) -> Value {
    let mut ws = ws_connect_with_headers(ws_url, Some("1.0"), bearer)
        .await
        .expect("websocket upgrade must succeed");
    let frame = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    });
    ws.send(WsMessage::Text(frame.to_string().into()))
        .await
        .expect("send text frame");

    loop {
        let msg = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("timed out awaiting websocket response")
            .expect("websocket closed before responding")
            .expect("websocket read error");
        match msg {
            WsMessage::Text(text) => {
                return serde_json::from_str(&text)
                    .unwrap_or_else(|e| panic!("websocket reply is not JSON: {e}: {text}"));
            }
            WsMessage::Close(_) => panic!("websocket closed before answering {method}"),
            _ => {}
        }
    }
}

async fn ws_rpc(ws_url: &str, method: &str, params: Value) -> Value {
    let id = uuid_like();
    ws_rpc_with_id(ws_url, &id, method, params, None).await
}

async fn ws_send_raw(ws_url: &str, payload: &str) -> Option<Value> {
    let mut ws = ws_connect_with_headers(ws_url, Some("1.0"), None)
        .await
        .expect("websocket upgrade must succeed");
    ws.send(WsMessage::Text(payload.to_owned().into()))
        .await
        .expect("send raw frame");

    loop {
        match tokio::time::timeout(Duration::from_secs(5), ws.next()).await {
            Err(_) => {
                panic!(
                    "timed out awaiting error reply or connection close for malformed WebSocket frame"
                );
            }
            Ok(None | Some(Ok(WsMessage::Close(_)) | Err(_))) => return None,
            Ok(Some(Ok(WsMessage::Text(text)))) => {
                let parsed: Value = serde_json::from_str(&text).unwrap_or_else(|e| {
                    panic!("reply to malformed frame is not JSON: {e}: {text}")
                });
                return Some(parsed);
            }
            Ok(Some(Ok(_))) => {}
        }
    }
}

/// Reads the task state out of one streaming frame's `result`, whichever
/// `StreamResponse` variant it carries.
fn frame_state(frame: &Value) -> Option<&str> {
    frame
        .pointer("/result/statusUpdate/status/state")
        .or_else(|| frame.pointer("/result/task/status/state"))
        .or_else(|| frame.pointer("/result/status/state"))
        .and_then(Value::as_str)
}

/// The four terminal `TaskState` values in v1.0 `ProtoJSON` spelling.
fn is_terminal_state(state: &str) -> bool {
    matches!(
        state,
        "TASK_STATE_COMPLETED"
            | "TASK_STATE_FAILED"
            | "TASK_STATE_CANCELED"
            | "TASK_STATE_REJECTED"
    )
}

/// Raw JSON-RPC 2.0 envelope format, `TASK_STATE_*` wire spelling, and
/// multi-turn `contextId` preservation over WebSocket text frames.
#[tokio::test]
async fn ws_wire_jsonrpc_envelope_task_state_and_context_id() {
    let agent = serve(false, true).await;
    let ws_url = agent.url(Binding::WebSocket);

    let req_id = uuid_like();
    let ctx_id = format!("ctx-{}", uuid_like());
    let resp1 = ws_rpc_with_id(
        &ws_url,
        &req_id,
        "SendMessage",
        make_send_params("first turn", Some(&ctx_id)),
        None,
    )
    .await;

    assert_eq!(resp1["jsonrpc"], "2.0", "envelope version: {resp1}");
    assert_eq!(resp1["id"], req_id, "envelope id echo: {resp1}");
    assert!(resp1.get("result").is_some(), "missing result: {resp1}");
    assert!(resp1.get("error").is_none(), "unexpected error: {resp1}");

    let task1 = resp1
        .pointer("/result/task")
        .unwrap_or_else(|| panic!("expected externally tagged task result: {resp1}"));
    assert!(task1["id"].is_string(), "task.id must be string: {task1}");
    let state = task1
        .pointer("/status/state")
        .and_then(Value::as_str)
        .expect("task.status.state must be string");
    assert!(
        VALID_TASK_STATES.contains(&state),
        "invalid v1.0 task state wire value: {state}"
    );
    assert_eq!(
        task1["contextId"].as_str(),
        Some(ctx_id.as_str()),
        "first turn must preserve contextId: {task1}"
    );

    let resp2 = ws_rpc(
        &ws_url,
        "SendMessage",
        make_send_params("second turn", Some(&ctx_id)),
    )
    .await;
    assert_eq!(
        resp2
            .pointer("/result/task/contextId")
            .and_then(Value::as_str),
        Some(ctx_id.as_str()),
        "second turn must keep contextId stable: {resp2}"
    );
}

/// Raw `GetTask`, `ListTasks`, `CancelTask`, and push-notification config CRUD
/// over WebSocket text frames.
#[tokio::test]
async fn ws_wire_task_and_push_config_crud() {
    let agent = serve(false, true).await;
    let ws_url = agent.url(Binding::WebSocket);

    // Create a completed task.
    let created = ws_rpc(&ws_url, "SendMessage", make_send_params("crud task", None)).await;
    let task_id = created
        .pointer("/result/task/id")
        .and_then(Value::as_str)
        .expect("created task id")
        .to_owned();

    // GetTask.
    let fetched = ws_rpc(&ws_url, "GetTask", json!({ "id": task_id })).await;
    assert!(fetched.get("error").is_none(), "GetTask error: {fetched}");
    assert_eq!(
        fetched.pointer("/result/id").and_then(Value::as_str),
        Some(task_id.as_str())
    );
    assert!(fetched.pointer("/result/status/state").is_some());
    assert!(fetched.pointer("/result/contextId").is_some());

    // ListTasks.
    let listed = ws_rpc(&ws_url, "ListTasks", json!({})).await;
    assert!(listed.get("error").is_none(), "ListTasks error: {listed}");
    let tasks = listed
        .pointer("/result/tasks")
        .and_then(Value::as_array)
        .expect("ListTasks result.tasks array");
    assert!(
        tasks
            .iter()
            .any(|t| t.get("id").and_then(Value::as_str) == Some(task_id.as_str())),
        "ListTasks missing created task {task_id}: {listed}"
    );

    // CancelTask on terminal task must return -32002 (TaskNotCancelable).
    let cancel_done = ws_rpc(&ws_url, "CancelTask", json!({ "id": task_id })).await;
    assert_eq!(
        cancel_done.pointer("/error/code").and_then(Value::as_i64),
        Some(-32002),
        "CancelTask on completed task must return -32002: {cancel_done}"
    );

    // CancelTask on an in-flight (HOLD) task transitions it to CANCELED.
    let held_params = json!({
        "message": {
            "role": "ROLE_USER",
            "parts": [{"text": HOLD}],
            "messageId": uuid_like(),
        },
        "configuration": { "returnImmediately": true },
    });
    let held = ws_rpc(&ws_url, "SendMessage", held_params).await;
    let held_id = held
        .pointer("/result/task/id")
        .and_then(Value::as_str)
        .expect("held task id")
        .to_owned();
    let canceled = ws_rpc(&ws_url, "CancelTask", json!({ "id": held_id })).await;
    assert!(
        canceled.get("error").is_none(),
        "CancelTask error: {canceled}"
    );
    assert_eq!(
        canceled
            .pointer("/result/status/state")
            .and_then(Value::as_str),
        Some("TASK_STATE_CANCELED"),
        "CancelTask state: {canceled}"
    );

    // Push-config CRUD.
    let created_cfg = ws_rpc(
        &ws_url,
        "CreateTaskPushNotificationConfig",
        json!({ "taskId": task_id, "url": HOOK }),
    )
    .await;
    assert!(
        created_cfg.get("error").is_none(),
        "CreateTaskPushNotificationConfig error: {created_cfg}"
    );
    let config_id = created_cfg
        .pointer("/result/id")
        .and_then(Value::as_str)
        .expect("push config id")
        .to_owned();

    let got_cfg = ws_rpc(
        &ws_url,
        "GetTaskPushNotificationConfig",
        json!({ "taskId": task_id, "id": config_id }),
    )
    .await;
    assert_eq!(
        got_cfg.pointer("/result/id").and_then(Value::as_str),
        Some(config_id.as_str())
    );
    assert_eq!(
        got_cfg.pointer("/result/url").and_then(Value::as_str),
        Some(HOOK)
    );

    let listed_cfgs = ws_rpc(
        &ws_url,
        "ListTaskPushNotificationConfigs",
        json!({ "taskId": task_id }),
    )
    .await;
    let cfgs = listed_cfgs
        .pointer("/result/configs")
        .and_then(Value::as_array)
        .expect("configs array");
    assert!(
        cfgs.iter()
            .any(|c| c.get("id").and_then(Value::as_str) == Some(config_id.as_str())),
        "ListTaskPushNotificationConfigs missing {config_id}: {listed_cfgs}"
    );

    let deleted_cfg = ws_rpc(
        &ws_url,
        "DeleteTaskPushNotificationConfig",
        json!({ "taskId": task_id, "id": config_id }),
    )
    .await;
    assert!(
        deleted_cfg.get("error").is_none(),
        "DeleteTaskPushNotificationConfig error: {deleted_cfg}"
    );

    let after_delete = ws_rpc(
        &ws_url,
        "GetTaskPushNotificationConfig",
        json!({ "taskId": task_id, "id": config_id }),
    )
    .await;
    assert_eq!(
        after_delete.pointer("/error/code").and_then(Value::as_i64),
        Some(-32001),
        "deleted push config must return TaskNotFound (-32001): {after_delete}"
    );

    // GetExtendedAgentCard over raw WebSocket text frame.
    let ext_card = ws_rpc(&ws_url, "GetExtendedAgentCard", json!({})).await;
    assert!(
        ext_card.get("error").is_none(),
        "GetExtendedAgentCard error: {ext_card}"
    );
    assert!(
        ext_card
            .pointer("/result/name")
            .and_then(Value::as_str)
            .is_some_and(|n| !n.is_empty()),
        "GetExtendedAgentCard must return an AgentCard with non-empty name: {ext_card}"
    );
}

/// Raw `SubscribeToTask` over WebSocket delivers live frames when an in-flight
/// task is canceled and refuses subscription to an already-terminal task.
#[tokio::test]
async fn ws_wire_subscribe_to_task_lifecycle() {
    let agent = serve(false, true).await;
    let ws_url = agent.url(Binding::WebSocket);

    // Subscribing to a completed task must return UnsupportedOperation (-32004).
    let done = ws_rpc(&ws_url, "SendMessage", make_send_params("done", None)).await;
    let done_id = done
        .pointer("/result/task/id")
        .and_then(Value::as_str)
        .expect("done task id")
        .to_owned();
    let sub_done = ws_rpc(&ws_url, "SubscribeToTask", json!({ "id": done_id })).await;
    assert_eq!(
        sub_done.pointer("/error/code").and_then(Value::as_i64),
        Some(-32004),
        "SubscribeToTask on terminal task must return -32004: {sub_done}"
    );

    // Park a task in WORKING, subscribe over raw WebSocket, then cancel it and
    // verify a correlated terminal status frame arrives.
    let held_params = json!({
        "message": {
            "role": "ROLE_USER",
            "parts": [{"text": HOLD}],
            "messageId": uuid_like(),
        },
        "configuration": { "returnImmediately": true },
    });
    let held = ws_rpc(&ws_url, "SendMessage", held_params).await;
    let held_id = held
        .pointer("/result/task/id")
        .and_then(Value::as_str)
        .expect("held task id")
        .to_owned();

    let mut ws = ws_connect_with_headers(&ws_url, Some("1.0"), None)
        .await
        .expect("websocket upgrade");
    let sub_id = uuid_like();
    let sub_frame = json!({
        "jsonrpc": "2.0",
        "id": sub_id,
        "method": "SubscribeToTask",
        "params": { "id": held_id },
    });
    ws.send(WsMessage::Text(sub_frame.to_string().into()))
        .await
        .expect("send SubscribeToTask frame");

    // Cancel from a second connection once subscribed.
    let ws_url_cancel = ws_url.clone();
    let held_id_cancel = held_id.clone();
    let cancel_handle = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        ws_rpc(
            &ws_url_cancel,
            "CancelTask",
            json!({ "id": held_id_cancel }),
        )
        .await
    });

    let mut saw_canceled = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        let Ok(Some(Ok(msg))) = tokio::time::timeout_at(deadline, ws.next()).await else {
            break;
        };
        let WsMessage::Text(text) = msg else {
            continue;
        };
        let v: Value = serde_json::from_str(&text)
            .unwrap_or_else(|e| panic!("SubscribeToTask frame is not JSON: {e}: {text}"));
        assert!(
            v.get("error").is_none(),
            "SubscribeToTask returned error frame: {v}"
        );
        assert_eq!(
            v.get("id").and_then(Value::as_str),
            Some(sub_id.as_str()),
            "SubscribeToTask frame must echo request id: {v}"
        );
        if frame_state(&v) == Some("TASK_STATE_CANCELED") {
            saw_canceled = true;
            break;
        }
    }

    let cancel_resp = cancel_handle.await.expect("cancel task join");
    assert!(
        cancel_resp.get("error").is_none(),
        "CancelTask error during SubscribeToTask: {cancel_resp}"
    );
    assert!(
        saw_canceled,
        "SubscribeToTask over WebSocket did not deliver TASK_STATE_CANCELED"
    );
}

/// Raw `SendStreamingMessage` over WebSocket delivers multiple correlated
/// JSON-RPC frames echoing the request `id` and terminates at a terminal state.
#[tokio::test]
async fn ws_wire_streaming_delivers_correlated_frames_to_terminal_state() {
    let agent = serve(false, true).await;
    let ws_url = agent.url(Binding::WebSocket);

    let mut ws = ws_connect_with_headers(&ws_url, Some("1.0"), None)
        .await
        .expect("websocket upgrade");
    let req_id = uuid_like();
    let body = json!({
        "jsonrpc": "2.0",
        "id": req_id,
        "method": "SendStreamingMessage",
        "params": make_send_params("ws stream check", None),
    });
    ws.send(WsMessage::Text(body.to_string().into()))
        .await
        .expect("send streaming request");

    let mut frames = 0usize;
    let mut saw_terminal = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);

    while tokio::time::Instant::now() < deadline {
        let Ok(Some(Ok(msg))) = tokio::time::timeout_at(deadline, ws.next()).await else {
            break;
        };
        let WsMessage::Text(text) = msg else {
            continue;
        };
        let v: Value = serde_json::from_str(&text)
            .unwrap_or_else(|e| panic!("streaming frame is not JSON: {e}: {text}"));
        assert!(
            v.get("error").is_none(),
            "streaming returned error frame: {v}"
        );
        assert_eq!(
            v.get("id").and_then(Value::as_str),
            Some(req_id.as_str()),
            "streaming frame must echo request id: {v}"
        );
        frames += 1;
        if frame_state(&v).is_some_and(is_terminal_state) {
            saw_terminal = true;
            break;
        }
    }

    assert!(
        frames >= 2,
        "expected multiple streaming frames, got {frames}"
    );
    assert!(
        saw_terminal,
        "websocket streaming produced {frames} frame(s) without reaching a terminal state"
    );
}

/// Unknown method, invalid params, unknown task, invalid `Part` oneof, and
/// syntactically malformed text frames over raw WebSocket frames.
#[tokio::test]
async fn ws_wire_error_handling_and_malformed_frames() {
    let agent = serve(false, true).await;
    let ws_url = agent.url(Binding::WebSocket);

    // Unknown method -> -32601 with code and message.
    let bad_method = ws_rpc(&ws_url, "nonexistent/method", json!({})).await;
    assert_eq!(
        bad_method.pointer("/error/code").and_then(Value::as_i64),
        Some(-32601),
        "unknown method: {bad_method}"
    );
    assert!(
        bad_method
            .pointer("/error/message")
            .and_then(Value::as_str)
            .is_some_and(|m| !m.trim().is_empty()),
        "error message must be non-empty: {bad_method}"
    );

    // Invalid params -> -32602.
    let bad_params = ws_rpc(&ws_url, "SendMessage", json!({ "invalid_field": true })).await;
    assert_eq!(
        bad_params.pointer("/error/code").and_then(Value::as_i64),
        Some(-32602),
        "invalid params: {bad_params}"
    );

    // Unknown task -> -32001 (TaskNotFound).
    let unknown_task = ws_rpc(
        &ws_url,
        "GetTask",
        json!({ "id": "ws-wire-nonexistent-task-id" }),
    )
    .await;
    assert_eq!(
        unknown_task.pointer("/error/code").and_then(Value::as_i64),
        Some(-32001),
        "unknown task: {unknown_task}"
    );

    // Invalid Part oneof (unset or multiple members) -> -32602.
    for (label, part) in [
        ("empty part", json!({})),
        (
            "text and url",
            json!({ "text": "a", "url": "https://example.com/a" }),
        ),
    ] {
        let resp = ws_rpc(
            &ws_url,
            "SendMessage",
            json!({
                "message": {
                    "messageId": uuid_like(),
                    "role": "ROLE_USER",
                    "parts": [part],
                }
            }),
        )
        .await;
        assert_eq!(
            resp.pointer("/error/code").and_then(Value::as_i64),
            Some(-32602),
            "invalid part ({label}): {resp}"
        );
    }

    // Malformed raw JSON text frame must either close the connection or return
    // a JSON-RPC error envelope (-32700) — never a `result`.
    if let Some(resp) = ws_send_raw(&ws_url, "{ this is not valid json ").await {
        assert!(
            resp.get("result").is_none(),
            "malformed WebSocket frame must not yield a result: {resp}"
        );
        assert!(
            resp.get("error").is_some(),
            "malformed WebSocket frame must return an error envelope: {resp}"
        );
        assert_eq!(
            resp.pointer("/error/code").and_then(Value::as_i64),
            Some(-32700),
            "expected JSON-RPC ParseError (-32700): {resp}"
        );
    }
}

/// Raw WebSocket upgrade handshake enforces card-declared bearer auth (401)
/// and `A2A-Version` negotiation before `101 Switching Protocols`.
#[tokio::test]
async fn ws_wire_upgrade_handshake_auth_and_version() {
    let secured = serve(true, true).await;
    let ws_url = secured.url(Binding::WebSocket);

    // Missing or wrong credential refused at HTTP upgrade with 401.
    for bad_token in [None, Some("wrong-token")] {
        let status = ws_connect_with_headers(&ws_url, Some("1.0"), bad_token)
            .await
            .expect_err("unauthenticated WebSocket upgrade must be refused");
        assert_eq!(
            status, 401,
            "WebSocket upgrade with {bad_token:?} must return 401"
        );
    }

    // Valid credential succeeds and answers raw ListTasks.
    let ok = ws_rpc_with_id(&ws_url, &uuid_like(), "ListTasks", json!({}), Some(TOKEN)).await;
    assert!(ok.get("result").is_some(), "credentialed ListTasks: {ok}");
    assert!(ok.get("error").is_none(), "credentialed ListTasks: {ok}");

    // Unsupported or missing A2A-Version refused before 101.
    let open = serve(false, true).await;
    let open_ws = open.url(Binding::WebSocket);
    for bad_ver in [None, Some("0.3"), Some("2.0")] {
        let status = ws_connect_with_headers(&open_ws, bad_ver, None)
            .await
            .expect_err("unsupported A2A-Version on upgrade must be refused");
        assert!(
            (400..500).contains(&status),
            "expected 4xx for A2A-Version={bad_ver:?}, got HTTP {status}"
        );
    }
    // Patch version 1.0.7 is accepted (§3.6).
    let mut ws = ws_connect_with_headers(&open_ws, Some("1.0.7"), None)
        .await
        .expect("A2A-Version 1.0.7 must upgrade");
    let _ = ws.close(None).await;
}

#[test]
fn ws_wire_stream_frame_state_parser_covers_all_v1_variants() {
    assert_eq!(
        frame_state(&json!({"result": {"task": {"status": {"state": "TASK_STATE_SUBMITTED"}}}})),
        Some("TASK_STATE_SUBMITTED")
    );
    assert_eq!(
        frame_state(
            &json!({"result": {"statusUpdate": {"status": {"state": "TASK_STATE_COMPLETED"}}}})
        ),
        Some("TASK_STATE_COMPLETED")
    );
    assert_eq!(
        frame_state(&json!({"result": {"status": {"state": "TASK_STATE_WORKING"}}})),
        Some("TASK_STATE_WORKING")
    );
    assert_eq!(
        frame_state(&json!({"result": {"artifactUpdate": {"artifact": {"artifactId": "a"}}}})),
        None
    );
    assert_eq!(
        frame_state(&json!({"result": {"status": "stream_complete"}})),
        None
    );

    for terminal in [
        "TASK_STATE_COMPLETED",
        "TASK_STATE_FAILED",
        "TASK_STATE_CANCELED",
        "TASK_STATE_REJECTED",
    ] {
        assert!(is_terminal_state(terminal), "{terminal} is terminal");
    }
    for non_terminal in [
        "TASK_STATE_SUBMITTED",
        "TASK_STATE_WORKING",
        "TASK_STATE_INPUT_REQUIRED",
        "TASK_STATE_AUTH_REQUIRED",
        "TASK_STATE_UNSPECIFIED",
        "TASK_STATE_CANCELLED",
    ] {
        assert!(!is_terminal_state(non_terminal), "{non_terminal} is not");
    }
}
