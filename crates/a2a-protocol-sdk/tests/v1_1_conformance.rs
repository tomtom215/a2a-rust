// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Cross-binding end-to-end conformance tests for A2A v1.1:
//! - Protocol version negotiation (`A2A-Version: 1.1` opt-in vs default `1.0`)
//!   and gRPC `SendLiveMessage` empty-payload fail-open `StreamError`;
//! - `Task.generation` & `if_generation_match` across JSON-RPC, REST, Axum,
//!   gRPC, and WebSocket with exact wire error fidelity (`-32010` / HTTP `409`
//!   / gRPC `ABORTED` / `"TASK_GENERATION_MISMATCH"` + `ErrorInfo` metadata);
//! - Long-polling (`GetTask.current_generation`) immediate return, event-driven
//!   wakeup, timeout, terminal shortcut, negative/malformed validation, and
//!   `TaskView` / `historyLength` shaping;
//! - `StreamResponse::MessageUpdate` version-gating (`1.1` receives it on
//!   subscriptions, open `SendStreamingMessage`, and push webhooks; `1.0` and
//!   `0.3` never receive it);
//! - `TaskView::Summary` / `TaskView::Full` / unset `view` across blocking &
//!   non-blocking `SendMessage`, `GetTask`, and `ListTasks`, applied BEFORE
//!   content provenance signing;
//! - Client `GenerationTracker` fallback state machine and fail-open decoding
//!   of unknown `TimelineEntry` and `StreamResponse` kinds.

#![cfg(all(
    feature = "grpc",
    feature = "websocket",
    feature = "axum",
    feature = "signing"
))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use a2a_protocol_client::error::ClientError;
use a2a_protocol_client::streaming::{GenerationObservation, GenerationTracker};
use a2a_protocol_client::transport::grpc::GrpcTransportConfig;
use a2a_protocol_client::transport::{GrpcTransport, WebSocketTransport, WebSocketTransportConfig};
use a2a_protocol_client::{A2aClient, ClientBuilder};
use a2a_protocol_extensions::provenance::{ContentSigner, verify_content};
use a2a_protocol_server::dispatch::axum_adapter::A2aRouter;
use a2a_protocol_server::dispatch::{
    DispatchConfig, GrpcConfig, JsonRpcDispatcher, RestDispatcher, WebSocketDispatcher,
};
use a2a_protocol_server::handler::HandlerLimits;
use a2a_protocol_server::push::PushSender;
use a2a_protocol_server::store::{InMemoryTaskStore, TaskStore};
use a2a_protocol_server::{
    EventEmitter, GrpcDispatcher, RequestHandler, RequestHandlerBuilder, Server, agent_executor,
};
use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
use a2a_protocol_types::artifact::{Artifact, ArtifactId};
use a2a_protocol_types::error::{A2aResult, ErrorCode};
use a2a_protocol_types::events::{StreamResponse, TaskArtifactUpdateEvent, TaskStatusUpdateEvent};
use a2a_protocol_types::message::{Message, MessageRole, Part};
use a2a_protocol_types::params::{
    ListTasksParams, MessageSendParams, SendMessageConfiguration, TaskQueryParams,
};
use a2a_protocol_types::proto as apb;
use a2a_protocol_types::push::TaskPushNotificationConfig;
use a2a_protocol_types::responses::SendMessageResponse;
use a2a_protocol_types::signing::{Jwks, SigningKey};
use a2a_protocol_types::task::{Task, TaskState, TaskStatus, TaskView, TimelineEntryContent};
use a2a_protocol_types::{A2A_VERSION_HEADER, ProtocolVersion};
use bytes::Bytes;
use http_body_util::{BodyExt as _, Full};
use hyper::Request;
use hyper_util::client::legacy::Client as HyperClient;
use hyper_util::rt::TokioExecutor;

fn make_card(url: &str, push: bool) -> AgentCard {
    let mut caps = AgentCapabilities::default().with_streaming(true);
    if push {
        caps = caps.with_push_notifications(true);
    }
    let mut card = AgentCard::new("v11-agent", "1.1.0", AgentInterface::new(url, "JSONRPC"))
        .with_description("v1.1 conformance test agent")
        .with_interface(AgentInterface::new(url, "HTTP+JSON"))
        .with_capabilities(caps);
    card.skills =
        vec![AgentSkill::new("conformance", "Conformance", "v1.1 test skill").with_tags(["v1.1"])];
    card
}

async fn emit_status_msg(
    ctx: &a2a_protocol_server::RequestContext,
    queue: &dyn a2a_protocol_server::streaming::EventQueueWriter,
    state: TaskState,
    text: &str,
) -> A2aResult<()> {
    let mut msg = Message::agent_text(uuid::Uuid::new_v4().to_string(), text);
    msg.task_id = Some(ctx.task_id.clone());
    msg.context_id = Some(ctx.context_id.clone());
    queue
        .write(StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
            ctx.task_id.clone(),
            ctx.context_id.clone(),
            TaskStatus::new(state).with_message(msg),
        )))
        .await
}

/// First turn emits working + artifact + `InputRequired` (with a status message);
/// continuation turn emits working + updated artifact + `Completed` (with a status message).
struct TwoTurnExecutor;
agent_executor!(TwoTurnExecutor, |ctx, queue| async {
    let emitter = EventEmitter::new(ctx, queue);
    let text = ctx.message.text().unwrap_or_default().to_owned();
    if text == "complete-now" {
        emitter.status(TaskState::Working).await?;
        emitter
            .artifact(
                "art-done",
                vec![Part::text("result payload")],
                Some(false),
                Some(true),
            )
            .await?;
        emit_status_msg(ctx, queue, TaskState::Completed, "completed immediately").await?;
        return Ok(());
    }
    if text == "slow-complete" {
        emitter.status(TaskState::Working).await?;
        tokio::time::sleep(Duration::from_millis(80)).await;
        emitter
            .artifact(
                "art-slow",
                vec![Part::text("slow payload")],
                Some(false),
                Some(true),
            )
            .await?;
        emit_status_msg(ctx, queue, TaskState::Completed, "slowly completed").await?;
        return Ok(());
    }
    if ctx.stored_task.is_none() {
        emitter.status(TaskState::Working).await?;
        emitter
            .artifact(
                "art-1",
                vec![Part::text("draft chunk")],
                Some(false),
                Some(false),
            )
            .await?;
        emit_status_msg(ctx, queue, TaskState::InputRequired, "please confirm").await?;
        if text == "park-keep-open" {
            tokio::select! {
                () = ctx.continuation_requested().cancelled() => {}
                () = ctx.cancellation_token.cancelled() => {}
            }
        }
    } else {
        emitter.status(TaskState::Working).await?;
        emitter
            .artifact(
                "art-1",
                vec![Part::text("final chunk")],
                Some(true),
                Some(true),
            )
            .await?;
        emit_status_msg(ctx, queue, TaskState::Completed, "confirmed and done").await?;
    }
    Ok(())
});

type DeliveredPushes = Arc<Mutex<Vec<(String, StreamResponse)>>>;

struct RecordingPushSender {
    delivered: DeliveredPushes,
}

impl RecordingPushSender {
    fn new() -> (Self, DeliveredPushes) {
        let delivered = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                delivered: Arc::clone(&delivered),
            },
            delivered,
        )
    }
}

impl PushSender for RecordingPushSender {
    fn send<'a>(
        &'a self,
        url: &'a str,
        event: &'a StreamResponse,
        _config: &'a TaskPushNotificationConfig,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        let delivered = Arc::clone(&self.delivered);
        let url = url.to_owned();
        let event = event.clone();
        Box::pin(async move {
            delivered.lock().unwrap().push((url, event));
            Ok(())
        })
    }

    fn allows_private_urls(&self) -> bool {
        true
    }
}

struct TestCluster {
    jsonrpc: SocketAddr,
    rest: SocketAddr,
    axum: SocketAddr,
    grpc: SocketAddr,
    ws: SocketAddr,
}

