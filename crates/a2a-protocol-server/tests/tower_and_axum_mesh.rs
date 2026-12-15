// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Integration tests for Tower `Service<http::Request<B>>` dispatchers
//! (`JsonRpcDispatcher`, `RestDispatcher`, `CombinedDispatcher`, `Hsts`,
//! `AdminDispatcher`) and `A2aRouter` JSON-RPC + Combined routing.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::future::poll_fn;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use a2a_protocol_server::auth::BearerTokenAuthInterceptor;
#[cfg(feature = "axum")]
use a2a_protocol_server::dispatch::CorsConfig;
use a2a_protocol_server::dispatch::{
    AdminControlPlane, AdminDispatcher, CombinedDispatcher, DispatchConfig, Hsts,
    JsonRpcDispatcher, RestDispatcher,
};
use a2a_protocol_server::{EventEmitter, RequestHandler, RequestHandlerBuilder, agent_executor};
use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
use bytes::Bytes;
use http_body_util::{BodyExt as _, Full};

struct EchoExec;
agent_executor!(EchoExec, |ctx, queue| async {
    let text = ctx.message.text().unwrap_or("empty");
    let emitter = EventEmitter::new(ctx, queue);
    emitter.complete_with_text(format!("echo:{text}")).await
});

fn test_card() -> AgentCard {
    AgentCard::new(
        "tower-test-agent",
        "1.0.0",
        AgentInterface::jsonrpc("http://localhost:3000"),
    )
    .with_description("Tower service test agent")
    .with_capabilities(AgentCapabilities::none().with_streaming(true))
    .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]))
}

fn test_handler() -> Arc<RequestHandler> {
    Arc::new(
        RequestHandlerBuilder::new(EchoExec)
            .with_agent_card(test_card())
            .build()
            .expect("build handler"),
    )
}

async fn call_service<S, B>(svc: &mut S, req: http::Request<B>) -> S::Response
where
    S: tower_service::Service<http::Request<B>>,
    S::Error: std::fmt::Debug,
{
    poll_fn(|cx| svc.poll_ready(cx))
        .await
        .expect("service ready");
    svc.call(req).await.expect("service call")
}

async fn read_body<B>(body: B) -> Bytes
where
    B: hyper::body::Body,
    B::Error: std::fmt::Debug,
{
    body.collect()
        .await
        .expect("collect response body")
        .to_bytes()
}

fn jsonrpc_send_request(text: &str) -> http::Request<Full<Bytes>> {
    let payload = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "SendMessage",
        "params": {
            "message": {
                "messageId": "m-1",
                "role": "ROLE_USER",
                "parts": [{ "text": text }]
            }
        }
    });
    http::Request::builder()
        .method("POST")
        .uri("/")
        .header("content-type", "application/json")
        .header("a2a-version", "1.0")
        .body(Full::new(Bytes::from(payload.to_string())))
        .unwrap()
}

fn rest_send_request(text: &str) -> http::Request<Full<Bytes>> {
    let payload = serde_json::json!({
        "message": {
            "messageId": "m-rest-1",
            "role": "ROLE_USER",
            "parts": [{ "text": text }]
        }
    });
    http::Request::builder()
        .method("POST")
        .uri("/message:send")
        .header("content-type", "application/json")
        .header("a2a-version", "1.0")
        .body(Full::new(Bytes::from(payload.to_string())))
        .unwrap()
}

/// A custom `Body` that yields a transport error, verifying dispatchers
/// handle arbitrary fallible `B: Body` types cleanly without panicking.
struct FailingBody;

impl hyper::body::Body for FailingBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        Poll::Ready(Some(Err(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "simulated body failure",
        ))))
    }
}

