// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! WebSocket: each frame is a call, admitted on its own with the credential
//! the upgrade carried.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use a2a_protocol_server::dispatch::WebSocketDispatcher;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;

use super::{CHALLENGE, Misses, TOKENS, gated, handler_refused_calls};

/// One frame per method whose params cannot be read, as in
/// `jsonrpc_auth_before_params.rs`, then the frames whose params the
/// handler refuses.
fn frames() -> Vec<Value> {
    let malformed = [
        ("SendMessage", json!({"message": "not a message"})),
        ("SendStreamingMessage", json!({"message": 7})),
        ("SubscribeToTask", json!({"id": 7})),
        ("GetTask", json!({"id": 7})),
        ("ListTasks", json!({"pageSize": "ten"})),
        ("CancelTask", json!({})),
        ("CreateTaskPushNotificationConfig", json!({"taskId": []})),
        ("GetTaskPushNotificationConfig", json!({"taskId": 7})),
        ("ListTaskPushNotificationConfigs", json!({"taskId": {}})),
        ("DeleteTaskPushNotificationConfig", json!({"id": false})),
    ]
    .into_iter()
    .map(|(method, params)| json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}));
    malformed
        .chain(handler_refused_calls().into_iter().map(|(call, _)| call))
        .collect()
}

#[tokio::test]
async fn websocket_malformed_frame_is_refused_without_credential() {
    let (handler, checked) = gated();
    let addr = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("serve");
        let addr = listener.local_addr().expect("serve");
        tokio::spawn(
            Arc::new(WebSocketDispatcher::new(handler))
                .serve_with_shutdown(listener, std::future::pending()),
        );
        addr
    };
    let mut misses = Misses::default();
    for token in TOKENS {
        let mut req = format!("ws://{addr}").into_client_request().expect("url");
        let headers = req.headers_mut();
        headers.insert("a2a-version", "1.0".parse().expect("value"));
        if let Some(token) = token {
            let value = format!("Bearer {token}").parse().expect("value");
            headers.insert("authorization", value);
        }
        if token != Some("good") {
            // Standalone WebSocket refuses unauthenticated upgrades before 101 (AUD-P1-36).
            match tokio_tungstenite::connect_async(req).await {
                Err(tokio_tungstenite::tungstenite::Error::Http(resp)) => {
                    misses.check(resp.status() == 401, || {
                        format!("upgrade with {token:?} returned {}", resp.status())
                    });
                    misses.check(
                        resp.headers()
                            .get("www-authenticate")
                            .and_then(|v| v.to_str().ok())
                            == Some(CHALLENGE),
                        || format!("upgrade with {token:?} missing WWW-Authenticate"),
                    );
                }
                other => misses.check(false, || {
                    format!(
                        "upgrade with {token:?} must fail with 401: {:?}",
                        other.map(|_| ())
                    )
                }),
            }
            continue;
        }
        let (mut ws, _) = tokio_tungstenite::connect_async(req)
            .await
            .expect("connect");
        for frame in frames() {
            ws.send(Message::Text(frame.to_string().into()))
                .await
                .expect("send");
            let v: Value = loop {
                if let Message::Text(t) = ws.next().await.expect("open").expect("frame") {
                    break serde_json::from_str(&t).expect("JSON");
                }
            };
            let right = v["error"]["code"] == -32602;
            misses.check(right, || {
                format!(
                    "{} {} with {token:?}: {v}",
                    frame["method"], frame["params"]
                )
            });
        }
    }
    misses.assert_none();
    // 2 refused upgrades + 1 admitted upgrade + frames().len() calls with good token.
    assert_eq!(checked.load(Ordering::SeqCst), 3 + frames().len());

    // Also verify that if a credential expires mid-connection, every malformed
    // frame is still refused with UNAUTHENTICATED before parameter parsing.
    let revoked_checked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let active = Arc::new(std::sync::atomic::AtomicBool::new(true));
    struct RevocableGate {
        checked: Arc<std::sync::atomic::AtomicUsize>,
        active: Arc<std::sync::atomic::AtomicBool>,
    }
    impl a2a_protocol_server::ServerInterceptor for RevocableGate {
        fn before<'a>(
            &'a self,
            ctx: &'a a2a_protocol_server::call_context::CallContext,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = a2a_protocol_types::error::A2aResult<()>>
                    + Send
                    + 'a,
            >,
        > {
            self.checked.fetch_add(1, Ordering::SeqCst);
            let ok = self.active.load(Ordering::SeqCst)
                && ctx.http_headers().get("authorization").map(String::as_str)
                    == Some("Bearer good");
            Box::pin(async move {
                if ok {
                    Ok(())
                } else {
                    Err(a2a_protocol_types::error::A2aError::unauthenticated(
                        "not authenticated",
                        CHALLENGE,
                    ))
                }
            })
        }
        fn after<'a>(
            &'a self,
            _ctx: &'a a2a_protocol_server::call_context::CallContext,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = a2a_protocol_types::error::A2aResult<()>>
                    + Send
                    + 'a,
            >,
        > {
            Box::pin(async { Ok(()) })
        }
        fn authenticates(&self) -> bool {
            true
        }
    }
    let handler2 = Arc::new(
        a2a_protocol_server::RequestHandlerBuilder::new(super::Exec)
            .without_agent_card()
            .with_interceptor(RevocableGate {
                checked: Arc::clone(&revoked_checked),
                active: Arc::clone(&active),
            })
            .build()
            .expect("handler"),
    );
    let addr2 = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("serve");
        let addr = listener.local_addr().expect("serve");
        tokio::spawn(
            Arc::new(WebSocketDispatcher::new(handler2))
                .serve_with_shutdown(listener, std::future::pending()),
        );
        addr
    };
    let mut req = format!("ws://{addr2}").into_client_request().expect("url");
    req.headers_mut()
        .insert("a2a-version", "1.0".parse().expect("value"));
    req.headers_mut()
        .insert("authorization", "Bearer good".parse().expect("value"));
    let (mut ws, _) = tokio_tungstenite::connect_async(req)
        .await
        .expect("connect");
    active.store(false, Ordering::SeqCst);
    let mut misses2 = Misses::default();
    for frame in frames() {
        ws.send(Message::Text(frame.to_string().into()))
            .await
            .expect("send");
        let v: Value = loop {
            if let Message::Text(t) = ws.next().await.expect("open").expect("frame") {
                break serde_json::from_str(&t).expect("JSON");
            }
        };
        let right = v["error"]["code"] == -32600
            && v["error"]["data"].as_array().is_some_and(|d| {
                d.iter().any(|d| {
                    d["domain"] == "a2a-rust.com"
                        && d["reason"] == "UNAUTHENTICATED"
                        && d["metadata"]["www-authenticate"] == CHALLENGE
                })
            });
        misses2.check(right, || {
            format!("revoked {} {}: {v}", frame["method"], frame["params"])
        });
    }
    misses2.assert_none();
    assert_eq!(revoked_checked.load(Ordering::SeqCst), 1 + frames().len());
}