impl TestCluster {
    async fn start(handler: Arc<RequestHandler>, versions: Vec<ProtocolVersion>) -> Self {
        let dispatch_cfg = DispatchConfig::default().with_supported_versions(versions.clone());
        let grpc_cfg = GrpcConfig::default().with_supported_versions(versions.clone());
        let ws_versions: Vec<ProtocolVersion> =
            versions.iter().copied().filter(|v| !v.is_v0()).collect();

        let jsonrpc = {
            let bound = Server::bind("127.0.0.1:0").await.unwrap();
            let addr = bound.local_addr().unwrap();
            let d = JsonRpcDispatcher::with_config(Arc::clone(&handler), dispatch_cfg.clone());
            tokio::spawn(bound.serve_with_shutdown(d, std::future::pending()));
            addr
        };
        let rest = {
            let bound = Server::bind("127.0.0.1:0").await.unwrap();
            let addr = bound.local_addr().unwrap();
            let d = RestDispatcher::with_config(Arc::clone(&handler), dispatch_cfg.clone());
            tokio::spawn(bound.serve_with_shutdown(d, std::future::pending()));
            addr
        };
        let axum = {
            let bound = Server::bind("127.0.0.1:0").await.unwrap();
            let addr = bound.local_addr().unwrap();
            let router = A2aRouter::with_config(Arc::clone(&handler), dispatch_cfg);
            tokio::spawn(bound.serve_with_shutdown(router, std::future::pending()));
            addr
        };
        let grpc = {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let d = GrpcDispatcher::new(Arc::clone(&handler), grpc_cfg);
            tokio::spawn(d.serve_with_shutdown(listener, std::future::pending()));
            addr
        };
        let ws = {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let d = Arc::new(
                WebSocketDispatcher::new(Arc::clone(&handler)).with_supported_versions(ws_versions),
            );
            tokio::spawn(d.serve_with_shutdown(listener, std::future::pending()));
            addr
        };

        Self {
            jsonrpc,
            rest,
            axum,
            grpc,
            ws,
        }
    }

    fn jsonrpc_client(&self, version: ProtocolVersion, keys: Option<Jwks>) -> A2aClient {
        let mut b =
            ClientBuilder::new(format!("http://{}", self.jsonrpc)).with_protocol_version(version);
        if let Some(jwks) = keys {
            b = b.with_content_keys(jwks);
        }
        b.build().unwrap()
    }

    fn rest_client(
        &self,
        addr: SocketAddr,
        version: ProtocolVersion,
        keys: Option<Jwks>,
    ) -> A2aClient {
        let mut b = ClientBuilder::new(format!("http://{addr}"))
            .with_protocol_binding("HTTP+JSON")
            .with_protocol_version(version);
        if let Some(jwks) = keys {
            b = b.with_content_keys(jwks);
        }
        b.build().unwrap()
    }

    async fn grpc_client(&self, version: ProtocolVersion, keys: Option<Jwks>) -> A2aClient {
        let cfg = GrpcTransportConfig::default().with_protocol_version(version);
        let transport = GrpcTransport::connect_with_config(format!("http://{}", self.grpc), cfg)
            .await
            .unwrap();
        let mut b = ClientBuilder::new(format!("http://{}", self.grpc))
            .with_custom_transport(transport)
            .with_protocol_version(version);
        if let Some(jwks) = keys {
            b = b.with_content_keys(jwks);
        }
        b.build().unwrap()
    }

    async fn ws_client(&self, version: ProtocolVersion, keys: Option<Jwks>) -> A2aClient {
        let cfg = WebSocketTransportConfig::default().with_protocol_version(version);
        let transport = WebSocketTransport::connect_with_config(format!("ws://{}", self.ws), cfg)
            .await
            .unwrap();
        let mut b = ClientBuilder::new(format!("ws://{}", self.ws))
            .with_custom_transport(transport)
            .with_protocol_version(version);
        if let Some(jwks) = keys {
            b = b.with_content_keys(jwks);
        }
        b.build().unwrap()
    }
}