#[tokio::test]
async fn jsonrpc_dispatcher_implements_tower_service_over_generic_body() {
    let mut svc = JsonRpcDispatcher::new(test_handler());

    // 1. In-process SendMessage over Full<Bytes> (no hyper::body::Incoming, no TCP).
    let resp = call_service(&mut svc, jsonrpc_send_request("tower-jsonrpc")).await;
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value =
        serde_json::from_slice(&read_body(resp.into_body()).await).unwrap();
    let reply = body["result"]["task"]["artifacts"][0]["parts"][0]["text"]
        .as_str()
        .expect("task artifact text");
    assert_eq!(reply, "echo:tower-jsonrpc");

    // 2. Agent card discovery and health probe through the same Tower service.
    let card_req = http::Request::builder()
        .method("GET")
        .uri("/.well-known/agent-card.json")
        .body(Full::new(Bytes::new()))
        .unwrap();
    let card_resp = call_service(&mut svc, card_req).await;
    assert_eq!(card_resp.status(), 200);
    let card: serde_json::Value =
        serde_json::from_slice(&read_body(card_resp.into_body()).await).unwrap();
    assert_eq!(card["name"], "tower-test-agent");

    let health_req = http::Request::builder()
        .method("GET")
        .uri("/health")
        .body(Full::new(Bytes::new()))
        .unwrap();
    let health_resp = call_service(&mut svc, health_req).await;
    assert_eq!(health_resp.status(), 200);

    // 3. Fallible custom body error surfaces cleanly as a JSON-RPC error response.
    let fail_req = http::Request::builder()
        .method("POST")
        .uri("/")
        .header("content-type", "application/json")
        .header("a2a-version", "1.0")
        .body(FailingBody)
        .unwrap();
    let fail_resp = call_service(&mut svc, fail_req).await;
    let fail_json: serde_json::Value =
        serde_json::from_slice(&read_body(fail_resp.into_body()).await).unwrap();
    assert!(
        fail_json.get("error").is_some(),
        "failing body must return JSON-RPC error: {fail_json}"
    );
}

#[tokio::test]
async fn rest_dispatcher_implements_tower_service_and_enforces_body_limit() {
    let config = DispatchConfig::default().with_max_request_body_size(256);
    let mut svc = RestDispatcher::with_config(test_handler(), config);

    let resp = call_service(&mut svc, rest_send_request("tower-rest")).await;
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value =
        serde_json::from_slice(&read_body(resp.into_body()).await).unwrap();
    let task_id = body["task"]["id"].as_str().expect("task id");
    assert_eq!(
        body["task"]["artifacts"][0]["parts"][0]["text"].as_str(),
        Some("echo:tower-rest")
    );

    // Follow-up GetTask over the same cloned Tower service.
    let mut cloned = svc.clone();
    let get_req = http::Request::builder()
        .method("GET")
        .uri(format!("/tasks/{task_id}"))
        .header("a2a-version", "1.0")
        .body(Full::new(Bytes::new()))
        .unwrap();
    let get_resp = call_service(&mut cloned, get_req).await;
    assert_eq!(get_resp.status(), 200);
    let task: serde_json::Value =
        serde_json::from_slice(&read_body(get_resp.into_body()).await).unwrap();
    assert_eq!(task["id"], task_id);

    // Oversized body (> 256 bytes) is rejected cleanly.
    let big_resp = call_service(&mut svc, rest_send_request(&"x".repeat(512))).await;
    assert_eq!(big_resp.status(), 413);
}

#[tokio::test]
async fn combined_dispatcher_and_hsts_wrapper_implement_tower_service() {
    let combined = CombinedDispatcher::new(test_handler());
    let mut hsts = Hsts::new(combined, 600, false);

    // JSON-RPC call through Hsts<CombinedDispatcher>.
    let rpc_resp = call_service(&mut hsts, jsonrpc_send_request("via-hsts-rpc")).await;
    assert_eq!(rpc_resp.status(), 200);
    assert_eq!(
        rpc_resp
            .headers()
            .get("strict-transport-security")
            .and_then(|v| v.to_str().ok()),
        Some("max-age=600")
    );

    // REST call through the exact same cloned service.
    let mut cloned = hsts.clone();
    let rest_resp = call_service(&mut cloned, rest_send_request("via-hsts-rest")).await;
    assert_eq!(rest_resp.status(), 200);
    assert_eq!(
        rest_resp
            .headers()
            .get("strict-transport-security")
            .and_then(|v| v.to_str().ok()),
        Some("max-age=600")
    );
}

