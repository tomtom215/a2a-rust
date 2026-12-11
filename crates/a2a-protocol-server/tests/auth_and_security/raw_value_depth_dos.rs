// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Regression test for `RUSTSEC-2026-0650` (`serde_json/raw_value` pre-auth
//! stack-overflow DoS via deeply nested `$serde_json::private::RawValue`
//! objects, fixed in `serde_json >= 1.0.157`).
//!
//! `dev-dependencies` (`axum` / `sqlx`) enable `serde_json/raw_value`, so this
//! test exercises the exact live feature combination against JSON-RPC, REST,
//! WebSocket, and Axum dispatchers with a 400-level nested payload.

use std::sync::Arc;

use a2a_protocol_server::agent_executor;
use a2a_protocol_server::builder::RequestHandlerBuilder;
use a2a_protocol_server::dispatch::{JsonRpcDispatcher, RestDispatcher};
use a2a_protocol_server::serve::Server;
use bytes::Bytes;
use http_body_util::{BodyExt, Full};

struct Exec;
agent_executor!(Exec, |_ctx, _q| async { Ok(()) });

/// Builds a 400-level nested `{"$serde_json::private::RawValue": ...}` JSON
/// object, well past `serde_json`'s 128-level recursion limit.
fn nested_raw_value_payload(depth: usize) -> String {
    let mut s = String::with_capacity(depth * 36 + 16);
    for _ in 0..depth {
        s.push_str(r#"{"$serde_json::private::RawValue":"#);
    }
    s.push_str("null");
    for _ in 0..depth {
        s.push('}');
    }
    s
}

fn handler() -> Arc<a2a_protocol_server::RequestHandler> {
    Arc::new(
        RequestHandlerBuilder::new(Exec)
            .without_agent_card()
            .build()
            .expect("handler"),
    )
}

#[tokio::test]
async fn jsonrpc_rejects_400_nested_raw_value_without_crash() {
    let bound = Server::bind("127.0.0.1:0").await.expect("bind");
    let addr = bound.local_addr().expect("addr");
    tokio::spawn(
        bound.serve_with_shutdown(JsonRpcDispatcher::new(handler()), std::future::pending()),
    );

    let payload = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"SendMessage","params":{}}}"#,
        nested_raw_value_payload(400)
    );
    let client = hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new())
        .build_http::<Full<Bytes>>();
    let req = hyper::Request::builder()
        .method("POST")
        .uri(format!("http://{addr}/"))
        .header("content-type", "application/json")
        .header("A2A-Version", "1.0")
        .body(Full::new(Bytes::from(payload)))
        .expect("req");
    let resp = client.request(req).await.expect("response");
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&bytes).expect("JSON error response");
    assert!(v.get("error").is_some(), "expected JSON-RPC error, got {v}");
}

#[tokio::test]
async fn rest_rejects_400_nested_raw_value_without_crash() {
    let bound = Server::bind("127.0.0.1:0").await.expect("bind");
    let addr = bound.local_addr().expect("addr");
    tokio::spawn(bound.serve_with_shutdown(RestDispatcher::new(handler()), std::future::pending()));

    let payload = nested_raw_value_payload(400);
    let client = hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new())
        .build_http::<Full<Bytes>>();
    let req = hyper::Request::builder()
        .method("POST")
        .uri(format!("http://{addr}/message:send"))
        .header("content-type", "application/json")
        .header("A2A-Version", "1.0")
        .body(Full::new(Bytes::from(payload)))
        .expect("req");
    let resp = client.request(req).await.expect("response");
    assert_eq!(resp.status().as_u16(), 400);
}

#[cfg(feature = "axum")]
#[tokio::test]
async fn axum_rejects_400_nested_raw_value_without_crash() {
    use a2a_protocol_server::dispatch::axum_adapter::A2aRouter;

    let router = A2aRouter::new(handler()).into_router();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let payload = nested_raw_value_payload(400);
    let client = hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new())
        .build_http::<Full<Bytes>>();
    let req = hyper::Request::builder()
        .method("POST")
        .uri(format!("http://{addr}/message:send"))
        .header("content-type", "application/json")
        .header("A2A-Version", "1.0")
        .body(Full::new(Bytes::from(payload)))
        .expect("req");
    let resp = client.request(req).await.expect("response");
    assert_eq!(resp.status().as_u16(), 400);
}

#[cfg(feature = "websocket")]
#[tokio::test]
async fn websocket_rejects_400_nested_raw_value_without_crash() {
    use a2a_protocol_server::dispatch::WebSocketDispatcher;
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{Message as WsMessage, client::IntoClientRequest};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let dispatcher = Arc::new(WebSocketDispatcher::new(handler()));
    tokio::spawn(async move {
        let _ = dispatcher
            .serve_with_shutdown(listener, std::future::pending())
            .await;
    });

    let mut req = format!("ws://{addr}/")
        .into_client_request()
        .expect("ws req");
    req.headers_mut()
        .insert("A2A-Version", "1.0".parse().expect("hdr"));
    let (mut ws, _) = tokio_tungstenite::connect_async(req)
        .await
        .expect("ws connect");

    let payload = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"SendMessage","params":{}}}"#,
        nested_raw_value_payload(400)
    );
    ws.send(WsMessage::Text(payload.into()))
        .await
        .expect("ws send");
    let reply = tokio::time::timeout(std::time::Duration::from_secs(5), ws.next())
        .await
        .expect("ws reply timeout")
        .expect("ws stream item")
        .expect("ws frame");
    let text = reply.into_text().expect("text frame");
    let v: serde_json::Value = serde_json::from_str(&text).expect("JSON error");
    assert!(
        v.get("error").is_some(),
        "expected WS JSON-RPC error, got {v}"
    );
}