async fn raw_http(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<String>,
) -> (u16, String) {
    let client = HyperClient::builder(TokioExecutor::new()).build_http::<Full<Bytes>>();
    let mut builder = Request::builder().method(method).uri(url);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = builder
        .body(Full::new(Bytes::from(body.unwrap_or_default())))
        .unwrap();
    let resp = client.request(req).await.unwrap();
    let status = resp.status().as_u16();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

// ── 1. Version negotiation & gRPC SendLiveMessage stub ────────────────────────

#[tokio::test]
async fn v1_1_version_negotiation_and_grpc_send_live_message_stub() {
    let handler = Arc::new(
        RequestHandlerBuilder::new(TwoTurnExecutor)
            .with_agent_card(make_card("http://127.0.0.1:0", false))
            .build()
            .unwrap(),
    );

    // Default server (`[V1_0]`): rejects `A2A-Version: 1.1` across JSON-RPC, REST, Axum, gRPC, WS.
    let default_cluster =
        TestCluster::start(Arc::clone(&handler), vec![ProtocolVersion::V1_0]).await;

    let j11 = default_cluster.jsonrpc_client(ProtocolVersion::V1_1, None);
    let err = j11
        .list_tasks(ListTasksParams::new())
        .await
        .expect_err("default JSON-RPC must reject A2A-Version: 1.1");
    assert!(
        matches!(err, ClientError::Protocol(ref e) if e.code == ErrorCode::VersionNotSupported),
        "expected VersionNotSupported, got {err:?}"
    );

    let r11 = default_cluster.rest_client(default_cluster.rest, ProtocolVersion::V1_1, None);
    let err = r11
        .list_tasks(ListTasksParams::new())
        .await
        .expect_err("default REST must reject A2A-Version: 1.1");
    assert!(
        matches!(err, ClientError::Protocol(ref e) if e.code == ErrorCode::VersionNotSupported),
        "expected VersionNotSupported, got {err:?}"
    );

    let g11 = default_cluster
        .grpc_client(ProtocolVersion::V1_1, None)
        .await;
    let err = g11
        .list_tasks(ListTasksParams::new())
        .await
        .expect_err("default gRPC must reject A2A-Version: 1.1");
    assert!(
        matches!(err, ClientError::Protocol(ref e) if e.code == ErrorCode::VersionNotSupported),
        "expected VersionNotSupported, got {err:?}"
    );

    let ws_err = WebSocketTransport::connect_with_config(
        format!("ws://{}", default_cluster.ws),
        WebSocketTransportConfig::default().with_protocol_version(ProtocolVersion::V1_1),
    )
    .await;
    assert!(
        ws_err.is_err(),
        "default WebSocket must reject A2A-Version: 1.1"
    );

    // Opt-in server (`[V1_0, V1_1]`): accepts BOTH `1.0` and `1.1` on all 5 dispatchers.
    let v11_cluster = TestCluster::start(
        Arc::clone(&handler),
        vec![ProtocolVersion::V1_0, ProtocolVersion::V1_1],
    )
    .await;
    for version in [ProtocolVersion::V1_0, ProtocolVersion::V1_1] {
        v11_cluster
            .jsonrpc_client(version, None)
            .list_tasks(ListTasksParams::new())
            .await
            .unwrap();
        v11_cluster
            .rest_client(v11_cluster.rest, version, None)
            .list_tasks(ListTasksParams::new())
            .await
            .unwrap();
        v11_cluster
            .rest_client(v11_cluster.axum, version, None)
            .list_tasks(ListTasksParams::new())
            .await
            .unwrap();
        v11_cluster
            .grpc_client(version, None)
            .await
            .list_tasks(ListTasksParams::new())
            .await
            .unwrap();
        v11_cluster
            .ws_client(version, None)
            .await
            .list_tasks(ListTasksParams::new())
            .await
            .unwrap();
    }

    // Direct tonic call to `lf.a2a.v1.A2AService/SendLiveMessage` with an empty
    // `StreamRequest` fails open with a caller-only `StreamError`.
    let channel = tonic::transport::Endpoint::from_shared(format!("http://{}", v11_cluster.grpc))
        .unwrap()
        .connect()
        .await
        .unwrap();
    let mut grpc = tonic::client::Grpc::new(channel);
    grpc.ready().await.unwrap();
    let codec = tonic_prost::ProstCodec::<apb::StreamRequest, apb::StreamResponse>::default();
    let req_stream = tokio_stream::iter(vec![apb::StreamRequest::default()]);
    let mut req = tonic::Request::new(req_stream);
    req.metadata_mut()
        .insert("a2a-version", "1.1".parse().unwrap());
    let mut resp_stream = grpc
        .streaming(
            req,
            hyper::http::uri::PathAndQuery::from_static("/lf.a2a.v1.A2AService/SendLiveMessage"),
            codec,
        )
        .await
        .expect("SendLiveMessage should open and fail open on empty payload")
        .into_inner();
    let first = resp_stream
        .message()
        .await
        .expect("stream frame")
        .expect("StreamError item");
    match first.payload {
        Some(apb::stream_response::Payload::Error(se)) => {
            assert_eq!(se.code, "UNSUPPORTED_REQUEST");
        }
        other => panic!("expected caller-only StreamError, got {other:?}"),
    }
}

// ── 2. `if_generation_match` & cross-binding error fidelity ───────────────────

#[tokio::test]
async fn if_generation_match_and_error_fidelity_across_all_bindings() {
    let handler = Arc::new(
        RequestHandlerBuilder::new(TwoTurnExecutor)
            .with_agent_card(make_card("http://127.0.0.1:0", false))
            .build()
            .unwrap(),
    );
    let cluster = TestCluster::start(
        Arc::clone(&handler),
        vec![ProtocolVersion::V1_0, ProtocolVersion::V1_1],
    )
    .await;

    let jrpc = cluster.jsonrpc_client(ProtocolVersion::V1_1, None);
    let rest = cluster.rest_client(cluster.rest, ProtocolVersion::V1_1, None);
    let axum = cluster.rest_client(cluster.axum, ProtocolVersion::V1_1, None);
    let grpc = cluster.grpc_client(ProtocolVersion::V1_1, None).await;
    let ws = cluster.ws_client(ProtocolVersion::V1_1, None).await;

    // 1. New task creation ignores `if_generation_match` (`CORE-MATCH-003`).
    let mut create = MessageSendParams::new(Message::user_text("m-new", "start"));
    create.configuration = Some(SendMessageConfiguration::new().with_if_generation_match(999));
    let task = match jrpc.send_message(create).await.expect("new task succeeds") {
        SendMessageResponse::Task(t) => t,
        other => panic!("expected Task, got {other:?}"),
    };
    assert_eq!(task.status.state, TaskState::InputRequired);
    let current_gen = task.generation_value();
    let wrong_gen = current_gen + 10;

    let make_mismatch_params = |id: &str| {
        let mut msg = Message::user_text(id, "stale continuation");
        msg.task_id = Some(task.id.clone());
        msg.context_id = Some(task.context_id.clone());
        let mut p = MessageSendParams::new(msg);
        p.configuration = Some(SendMessageConfiguration::new().with_if_generation_match(wrong_gen));
        p
    };

    // 2. Typed client mismatch check across ALL 5 bindings (JSON-RPC, REST, Axum, gRPC, WS).
    for (label, client) in [
        ("jsonrpc", &jrpc),
        ("rest", &rest),
        ("axum", &axum),
        ("grpc", &grpc),
        ("ws", &ws),
    ] {
        let err = client
            .send_message(make_mismatch_params(&format!("m-mis-{label}")))
            .await
            .expect_err(&format!("{label} must reject stale if_generation_match"));
        match err {
            ClientError::Protocol(a2a) => {
                assert_eq!(
                    a2a.code,
                    ErrorCode::TaskGenerationMismatch,
                    "{label}: expected -32010, got {a2a:?}"
                );
            }
            other => panic!("{label}: expected ClientError::Protocol, got {other:?}"),
        }
    }

    // 3. Raw wire verification on JSON-RPC: `-32010` + single `ErrorInfo` with metadata.
    let rpc_body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "SendMessage",
        "params": make_mismatch_params("m-raw-rpc"),
    })
    .to_string();
    let (status, body) = raw_http(
        "POST",
        &format!("http://{}", cluster.jsonrpc),
        &[
            ("content-type", "application/json"),
            (A2A_VERSION_HEADER, "1.1"),
        ],
        Some(rpc_body),
    )
    .await;
    assert_eq!(status, 200);
    let val: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(val["error"]["code"], -32010);
    let details = val["error"]["data"]
        .as_array()
        .expect("JSON-RPC error.data array");
    let error_infos: Vec<_> = details
        .iter()
        .filter(|d| d["@type"] == "type.googleapis.com/google.rpc.ErrorInfo")
        .collect();
    assert_eq!(
        error_infos.len(),
        1,
        "must emit exactly one ErrorInfo without duplicates: {details:?}"
    );
    assert_eq!(error_infos[0]["reason"], "TASK_GENERATION_MISMATCH");
    assert_eq!(error_infos[0]["domain"], "a2a-protocol.org");
    assert_eq!(error_infos[0]["metadata"]["taskId"], task.id.0);
    assert_eq!(
        error_infos[0]["metadata"]["expectedGeneration"],
        wrong_gen.to_string()
    );
    assert_eq!(
        error_infos[0]["metadata"]["currentGeneration"],
        current_gen.to_string()
    );

    // 4. Raw wire verification on REST & Axum: HTTP `409 Conflict`, status `"ABORTED"`, single `ErrorInfo`.
    let rest_body = serde_json::to_string(&make_mismatch_params("m-raw-rest")).unwrap();
    for (label, addr) in [("rest", cluster.rest), ("axum", cluster.axum)] {
        let (status, body) = raw_http(
            "POST",
            &format!("http://{addr}/message:send"),
            &[
                ("content-type", "application/json"),
                (A2A_VERSION_HEADER, "1.1"),
            ],
            Some(rest_body.clone()),
        )
        .await;
        assert_eq!(
            status, 409,
            "{label}: expected HTTP 409 Conflict, got {status}: {body}"
        );
        let val: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(val["error"]["status"], "ABORTED", "{label}: {val}");
        let details = val["error"]["details"].as_array().unwrap();
        let error_infos: Vec<_> = details
            .iter()
            .filter(|d| d["@type"] == "type.googleapis.com/google.rpc.ErrorInfo")
            .collect();
        assert_eq!(error_infos.len(), 1, "{label}: {details:?}");
        assert_eq!(error_infos[0]["reason"], "TASK_GENERATION_MISMATCH");
        assert_eq!(
            error_infos[0]["metadata"]["expectedGeneration"],
            wrong_gen.to_string()
        );
        assert_eq!(
            error_infos[0]["metadata"]["currentGeneration"],
            current_gen.to_string()
        );
    }

    // 5. Raw gRPC status check: `tonic::Code::Aborted` + `grpc-status-details-bin`.
    let channel = tonic::transport::Endpoint::from_shared(format!("http://{}", cluster.grpc))
        .unwrap()
        .connect()
        .await
        .unwrap();
    let mut raw_grpc = tonic::client::Grpc::new(channel);
    raw_grpc.ready().await.unwrap();
    let codec =
        tonic_prost::ProstCodec::<apb::SendMessageRequest, apb::SendMessageResponse>::default();
    let mut req = tonic::Request::new(
        apb::SendMessageRequest::try_from(make_mismatch_params("m-raw-grpc")).unwrap(),
    );
    req.metadata_mut()
        .insert("a2a-version", "1.1".parse().unwrap());
    let grpc_status = raw_grpc
        .unary(
            req,
            hyper::http::uri::PathAndQuery::from_static("/lf.a2a.v1.A2AService/SendMessage"),
            codec,
        )
        .await
        .expect_err("gRPC must return ABORTED");
    assert_eq!(grpc_status.code(), tonic::Code::Aborted);
    let details_bytes = grpc_status.details();
    assert!(
        !details_bytes.is_empty(),
        "gRPC ABORTED must include grpc-status-details-bin ErrorInfo"
    );
    let details_lossy = String::from_utf8_lossy(details_bytes);
    assert!(
        details_lossy.contains("TASK_GENERATION_MISMATCH")
            && details_lossy.contains("a2a-protocol.org")
            && details_lossy.contains(&task.id.0),
        "gRPC ErrorInfo details missing expected fields: {details_lossy:?}"
    );

    // 6. Non-empty `artifact_updates` on SendMessage is rejected with `UnsupportedOperation`.
    let mut art_params = MessageSendParams::new(Message::user_text("m-art-upd", "with artifacts"));
    art_params.artifact_updates = Some(vec![TaskArtifactUpdateEvent::new(
        task.id.clone(),
        task.context_id.clone(),
        Artifact::new(
            ArtifactId::new("client-art"),
            vec![Part::text("client artifact")],
        ),
    )]);
    let err = jrpc
        .send_message(art_params)
        .await
        .expect_err("artifact_updates stubbed as unsupported");
    assert!(
        matches!(err, ClientError::Protocol(ref e) if e.code == ErrorCode::UnsupportedOperation),
        "expected UnsupportedOperation, got {err:?}"
    );

    // 7. Matching `if_generation_match` succeeds and advances generation (`CORE-MATCH-002`).
    let mut good_msg = Message::user_text("m-good", "confirm");
    good_msg.task_id = Some(task.id.clone());
    good_msg.context_id = Some(task.context_id.clone());
    let mut good_params = MessageSendParams::new(good_msg);
    good_params.configuration =
        Some(SendMessageConfiguration::new().with_if_generation_match(current_gen));
    let completed = match rest
        .send_message(good_params)
        .await
        .expect("matching gen succeeds")
    {
        SendMessageResponse::Task(t) => t,
        other => panic!("expected Task, got {other:?}"),
    };
    assert_eq!(completed.status.state, TaskState::Completed);
    assert!(completed.generation_value() > current_gen);
}