#[tokio::test]
async fn admin_dispatcher_implements_tower_service_and_fails_closed() {
    let admin = AdminControlPlane::new(
        test_handler(),
        BearerTokenAuthInterceptor::new(["admin-secret"]),
    )
    .expect("build admin control plane");
    let mut svc = AdminDispatcher::new(admin);

    let req = http::Request::builder()
        .method("GET")
        .uri("/admin/v1/halts")
        .body(Full::new(Bytes::new()))
        .unwrap();
    let resp = call_service(&mut svc, req).await;
    // AdminControlPlane without an authenticated caller fails closed (401/403/503).
    assert!(
        resp.status().is_client_error() || resp.status().is_server_error(),
        "unauthenticated admin request must fail closed, got {}",
        resp.status()
    );
}

#[cfg(feature = "axum")]
mod axum_routing_tests {
    use super::*;
    use a2a_protocol_server::A2aRouter;

    fn axum_jsonrpc_send(text: &str) -> http::Request<axum::body::Body> {
        jsonrpc_send_request(text).map(axum::body::Body::new)
    }

    fn axum_rest_send(text: &str) -> http::Request<axum::body::Body> {
        rest_send_request(text).map(axum::body::Body::new)
    }

    #[tokio::test]
    async fn axum_router_jsonrpc_mode_handles_rpc_batch_sse_and_rejects_rest() {
        let mut router = A2aRouter::jsonrpc(test_handler())
            .with_cors(CorsConfig::permissive())
            .into_router();

        // Single JSON-RPC call on POST /.
        let resp = call_service(&mut router, axum_jsonrpc_send("axum-rpc")).await;
        assert_eq!(resp.status(), 200);
        let body: serde_json::Value =
            serde_json::from_slice(&read_body(resp.into_body()).await).unwrap();
        assert_eq!(
            body["result"]["task"]["artifacts"][0]["parts"][0]["text"].as_str(),
            Some("echo:axum-rpc")
        );

        // JSON-RPC batch call on POST /.
        let batch_payload = serde_json::json!([
            {
                "jsonrpc": "2.0",
                "id": "b1",
                "method": "SendMessage",
                "params": {
                    "message": {
                        "messageId": "m-b1",
                        "role": "ROLE_USER",
                        "parts": [{ "text": "one" }]
                    }
                }
            },
            {
                "jsonrpc": "2.0",
                "id": "b2",
                "method": "SendMessage",
                "params": {
                    "message": {
                        "messageId": "m-b2",
                        "role": "ROLE_USER",
                        "parts": [{ "text": "two" }]
                    }
                }
            }
        ]);
        let batch_req = http::Request::builder()
            .method("POST")
            .uri("/")
            .header("content-type", "application/json")
            .header("a2a-version", "1.0")
            .body(axum::body::Body::from(batch_payload.to_string()))
            .unwrap();
        let batch_resp = call_service(&mut router, batch_req).await;
        assert_eq!(batch_resp.status(), 200);
        let batch_json: serde_json::Value =
            serde_json::from_slice(&read_body(batch_resp.into_body()).await).unwrap();
        assert_eq!(batch_json.as_array().map(Vec::len), Some(2));

        // JSON-RPC streaming SSE on POST /.
        let stream_payload = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "SendStreamingMessage",
            "params": {
                "message": {
                    "messageId": "m-s1",
                    "role": "ROLE_USER",
                    "parts": [{ "text": "stream-me" }]
                }
            }
        });
        let stream_req = http::Request::builder()
            .method("POST")
            .uri("/")
            .header("content-type", "application/json")
            .header("a2a-version", "1.0")
            .body(axum::body::Body::from(stream_payload.to_string()))
            .unwrap();
        let stream_resp = call_service(&mut router, stream_req).await;
        assert_eq!(stream_resp.status(), 200);
        assert!(
            stream_resp
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .starts_with("text/event-stream"),
            "SendStreamingMessage must return SSE content-type"
        );
        let sse_text =
            String::from_utf8(read_body(stream_resp.into_body()).await.to_vec()).unwrap();
        assert!(
            sse_text.contains("echo:stream-me"),
            "SSE payload must contain echoed text: {sse_text}"
        );

        // Agent card and health work in JSON-RPC mode.
        let card_resp = call_service(
            &mut router,
            http::Request::builder()
                .method("GET")
                .uri("/.well-known/agent-card.json")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(card_resp.status(), 200);

        // REST path is NOT mounted in JSON-RPC-only mode.
        let rest_resp = call_service(
            &mut router,
            http::Request::builder()
                .method("POST")
                .uri("/message:send")
                .header("content-type", "application/json")
                .header("a2a-version", "1.0")
                .body(axum::body::Body::from("{}"))
                .unwrap(),
        )
        .await;
        assert_eq!(rest_resp.status(), 404);
    }

    #[tokio::test]
    async fn axum_router_custom_jsonrpc_path() {
        assert!(
            A2aRouter::jsonrpc(test_handler())
                .with_jsonrpc_path("no-leading-slash")
                .is_err(),
            "relative JSON-RPC path without leading '/' must be rejected"
        );
        let mut router = A2aRouter::jsonrpc(test_handler())
            .with_jsonrpc_path("/rpc")
            .expect("valid custom jsonrpc path")
            .into_router();

        let payload = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "SendMessage",
            "params": {
                "message": {
                    "messageId": "m-rpc",
                    "role": "ROLE_USER",
                    "parts": [{ "text": "custom-path" }]
                }
            }
        });
        let req = http::Request::builder()
            .method("POST")
            .uri("/rpc")
            .header("content-type", "application/json")
            .header("a2a-version", "1.0")
            .body(axum::body::Body::from(payload.to_string()))
            .unwrap();
        let resp = call_service(&mut router, req).await;
        assert_eq!(resp.status(), 200);
        let body: serde_json::Value =
            serde_json::from_slice(&read_body(resp.into_body()).await).unwrap();
        assert_eq!(
            body["result"]["task"]["artifacts"][0]["parts"][0]["text"].as_str(),
            Some("echo:custom-path")
        );
    }

    #[tokio::test]
    async fn axum_router_combined_mode_serves_both_rest_and_jsonrpc() {
        let mut router = A2aRouter::combined(test_handler()).into_router();

        // 1. Create a task via JSON-RPC on POST /.
        let rpc_resp = call_service(&mut router, axum_jsonrpc_send("from-jsonrpc")).await;
        assert_eq!(rpc_resp.status(), 200);
        let rpc_json: serde_json::Value =
            serde_json::from_slice(&read_body(rpc_resp.into_body()).await).unwrap();
        let task_id = rpc_json["result"]["task"]["id"].as_str().expect("task id");

        // 2. Fetch the exact same task via REST GET /tasks/{id}.
        let get_resp = call_service(
            &mut router,
            http::Request::builder()
                .method("GET")
                .uri(format!("/tasks/{task_id}"))
                .header("a2a-version", "1.0")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(get_resp.status(), 200);
        let task_json: serde_json::Value =
            serde_json::from_slice(&read_body(get_resp.into_body()).await).unwrap();
        assert_eq!(task_json["id"], task_id);

        // 3. Send a message via REST POST /message:send.
        let rest_resp = call_service(&mut router, axum_rest_send("from-rest")).await;
        assert_eq!(rest_resp.status(), 200);
        let rest_json: serde_json::Value =
            serde_json::from_slice(&read_body(rest_resp.into_body()).await).unwrap();
        assert_eq!(
            rest_json["task"]["artifacts"][0]["parts"][0]["text"].as_str(),
            Some("echo:from-rest")
        );
    }

    #[cfg(feature = "websocket")]
    #[tokio::test]
    async fn axum_router_combined_with_websocket_on_root_does_not_collide() {
        use a2a_protocol_server::dispatch::WebSocketDispatcher;

        let handler = test_handler();
        let ws = WebSocketDispatcher::new(Arc::clone(&handler));
        // Previously mounting GET / (WS) + POST / (JSON-RPC) via separate `.merge()`
        // calls would panic in matchit; combining them on one MethodRouter avoids that.
        let mut router = A2aRouter::combined(handler)
            .with_websocket(ws)
            .into_router();

        // POST / still serves JSON-RPC cleanly.
        let rpc_resp = call_service(&mut router, axum_jsonrpc_send("with-ws")).await;
        assert_eq!(rpc_resp.status(), 200);

        // Non-upgrade GET / hits the WebSocket route and returns 426 Upgrade Required.
        let ws_resp = call_service(
            &mut router,
            http::Request::builder()
                .method("GET")
                .uri("/")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(ws_resp.status(), 426);
    }
}