// ── 3. Long-polling (`GetTask.current_generation`) across bindings ────────────

#[tokio::test]
async fn long_poll_get_task_across_jsonrpc_rest_axum_and_grpc() {
    let handler = Arc::new(
        RequestHandlerBuilder::new(TwoTurnExecutor)
            .with_agent_card(make_card("http://127.0.0.1:0", false))
            .with_handler_limits(
                HandlerLimits::default().with_long_poll_timeout(Duration::from_secs(5)),
            )
            .build()
            .unwrap(),
    );
    let cluster = TestCluster::start(
        Arc::clone(&handler),
        vec![ProtocolVersion::V1_0, ProtocolVersion::V1_1],
    )
    .await;

    let jrpc = cluster.jsonrpc_client(ProtocolVersion::V1_1, None);
    let rest = cluster.rest_client(cluster.rest, ProtocolVersion::V1_1, None);
    let axum = cluster.rest_client(cluster.axum, ProtocolVersion::V1_1, None);
    let grpc = cluster.grpc_client(ProtocolVersion::V1_1, None).await;

    // Create a parked `InputRequired` task (generation G >= 3).
    let parked = match jrpc
        .send_message(MessageSendParams::new(Message::user_text("lp-1", "park")))
        .await
        .unwrap()
    {
        SendMessageResponse::Task(t) => t,
        other => panic!("expected Task, got {other:?}"),
    };
    let g = parked.generation_value();
    assert!(g >= 3);

    // 1. Immediate return when `task.generation > currentGeneration` (for 0 and G-1)
    //    across JSON-RPC, REST, Axum, and gRPC.
    for (label, client) in [
        ("jsonrpc", &jrpc),
        ("rest", &rest),
        ("axum", &axum),
        ("grpc", &grpc),
    ] {
        let start = Instant::now();
        let got = client
            .get_task(TaskQueryParams::new(parked.id.0.clone()).with_current_generation(g - 1))
            .await
            .unwrap_or_else(|e| panic!("{label} immediate get_task failed: {e}"));
        assert_eq!(got.generation_value(), g, "{label}");
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "{label} should return immediately when generation > currentGeneration"
        );
    }

    // 2. Negative `currentGeneration` rejected across all bindings.
    for (label, client) in [("jsonrpc", &jrpc), ("grpc", &grpc)] {
        let err = client
            .get_task(TaskQueryParams::new(parked.id.0.clone()).with_current_generation(-1))
            .await
            .expect_err(&format!("{label} must reject negative currentGeneration"));
        assert!(
            matches!(err, ClientError::Protocol(ref e) if e.code == ErrorCode::InvalidParams),
            "{label}: expected InvalidParams, got {err:?}"
        );
    }
    for (label, client) in [("rest", &rest), ("axum", &axum)] {
        let err = client
            .get_task(TaskQueryParams::new(parked.id.0.clone()).with_current_generation(-1))
            .await
            .expect_err(&format!("{label} must reject negative currentGeneration"));
        assert!(
            matches!(
                err,
                ClientError::UnexpectedStatus { status: 400, ref body, .. }
                    if body.contains("INVALID_PARAMS") && body.contains("currentGeneration")
            ),
            "{label}: expected HTTP 400 INVALID_PARAMS naming currentGeneration, got {err:?}"
        );
    }

    // 3. Malformed REST & Axum query parameters rejected with HTTP 400.
    for (label, addr) in [("rest", cluster.rest), ("axum", cluster.axum)] {
        for qs in [
            "currentGeneration=notanumber",
            "currentGeneration=-5",
            "view=BOGUS_VIEW",
        ] {
            let (status, body) = raw_http(
                "GET",
                &format!("http://{addr}/tasks/{}?{qs}", parked.id.0),
                &[(A2A_VERSION_HEADER, "1.1")],
                None,
            )
            .await;
            assert_eq!(
                status, 400,
                "{label} ?{qs} expected 400, got {status}: {body}"
            );
        }
    }

    // 4. Blocking wakeup via event notification when generation advances past `g`,
    //    honoring `TaskView::Summary` on the woken snapshot!
    let poll_rest = cluster.rest_client(cluster.rest, ProtocolVersion::V1_1, None);
    let poll_id = parked.id.0.clone();
    let poll_start = Instant::now();
    let poll_task = tokio::spawn(async move {
        poll_rest
            .get_task(
                TaskQueryParams::new(poll_id)
                    .with_current_generation(g)
                    .with_view(TaskView::Summary),
            )
            .await
    });

    tokio::time::sleep(Duration::from_millis(60)).await;
    let mut cont = Message::user_text("lp-2", "finish now");
    cont.task_id = Some(parked.id.clone());
    cont.context_id = Some(parked.context_id.clone());
    let _ = jrpc
        .send_message(MessageSendParams::new(cont))
        .await
        .unwrap();

    let woken = poll_task.await.unwrap().expect("long-poll woken");
    assert!(
        poll_start.elapsed() < Duration::from_secs(2),
        "long-poll should wake via notification well before 5s timeout (elapsed={:?})",
        poll_start.elapsed()
    );
    assert!(woken.generation_value() > g);
    assert_eq!(woken.artifacts, None, "Summary view must strip artifacts");
    assert_eq!(woken.history, None, "Summary view must strip history");
    assert_eq!(woken.timeline, None, "Summary view must strip timeline");

    // 5. Terminal task returns immediately even when `currentGeneration >= task.generation`.
    let terminal_gen = jrpc
        .get_task(TaskQueryParams::new(parked.id.0.clone()))
        .await
        .unwrap()
        .generation_value();
    let t_start = Instant::now();
    let got_terminal = grpc
        .get_task(
            TaskQueryParams::new(parked.id.0.clone()).with_current_generation(terminal_gen + 100),
        )
        .await
        .unwrap();
    assert_eq!(got_terminal.status.state, TaskState::Completed);
    assert!(
        t_start.elapsed() < Duration::from_secs(1),
        "terminal task must return immediately on long-poll"
    );

    // 6. Timeout return when no mutation occurs within `long_poll_timeout`.
    let short_handler = Arc::new(
        RequestHandlerBuilder::new(TwoTurnExecutor)
            .with_agent_card(make_card("http://127.0.0.1:0", false))
            .with_handler_limits(
                HandlerLimits::default().with_long_poll_timeout(Duration::from_millis(120)),
            )
            .build()
            .unwrap(),
    );
    let short_cluster = TestCluster::start(
        short_handler,
        vec![ProtocolVersion::V1_0, ProtocolVersion::V1_1],
    )
    .await;
    let sc = short_cluster.jsonrpc_client(ProtocolVersion::V1_1, None);
    let t = match sc
        .send_message(MessageSendParams::new(Message::user_text("lp-to", "park")))
        .await
        .unwrap()
    {
        SendMessageResponse::Task(t) => t,
        other => panic!("{other:?}"),
    };
    let g_to = t.generation_value();
    let to_start = Instant::now();
    let timed_out = sc
        .get_task(TaskQueryParams::new(t.id.0.clone()).with_current_generation(g_to))
        .await
        .unwrap();
    let elapsed = to_start.elapsed();
    assert!(
        elapsed >= Duration::from_millis(100) && elapsed < Duration::from_secs(2),
        "expected ~120ms timeout, elapsed={elapsed:?}"
    );
    assert_eq!(timed_out.generation_value(), g_to);
}

// ── 4. `StreamResponse::MessageUpdate` version-gating (streams + push) ────────

#[tokio::test]
async fn message_update_version_gating_across_streams_and_push() {
    let (push_sender, delivered_pushes) = RecordingPushSender::new();
    let handler = Arc::new(
        RequestHandlerBuilder::new(TwoTurnExecutor)
            .with_agent_card(make_card("http://127.0.0.1:0", true))
            .with_push_sender(push_sender)
            .build()
            .unwrap(),
    );

    #[allow(unused_mut)]
    let mut versions = vec![ProtocolVersion::V1_0, ProtocolVersion::V1_1];
    #[cfg(feature = "compat-v0")]
    versions.push(ProtocolVersion::V0_3);

    let cluster = TestCluster::start(Arc::clone(&handler), versions).await;

    let jrpc_v11 = cluster.jsonrpc_client(ProtocolVersion::V1_1, None);
    let rest_v11 = cluster.rest_client(cluster.rest, ProtocolVersion::V1_1, None);
    let axum_v11 = cluster.rest_client(cluster.axum, ProtocolVersion::V1_1, None);
    let grpc_v11 = cluster.grpc_client(ProtocolVersion::V1_1, None).await;
    let ws_v11 = cluster.ws_client(ProtocolVersion::V1_1, None).await;
    let jrpc_v10 = cluster.jsonrpc_client(ProtocolVersion::V1_0, None);
    #[cfg(feature = "compat-v0")]
    let jrpc_v03 = cluster.jsonrpc_client(ProtocolVersion::V0_3, None);

    // 1. Create a task that parks at `InputRequired`.
    let parked = match jrpc_v11
        .send_message(MessageSendParams::new(Message::user_text(
            "m-park-1",
            "park task",
        )))
        .await
        .expect("park task")
    {
        SendMessageResponse::Task(t) => t,
        other => panic!("expected Task, got {other:?}"),
    };
    assert_eq!(parked.status.state, TaskState::InputRequired);
    let task_id = parked.id.clone();
    let context_id = parked.context_id.clone();

    // Register two push configs: one for v1.1 and one for v1.0.
    let mut cfg_v11 = TaskPushNotificationConfig::new(&task_id.0, "http://127.0.0.1:9/v11-hook");
    cfg_v11.id = Some("hook-v11".to_owned());
    cfg_v11.protocol_version = Some("1.1".to_owned());
    jrpc_v11.create_push_config(cfg_v11).await.unwrap();

    let mut cfg_v10 = TaskPushNotificationConfig::new(&task_id.0, "http://127.0.0.1:9/v10-hook");
    cfg_v10.id = Some("hook-v10".to_owned());
    cfg_v10.protocol_version = Some("1.0".to_owned());
    jrpc_v11.create_push_config(cfg_v10).await.unwrap();

    // Open concurrent subscribers across v1.1 (JSON-RPC, REST, Axum, gRPC, WS),
    // v1.0 (JSON-RPC), and v0.3 (JSON-RPC) on the SAME parked task.
    let mut sub_jrpc_v11 = jrpc_v11.subscribe_to_task(&task_id.0).await.unwrap();
    let mut sub_rest_v11 = rest_v11.subscribe_to_task(&task_id.0).await.unwrap();
    let mut sub_axum_v11 = axum_v11.subscribe_to_task(&task_id.0).await.unwrap();
    let mut sub_grpc_v11 = grpc_v11.subscribe_to_task(&task_id.0).await.unwrap();
    let mut sub_ws_v11 = ws_v11.subscribe_to_task(&task_id.0).await.unwrap();
    let mut sub_v10 = jrpc_v10.subscribe_to_task(&task_id.0).await.unwrap();
    #[cfg(feature = "compat-v0")]
    let mut sub_v03 = jrpc_v03.subscribe_to_task(&task_id.0).await.unwrap();

    // Consume initial snapshot on every subscriber so every stream is live before continuing.
    for (name, stream) in [
        ("jrpc_v11", &mut sub_jrpc_v11),
        ("rest_v11", &mut sub_rest_v11),
        ("axum_v11", &mut sub_axum_v11),
        ("grpc_v11", &mut sub_grpc_v11),
        ("ws_v11", &mut sub_ws_v11),
        ("v10", &mut sub_v10),
    ] {
        let first = stream
            .next()
            .await
            .unwrap_or_else(|| panic!("{name} ended early"))
            .unwrap_or_else(|e| panic!("{name} initial snapshot err: {e}"));
        assert!(
            matches!(first, StreamResponse::Task(_)),
            "{name}: expected initial Task snapshot, got {first:?}"
        );
    }
    #[cfg(feature = "compat-v0")]
    {
        let first = sub_v03.next().await.unwrap().unwrap();
        assert!(matches!(first, StreamResponse::Task(_)));
    }

    // Continue the task over **A2A-Version: 1.0** — verifying that active v1.1
    // subscribers STILL receive `TaskMessageUpdateEvent`, while v1.0 & v0.3
    // subscribers NEVER do!
    let mut cont_msg = Message::user_text("m-cont-user", "here is my confirmation");
    cont_msg.task_id = Some(task_id.clone());
    cont_msg.context_id = Some(context_id.clone());
    let _ = jrpc_v10
        .send_message(MessageSendParams::new(cont_msg))
        .await
        .expect("v1.0 continuation succeeds");

    async fn drain_events(
        label: &str,
        mut stream: a2a_protocol_client::EventStream,
    ) -> Vec<StreamResponse> {
        let mut out = Vec::new();
        while let Ok(Some(item)) = tokio::time::timeout(Duration::from_secs(5), stream.next()).await
        {
            out.push(item.unwrap_or_else(|e| panic!("{label} stream error: {e}")));
        }
        out
    }

    // Verify ALL FIVE v1.1 streams received `MessageUpdate` carrying the user message + gen + timestamp.
    for (label, stream) in [
        ("sub_jrpc_v11", sub_jrpc_v11),
        ("sub_rest_v11", sub_rest_v11),
        ("sub_axum_v11", sub_axum_v11),
        ("sub_grpc_v11", sub_grpc_v11),
        ("sub_ws_v11", sub_ws_v11),
    ] {
        let events = drain_events(label, stream).await;
        let msg_updates: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                StreamResponse::MessageUpdate(u) => Some(u),
                _ => None,
            })
            .collect();
        assert_eq!(
            msg_updates.len(),
            1,
            "{label}: expected exactly 1 TaskMessageUpdateEvent, got {events:?}"
        );
        let u = msg_updates[0];
        assert_eq!(u.task_id, task_id);
        assert_eq!(u.context_id, context_id);
        assert_eq!(u.message.role, MessageRole::User);
        assert_eq!(u.message.text(), Some("here is my confirmation"));
        assert!(u.generation.unwrap_or(0) > 0, "{label}: missing generation");
        assert!(
            u.timestamp.as_deref().is_some_and(|t| !t.is_empty()),
            "{label}: missing timestamp"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                StreamResponse::StatusUpdate(su) if su.status.state == TaskState::Completed
            )),
            "{label}: stream must also deliver Completed"
        );
        // Verify STREAM-TS-003: every TaskStatusUpdateEvent has `timestamp == status.timestamp`.
        for e in &events {
            if let StreamResponse::StatusUpdate(su) = e {
                assert!(
                    su.timestamp.is_some(),
                    "{label}: StatusUpdate missing timestamp"
                );
                assert_eq!(
                    su.timestamp, su.status.timestamp,
                    "{label}: TaskStatusUpdateEvent.timestamp must equal status.timestamp"
                );
            }
        }
    }

    // Verify v1.0 stream NEVER received `MessageUpdate` and still completed cleanly.
    let v10_events = drain_events("sub_v10", sub_v10).await;
    assert!(
        !v10_events
            .iter()
            .any(|e| matches!(e, StreamResponse::MessageUpdate(_))),
        "v1.0 subscriber must NEVER receive MessageUpdate: {v10_events:?}"
    );
    assert!(v10_events.iter().any(|e| matches!(
        e,
        StreamResponse::StatusUpdate(su) if su.status.state == TaskState::Completed
    )));

    // Verify compat-v0 (0.3) stream NEVER received `MessageUpdate` and completed cleanly.
    #[cfg(feature = "compat-v0")]
    {
        let v03_events = drain_events("sub_v03", sub_v03).await;
        assert!(
            !v03_events
                .iter()
                .any(|e| matches!(e, StreamResponse::MessageUpdate(_))),
            "v0.3 subscriber must NEVER receive MessageUpdate: {v03_events:?}"
        );
        assert!(v03_events.iter().any(|e| matches!(
            e,
            StreamResponse::StatusUpdate(su) if su.status.state == TaskState::Completed
        )));
    }

    // Give background push lanes a moment to settle and verify v1.1 vs v1.0 push gating.
    tokio::time::sleep(Duration::from_millis(120)).await;
    let pushes = delivered_pushes.lock().unwrap().clone();
    let v11_push_msg_updates = pushes
        .iter()
        .filter(|(url, ev)| {
            url.ends_with("/v11-hook") && matches!(ev, StreamResponse::MessageUpdate(_))
        })
        .count();
    let v10_push_msg_updates = pushes
        .iter()
        .filter(|(url, ev)| {
            url.ends_with("/v10-hook") && matches!(ev, StreamResponse::MessageUpdate(_))
        })
        .count();
    assert_eq!(
        v11_push_msg_updates, 1,
        "v1.1 push webhook must receive TaskMessageUpdateEvent; pushes={pushes:?}"
    );
    assert_eq!(
        v10_push_msg_updates, 0,
        "v1.0 push webhook must NEVER receive TaskMessageUpdateEvent; pushes={pushes:?}"
    );
}

// ── 5. `TaskView` (`Summary` / `Full` / unset) BEFORE content signing ─────────

#[tokio::test]
async fn task_view_summary_and_full_across_send_get_list_before_content_signing() {
    let signing_key = SigningKey::generate_ed25519().unwrap();
    let jwks = Jwks::new(vec![signing_key.to_public_jwk(Some("v11-prov-key"))]);
    let signer = ContentSigner::from_signing_key("v11-prov-key", signing_key);

    let store: Arc<dyn TaskStore> = Arc::new(InMemoryTaskStore::new());
    let handler = Arc::new(
        RequestHandlerBuilder::new(TwoTurnExecutor)
            .with_agent_card(make_card("http://127.0.0.1:0", false))
            .with_task_store_arc(store)
            .with_content_signer(signer)
            .build()
            .unwrap(),
    );
    let cluster = TestCluster::start(
        Arc::clone(&handler),
        vec![ProtocolVersion::V1_0, ProtocolVersion::V1_1],
    )
    .await;

    let jrpc = cluster.jsonrpc_client(ProtocolVersion::V1_1, Some(jwks.clone()));
    let rest = cluster.rest_client(cluster.rest, ProtocolVersion::V1_1, Some(jwks.clone()));
    let axum = cluster.rest_client(cluster.axum, ProtocolVersion::V1_1, Some(jwks.clone()));
    let grpc = cluster
        .grpc_client(ProtocolVersion::V1_1, Some(jwks.clone()))
        .await;

    // 1. Blocking `SendMessage` with `TaskView::Summary` (`CORE-VIEW-001`, upstream PR #2640):
    //    strips artifacts, history, timeline BEFORE signing; client verifies status message signature!
    let mut blocking_params =
        MessageSendParams::new(Message::user_text("tv-block", "complete-now"));
    blocking_params.configuration = Some(
        SendMessageConfiguration::new()
            .with_history_length(10)
            .with_task_view(TaskView::Summary),
    );
    let blocking_task = match jrpc
        .send_message(blocking_params)
        .await
        .expect("blocking SendMessage with Summary + signing verification")
    {
        SendMessageResponse::Task(t) => t,
        other => panic!("expected Task, got {other:?}"),
    };
    assert_eq!(blocking_task.status.state, TaskState::Completed);
    assert_eq!(
        blocking_task.artifacts, None,
        "Summary must strip artifacts"
    );
    assert_eq!(blocking_task.history, None, "Summary must strip history");
    assert_eq!(blocking_task.timeline, None, "Summary must strip timeline");
    let status_msg = blocking_task
        .status
        .message
        .as_ref()
        .expect("signed status message");
    verify_content(status_msg, &jwks).expect("status message signature must verify");

    // 2. Non-blocking (`return_immediately = true`) `SendMessage` with `TaskView::Summary`:
    let mut non_blocking_params =
        MessageSendParams::new(Message::user_text("tv-nb", "slow-complete"));
    non_blocking_params.configuration = Some(
        SendMessageConfiguration::new()
            .with_return_immediately(true)
            .with_history_length(10)
            .with_task_view(TaskView::Summary),
    );
    let nb_task = match rest
        .send_message(non_blocking_params)
        .await
        .expect("non-blocking SendMessage with Summary")
    {
        SendMessageResponse::Task(t) => t,
        other => panic!("expected Task, got {other:?}"),
    };
    assert_eq!(nb_task.artifacts, None);
    assert_eq!(nb_task.history, None);
    assert_eq!(nb_task.timeline, None);
    // Wait briefly so slow-complete finishes and has artifacts + timeline stored.
    tokio::time::sleep(Duration::from_millis(200)).await;

    // 3. `GetTask` with `TaskView::Summary` vs `TaskView::Full` across JSON-RPC, REST, Axum, gRPC.
    for (label, client) in [
        ("jsonrpc", &jrpc),
        ("rest", &rest),
        ("axum", &axum),
        ("grpc", &grpc),
    ] {
        let summary = client
            .get_task(TaskQueryParams::new(blocking_task.id.0.clone()).with_view(TaskView::Summary))
            .await
            .unwrap_or_else(|e| panic!("{label} GetTask Summary failed: {e}"));
        assert_eq!(summary.artifacts, None, "{label} Summary artifacts");
        assert_eq!(summary.history, None, "{label} Summary history");
        assert_eq!(summary.timeline, None, "{label} Summary timeline");
        verify_content(summary.status.message.as_ref().unwrap(), &jwks)
            .expect("GetTask Summary signature must verify");

        let full = client
            .get_task(TaskQueryParams::new(blocking_task.id.0.clone()).with_view(TaskView::Full))
            .await
            .unwrap_or_else(|e| panic!("{label} GetTask Full failed: {e}"));
        assert!(
            full.artifacts.as_ref().is_some_and(|a| !a.is_empty()),
            "{label} Full must include artifacts"
        );
        assert!(
            full.timeline.as_ref().is_some_and(|t| !t.is_empty()),
            "{label} Full must include timeline"
        );
    }

    // 4. `ListTasks`:
    //    - `TaskView::Summary`: strips artifacts, history, timeline (verified across REST `?view=TASK_VIEW_SUMMARY` & gRPC)
    //    - `TaskView::Full` + `includeArtifacts=false`: ignores `includeArtifacts`, includes artifacts + timeline
    //    - Unset `view` + `includeArtifacts=false`: omits `timeline` and `artifacts`
    //    - Unset `view` + `includeArtifacts=true`: omits `timeline`, includes `artifacts`
    for (label, client) in [
        ("jsonrpc", &jrpc),
        ("rest", &rest),
        ("axum", &axum),
        ("grpc", &grpc),
    ] {
        let list_summary = client
            .list_tasks(ListTasksParams::new().with_view(TaskView::Summary))
            .await
            .unwrap_or_else(|e| panic!("{label} ListTasks Summary failed: {e}"));
        assert!(!list_summary.tasks.is_empty());
        for t in &list_summary.tasks {
            assert_eq!(t.artifacts, None, "{label} List Summary artifacts");
            assert_eq!(t.history, None, "{label} List Summary history");
            assert_eq!(t.timeline, None, "{label} List Summary timeline");
        }

        let list_full = client
            .list_tasks(
                ListTasksParams::new()
                    .with_view(TaskView::Full)
                    .with_include_artifacts(false),
            )
            .await
            .unwrap_or_else(|e| panic!("{label} ListTasks Full failed: {e}"));
        let found = list_full
            .tasks
            .iter()
            .find(|t| t.id == blocking_task.id)
            .expect("blocking task in list");
        assert!(
            found.artifacts.as_ref().is_some_and(|a| !a.is_empty()),
            "{label} ListTasks Full must ignore includeArtifacts=false"
        );
        assert!(
            found.timeline.as_ref().is_some_and(|tl| !tl.is_empty()),
            "{label} ListTasks Full must include timeline"
        );

        let list_unset_no_art = client
            .list_tasks(ListTasksParams::new().with_include_artifacts(false))
            .await
            .unwrap();
        let found_unset = list_unset_no_art
            .tasks
            .iter()
            .find(|t| t.id == blocking_task.id)
            .unwrap();
        assert_eq!(
            found_unset.timeline, None,
            "{label} unset view omits timeline"
        );
        assert_eq!(
            found_unset.artifacts, None,
            "{label} unset view + includeArtifacts=false omits artifacts"
        );

        let list_unset_with_art = client
            .list_tasks(ListTasksParams::new().with_include_artifacts(true))
            .await
            .unwrap();
        let found_with_art = list_unset_with_art
            .tasks
            .iter()
            .find(|t| t.id == blocking_task.id)
            .unwrap();
        assert_eq!(
            found_with_art.timeline, None,
            "{label} unset view still omits timeline"
        );
        assert!(
            found_with_art
                .artifacts
                .as_ref()
                .is_some_and(|a| !a.is_empty()),
            "{label} unset view + includeArtifacts=true includes artifacts"
        );
    }
}

// ── 6. Client `GenerationTracker` & fail-open unknown `TimelineEntry` ─────────

#[tokio::test]
async fn client_generation_tracker_and_fail_open_unknown_timeline_entry() {
    // 1. Fail-open decoding of a `Task` containing an unknown future `TimelineEntry`
    //    variant preserves `generation` accounting without reporting a gap!
    let raw_task = serde_json::json!({
        "id": "t-future",
        "contextId": "ctx-future",
        "status": {
            "state": "TASK_STATE_COMPLETED",
            "timestamp": "2026-04-01T00:00:04Z"
        },
        "generation": "4",
        "createdAt": "2026-04-01T00:00:01Z",
        "updatedAt": "2026-04-01T00:00:04Z",
        "timeline": [
            {
                "message": {
                    "messageId": "m-1",
                    "role": "ROLE_USER",
                    "parts": [{"text": "hello"}]
                },
                "generation": "1",
                "timestamp": "2026-04-01T00:00:01Z"
            },
            {
                "status": {
                    "state": "TASK_STATE_WORKING",
                    "timestamp": "2026-04-01T00:00:02Z"
                },
                "generation": "2",
                "timestamp": "2026-04-01T00:00:02Z"
            },
            {
                "futureExtensionEntry": {
                    "customField": "ignored-by-v1-1-client"
                },
                "generation": "3",
                "timestamp": "2026-04-01T00:00:03Z"
            },
            {
                "status": {
                    "state": "TASK_STATE_COMPLETED",
                    "timestamp": "2026-04-01T00:00:04Z"
                },
                "generation": "4",
                "timestamp": "2026-04-01T00:00:04Z"
            }
        ]
    });
    let task: Task = serde_json::from_value(raw_task).expect("fail-open Task decode");
    let timeline = task.timeline.as_ref().expect("timeline decoded");
    assert_eq!(timeline.len(), 4);
    assert!(matches!(
        timeline[0].entry,
        Some(TimelineEntryContent::Message(_))
    ));
    assert!(matches!(
        timeline[1].entry,
        Some(TimelineEntryContent::Status(_))
    ));
    assert!(
        timeline[2].entry.is_none(),
        "unknown TimelineEntry kind must decode fail-open as None"
    );
    assert_eq!(timeline[2].generation, Some(3));
    assert!(matches!(
        timeline[3].entry,
        Some(TimelineEntryContent::Status(_))
    ));

    let mut tracker = GenerationTracker::new();
    let observations = tracker.observe_timeline(timeline);
    assert_eq!(
        observations,
        vec![
            GenerationObservation::Initial(1),
            GenerationObservation::Contiguous(2),
            GenerationObservation::Contiguous(3),
            GenerationObservation::Contiguous(4),
        ],
        "unknown timeline entry at gen 3 must advance without creating a gap"
    );
    assert!(tracker.is_supported());
    assert_eq!(tracker.last_seen(), Some(4));

    // 2. End-to-end live v1.1 stream events feed cleanly into `GenerationTracker`,
    //    then simulated non-generation (0) and duplicate-generation events trigger
    //    sticky fallback per spec §3.2.7.
    let handler = Arc::new(
        RequestHandlerBuilder::new(TwoTurnExecutor)
            .with_agent_card(make_card("http://127.0.0.1:0", false))
            .build()
            .unwrap(),
    );
    let cluster =
        TestCluster::start(handler, vec![ProtocolVersion::V1_0, ProtocolVersion::V1_1]).await;
    let client = ClientBuilder::new(format!("http://{}", cluster.jsonrpc))
        .with_protocol_version(ProtocolVersion::V1_1)
        .build()
        .unwrap();

    let mut stream = client
        .stream_message(MessageSendParams::new(Message::user_text(
            "gen-track-1",
            "complete-now",
        )))
        .await
        .unwrap();

    let mut live_tracker = GenerationTracker::new();
    let mut saw_events = 0_usize;
    while let Some(ev) = stream.next().await {
        let ev = ev.unwrap();
        let obs = live_tracker.observe_event(&ev);
        assert!(
            matches!(
                obs,
                Some(GenerationObservation::Initial(_) | GenerationObservation::Contiguous(_))
            ),
            "live v1.1 stream event must advance contiguously: {obs:?} for {ev:?}"
        );
        saw_events += 1;
    }
    assert!(
        saw_events >= 4,
        "expected Task + Working + Artifact + Completed"
    );
    assert!(live_tracker.is_supported());

    // Duplicate event generation triggers sticky fallback.
    let last = live_tracker.last_seen().unwrap();
    let dup = StreamResponse::StatusUpdate(
        a2a_protocol_types::events::TaskStatusUpdateEvent::new(
            "t",
            "c",
            a2a_protocol_types::task::TaskStatus::new(TaskState::Working),
        )
        .with_generation(last),
    );
    assert_eq!(
        live_tracker.observe_event(&dup),
        Some(GenerationObservation::Unsupported)
    );
    assert!(!live_tracker.is_supported());
    // Sticky: even a later valid higher generation stays in Unsupported.
    let later = StreamResponse::StatusUpdate(
        a2a_protocol_types::events::TaskStatusUpdateEvent::new(
            "t",
            "c",
            a2a_protocol_types::task::TaskStatus::new(TaskState::Completed),
        )
        .with_generation(last + 1),
    );
    assert_eq!(
        live_tracker.observe_event(&later),
        Some(GenerationObservation::Unsupported)
    );

    // Zero generation from a non-generation server enters sticky fallback immediately.
    let mut zero_tracker = GenerationTracker::new();
    let zero_ev = StreamResponse::StatusUpdate(
        a2a_protocol_types::events::TaskStatusUpdateEvent::new(
            "t",
            "c",
            a2a_protocol_types::task::TaskStatus::new(TaskState::Working),
        )
        .with_generation(0),
    );
    assert_eq!(
        zero_tracker.observe_event(&zero_ev),
        Some(GenerationObservation::Unsupported)
    );
    assert!(!zero_tracker.is_supported());
}

// ── 7. Boundary/overflow wire inputs, REST push protocolVersion, & v1.0->v1.1 ─

#[tokio::test]
async fn boundary_values_quoted_int64_rest_push_version_and_v10_to_v11_subscribe() {
    let (push_sender, delivered_pushes) = RecordingPushSender::new();
    let handler = Arc::new(
        RequestHandlerBuilder::new(TwoTurnExecutor)
            .with_agent_card(make_card("http://127.0.0.1:0", true))
            .with_push_sender(push_sender)
            .with_handler_limits(
                HandlerLimits::default().with_long_poll_timeout(Duration::from_millis(120)),
            )
            .build()
            .unwrap(),
    );
    let cluster = TestCluster::start(
        Arc::clone(&handler),
        vec![ProtocolVersion::V1_0, ProtocolVersion::V1_1],
    )
    .await;

    // 1. JSON-RPC boundary & quoted int64 string inputs:
    //    - `ifGenerationMatch: "9223372036854775807"` (`i64::MAX` as quoted ProtoJSON string)
    //      MUST be ignored on new task creation.
    //    - `ifGenerationMatch: "-1"` MUST also be ignored on new task creation.
    let (code, body) = raw_http(
        "POST",
        &format!("http://{}/", cluster.jsonrpc),
        &[
            ("content-type", "application/json"),
            (A2A_VERSION_HEADER, "1.1"),
        ],
        Some(
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 100,
                "method": "SendMessage",
                "params": {
                    "message": {
                        "messageId": "bnd-m1",
                        "role": "ROLE_USER",
                        "parts": [{"text": "start boundary"}]
                    },
                    "configuration": {
                        "ifGenerationMatch": "9223372036854775807",
                        "taskView": "TASK_VIEW_UNSPECIFIED"
                    }
                }
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(code, 200, "i64::MAX quoted string on create: {body}");
    let created_json: serde_json::Value = serde_json::from_str(&body).unwrap();
    let task_id = created_json["result"]["task"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let context_id = created_json["result"]["task"]["contextId"]
        .as_str()
        .unwrap()
        .to_owned();
    let cur_gen: i64 = created_json["result"]["task"]["generation"]
        .as_str()
        .expect("ProtoJSON int64 generation must serialize as a canonical decimal string")
        .parse()
        .unwrap();
    assert!(cur_gen >= 3);
    assert!(
        created_json["result"]["task"]["artifacts"]
            .as_array()
            .is_some_and(|a| !a.is_empty()),
        "TASK_VIEW_UNSPECIFIED on SendMessage must behave as full view"
    );

    // 2. Quoted int64 strings for `ifGenerationMatch` = "0", "-1", and `i64::MAX` on continuation
    //    MUST all fail with `-32010` (`TaskGenerationMismatch`).
    for bad_gen in [
        serde_json::json!(0),
        serde_json::json!(-1),
        serde_json::json!("9223372036854775807"),
    ] {
        let (_, resp_body) = raw_http(
            "POST",
            &format!("http://{}/", cluster.jsonrpc),
            &[
                ("content-type", "application/json"),
                (A2A_VERSION_HEADER, "1.1"),
            ],
            Some(
                serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 101,
                    "method": "SendMessage",
                    "params": {
                        "message": {
                            "messageId": format!("bnd-bad-{bad_gen}"),
                            "role": "ROLE_USER",
                            "taskId": task_id,
                            "contextId": context_id,
                            "parts": [{"text": "stale"}]
                        },
                        "configuration": {
                            "ifGenerationMatch": bad_gen
                        }
                    }
                })
                .to_string(),
            ),
        )
        .await;
        let v: serde_json::Value = serde_json::from_str(&resp_body).unwrap();
        assert_eq!(
            v["error"]["code"].as_i64(),
            Some(-32010),
            "ifGenerationMatch={bad_gen} must return -32010: {resp_body}"
        );
    }

    // 3. `GetTask` boundary values across JSON-RPC, REST, and gRPC:
    //    - `currentGeneration = 0` (quoted `"0"` in JSON-RPC, `?currentGeneration=0` in REST) -> immediate return.
    //    - `currentGeneration = i64::MAX` -> waits up to `long_poll_timeout` (120ms) and returns current snapshot.
    //    - `currentGeneration = i64::MIN` -> rejected with InvalidParams (`-32602` / HTTP `400`).
    //    - `view = TASK_VIEW_UNSPECIFIED` -> full view on GetTask, compat (no timeline) on ListTasks.
    let (_, rpc_zero) = raw_http(
        "POST",
        &format!("http://{}/", cluster.jsonrpc),
        &[
            ("content-type", "application/json"),
            (A2A_VERSION_HEADER, "1.1"),
        ],
        Some(
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 102,
                "method": "GetTask",
                "params": {
                    "id": task_id,
                    "currentGeneration": "0",
                    "view": "TASK_VIEW_UNSPECIFIED"
                }
            })
            .to_string(),
        ),
    )
    .await;
    let rpc_zero_v: serde_json::Value = serde_json::from_str(&rpc_zero).unwrap();
    assert_eq!(
        rpc_zero_v["result"]["generation"].as_str(),
        Some(cur_gen.to_string().as_str())
    );
    assert!(
        rpc_zero_v["result"]["artifacts"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
    );

    let (_, rpc_min) = raw_http(
        "POST",
        &format!("http://{}/", cluster.jsonrpc),
        &[
            ("content-type", "application/json"),
            (A2A_VERSION_HEADER, "1.1"),
        ],
        Some(
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 103,
                "method": "GetTask",
                "params": {
                    "id": task_id,
                    "currentGeneration": i64::MIN.to_string()
                }
            })
            .to_string(),
        ),
    )
    .await;
    let rpc_min_v: serde_json::Value = serde_json::from_str(&rpc_min).unwrap();
    assert_eq!(rpc_min_v["error"]["code"].as_i64(), Some(-32602));

    let rest_client = cluster.rest_client(cluster.rest, ProtocolVersion::V1_1, None);
    let t_max_start = Instant::now();
    let max_polled = rest_client
        .get_task(
            TaskQueryParams::new(task_id.clone())
                .with_current_generation(i64::MAX)
                .with_view(TaskView::Unspecified),
        )
        .await
        .expect("currentGeneration = i64::MAX must time out cleanly and return current task");
    assert!(t_max_start.elapsed() >= Duration::from_millis(80));
    assert_eq!(max_polled.generation, Some(cur_gen));
    assert!(max_polled.artifacts.as_ref().is_some_and(|a| !a.is_empty()));

    let grpc_client = cluster.grpc_client(ProtocolVersion::V1_1, None).await;
    let grpc_list_unspec = grpc_client
        .list_tasks(
            ListTasksParams::new()
                .with_context_id(context_id.clone())
                .with_view(TaskView::Unspecified),
        )
        .await
        .expect("gRPC ListTasks with TASK_VIEW_UNSPECIFIED");
    assert!(
        grpc_list_unspec
            .tasks
            .iter()
            .all(|t| t.timeline.is_none() && t.artifacts.is_none()),
        "ListTasks with TASK_VIEW_UNSPECIFIED must preserve compat mode (no timeline, no artifacts)"
    );

    // 4. REST `CreateTaskPushNotificationConfig` MUST transmit `protocolVersion: "1.1"`
    //    so the registered webhook actually receives `TaskMessageUpdateEvent`!
    let mut cfg = TaskPushNotificationConfig::for_url("http://127.0.0.1:9/rest-v11-hook")
        .with_protocol_version("1.1");
    cfg.task_id = Some(task_id.clone());
    let created_cfg = rest_client
        .create_push_config(cfg)
        .await
        .expect("REST create push config with protocol_version 1.1");
    assert_eq!(
        created_cfg.protocol_version.as_deref(),
        Some("1.1"),
        "RestTransport must preserve protocolVersion on CreateTaskPushNotificationConfig"
    );

    // 5. Subscribe via REST v1.1 BEFORE sending a pure-v1.0 continuation so the
    //    subscription deterministically stays open across the turn boundary,
    //    observes coherent Task snapshot + strictly increasing events through
    //    completion, AND verifies the REST-registered v1.1 webhook receives
    //    `TaskMessageUpdateEvent`!
    let mut sub = rest_client
        .subscribe_to_task(task_id.clone())
        .await
        .expect("REST v1.1 subscribe on parked task");
    let first_ev = sub
        .next()
        .await
        .expect("opening snapshot")
        .expect("ok snapshot");
    let snap_gen = match &first_ev {
        StreamResponse::Task(t) => {
            assert_eq!(t.generation, Some(cur_gen));
            assert!(t.timeline.as_ref().is_some_and(|tl| !tl.is_empty()));
            assert!(t.created_at.is_some());
            assert!(t.updated_at.is_some());
            t.generation_value()
        }
        other => panic!("expected opening Task snapshot, got {other:?}"),
    };

    let rest_v10 = cluster.rest_client(cluster.rest, ProtocolVersion::V1_0, None);
    let mut v10_cont = Message::user_text("bnd-v10-cont", "confirm via v1.0");
    v10_cont.task_id = Some(a2a_protocol_types::task::TaskId::new(task_id.clone()));
    v10_cont.context_id = Some(a2a_protocol_types::task::ContextId::new(context_id.clone()));
    let mut cont_params = MessageSendParams::new(v10_cont);
    cont_params.configuration = Some(
        SendMessageConfiguration::new()
            .with_if_generation_match(cur_gen)
            .with_return_immediately(true),
    );
    let _ = rest_v10
        .send_message(cont_params)
        .await
        .expect("v1.0 continuation");

    let mut saw_completed = false;
    let mut saw_msg_update = false;
    let mut prev_g = snap_gen;
    while let Some(ev) = sub.next().await {
        let ev = ev.expect("v1.1 stream event");
        if let Some(g) = ev.generation() {
            assert!(
                g > prev_g,
                "strictly increasing generation after v1.0->v1.1 subscribe (prev={prev_g}, got={g})"
            );
            prev_g = g;
        }
        match ev {
            StreamResponse::MessageUpdate(_) => saw_msg_update = true,
            StreamResponse::Task(t) if t.status.state == TaskState::Completed => {
                saw_completed = true;
            }
            StreamResponse::StatusUpdate(u) if u.status.state == TaskState::Completed => {
                saw_completed = true;
            }
            _ => {}
        }
    }
    assert!(
        saw_completed,
        "v1.1 subscription must observe task completion"
    );
    assert!(
        saw_msg_update,
        "v1.1 subscriber must receive MessageUpdate even when continuation arrived over v1.0"
    );

    // Allow async push delivery to settle and verify the REST-registered v1.1 hook
    // received the `MessageUpdate` triggered by the continuation!
    tokio::time::sleep(Duration::from_millis(120)).await;
    let pushes = delivered_pushes.lock().unwrap();
    assert!(
        pushes.iter().any(|(url, ev)| {
            url == "http://127.0.0.1:9/rest-v11-hook"
                && matches!(ev, StreamResponse::MessageUpdate(_))
        }),
        "REST-registered v1.1 push webhook must receive TaskMessageUpdateEvent (got {:?})",
        *pushes
    );
}
