// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! End-to-end and adversarial tests for A2A v1.1 Part 2:
//! - Client-written `user_artifacts` (capability opt-in, PR #2611 omitted IDs,
//!   PR #2589 role preservation on `append: false`, cross-role ownership,
//!   InMemory + SQLite persistence);
//! - 12th RPC `SendLiveMessage` (gRPC & WebSocket full-duplex, HTTP JSON-RPC /
//!   REST / Axum payload routing, caller-only non-fatal `StreamError`,
//!   v1.1 `SendStreamingMessage` continuity across `InputRequired`);
//! - Resumed subscription (`last_seen_generation` contiguous snapshot skip vs
//!   gap/eviction fallback, negative rejection) + canonical `GET /tasks/{id}:subscribe`
//!   + REST client default `GET` for `>= 1.1` vs `POST` for `1.0`;
//! - Push `protocol_version` persistence (InMemory + SQLite + AEAD-sealed) and
//!   per-version formatting (`1.1`, `1.0`, bare v0.3 `Task` webhook JSON);
//! - Discovery (`Accept: application/a2a-agent-card+json`, `GET /`,
//!   `/.well-known/ai-catalog.json` server & client).

#![cfg(all(
    feature = "grpc",
    feature = "websocket",
    feature = "axum",
    feature = "sqlite",
    feature = "encryption"
))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use a2a_protocol_client::discovery::{
    CardFetchOptions, resolve_agent_card_with_options, resolve_agent_cards_from_catalog,
    resolve_ai_catalog,
};
use a2a_protocol_client::error::ClientError;
use a2a_protocol_client::transport::grpc::GrpcTransportConfig;
use a2a_protocol_client::transport::{GrpcTransport, WebSocketTransport, WebSocketTransportConfig};
use a2a_protocol_client::{ClientBuilder, SubscribeMethod};
use a2a_protocol_server::dispatch::axum_adapter::A2aRouter;
use a2a_protocol_server::dispatch::{
    CombinedDispatcher, DispatchConfig, GrpcConfig, JsonRpcDispatcher, RestDispatcher,
    WebSocketDispatcher,
};
use a2a_protocol_server::push::{
    HttpPushSender, InMemoryPushConfigStore, PushConfigStore, SqlitePushConfigStore,
};
use a2a_protocol_server::store::encrypted::Aes256GcmCipher;
use a2a_protocol_server::store::{InMemoryTaskStore, SqliteTaskStore, TaskStore};
use a2a_protocol_server::{
    AgentExecutor, EventEmitter, EventQueueWriter, GrpcDispatcher, RequestContext,
    RequestHandlerBuilder, Server,
};
use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
use a2a_protocol_types::ai_catalog::{AiCatalog, AiCatalogEntry, AiCatalogHost};
use a2a_protocol_types::artifact::Artifact;
use a2a_protocol_types::error::{A2aError, A2aResult, ErrorCode};
use a2a_protocol_types::events::{
    StreamError, StreamResponse, TaskArtifactUpdateEvent, TaskStatusUpdateEvent,
};
use a2a_protocol_types::message::{Message, MessageId, MessageRole, Part};
use a2a_protocol_types::params::{
    MessageSendParams, SendMessageConfiguration, StreamRequest, TaskQueryParams,
};
use a2a_protocol_types::push::TaskPushNotificationConfig;
use a2a_protocol_types::responses::SendMessageResponse;
use a2a_protocol_types::task::{Task, TaskState, TaskStatus};
use a2a_protocol_types::{
    A2A_AGENT_CARD_CONTENT_TYPE, A2A_VERSION_HEADER, AI_CATALOG_PATH, ProtocolVersion,
};
use bytes::Bytes;
use http_body_util::{BodyExt as _, Full};
use hyper::Request;
use hyper_util::client::legacy::Client as HyperClient;
use hyper_util::rt::TokioExecutor;
use tokio::net::TcpListener;

// ── Shared helpers ───────────────────────────────────────────────────────────

fn make_card(url: &str, user_artifacts: bool, push: bool) -> AgentCard {
    let mut caps = AgentCapabilities::default()
        .with_streaming(true)
        .with_user_artifacts(user_artifacts);
    if push {
        caps = caps.with_push_notifications(true);
    }
    let mut card = AgentCard::new(
        "v11-part2-agent",
        "1.1.0",
        AgentInterface::new(url, "JSONRPC").with_protocol_version("1.1"),
    )
    .with_description("v1.1 part 2 test agent")
    .with_interface(AgentInterface::new(url, "HTTP+JSON").with_protocol_version("1.1"))
    .with_interface(AgentInterface::new(url, "JSONRPC").with_protocol_version("1.0"))
    .with_interface(AgentInterface::new(url, "HTTP+JSON").with_protocol_version("1.0"))
    .with_capabilities(caps);
    card.skills = vec![AgentSkill::new("s1", "Skill", "desc").with_tags(vec!["test"])];
    card
}

async fn emit_status_text(
    ctx: &RequestContext,
    queue: &dyn EventQueueWriter,
    state: TaskState,
    text: impl Into<String>,
) -> A2aResult<()> {
    let msg = Message::new(
        MessageId::new(format!("st-{}", uuid::Uuid::new_v4())),
        MessageRole::Agent,
        vec![Part::text(text)],
    )
    .with_task_id(ctx.task_id.clone())
    .with_context_id(ctx.context_id.clone());
    let mut status = TaskStatus::new(state);
    status.message = Some(msg);
    queue
        .write(StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
            ctx.task_id.clone(),
            ctx.context_id.clone(),
            status,
        )))
        .await
}

async fn http_raw(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<String>,
) -> (u16, hyper::HeaderMap, String) {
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
    let resp_headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        resp_headers,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

type CapturedWebhooks = Arc<Mutex<Vec<(Option<String>, serde_json::Value)>>>;

async fn spawn_webhook_collector() -> (String, CapturedWebhooks, tokio::task::JoinHandle<()>) {
    let captured: CapturedWebhooks = Arc::new(Mutex::new(Vec::new()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let store = Arc::clone(&captured);
    let handle = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let store = Arc::clone(&store);
            tokio::spawn(async move {
                let io = hyper_util::rt::TokioIo::new(stream);
                let svc = hyper::service::service_fn(move |req: Request<hyper::body::Incoming>| {
                    let store = Arc::clone(&store);
                    async move {
                        let ct = req
                            .headers()
                            .get(hyper::header::CONTENT_TYPE)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned);
                        let body = req.into_body().collect().await.unwrap().to_bytes();
                        if let Ok(json) = serde_json::from_slice::<serde_json::Value>(&body) {
                            store.lock().unwrap().push((ct, json));
                        }
                        Ok::<_, std::convert::Infallible>(
                            hyper::Response::builder()
                                .status(200)
                                .body(Full::new(Bytes::new()))
                                .unwrap(),
                        )
                    }
                });
                let _ = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new())
                    .serve_connection(io, svc)
                    .await;
            });
        }
    });
    (format!("http://{addr}/hook"), captured, handle)
}

// ── Test Executor supporting user_artifacts + live echo/reject + multi-turn ──

struct Part2Executor {
    allow_shared_override: bool,
}

impl Part2Executor {
    const fn new(allow_shared_override: bool) -> Self {
        Self {
            allow_shared_override,
        }
    }
}

impl AgentExecutor for Part2Executor {
    fn execute<'a>(
        &'a self,
        ctx: &'a RequestContext,
        queue: &'a dyn EventQueueWriter,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            let emitter = EventEmitter::new(ctx, queue);
            let text = ctx
                .user_message()
                .and_then(|m| m.parts.iter().find_map(Part::text_content))
                .unwrap_or("");
            let first_hist = ctx
                .stored_task
                .as_ref()
                .and_then(|t| t.history.as_ref())
                .and_then(|h| h.first())
                .and_then(|m| m.parts.iter().find_map(Part::text_content))
                .unwrap_or("");

            if text == "live-mode" {
                emit_status_text(ctx, queue, TaskState::Working, "live-ready").await?;
                let inbox = ctx.inbox().expect("live inbox");
                let mut count = 0usize;
                loop {
                    tokio::select! {
                        () = ctx.cancellation_token.cancelled() => {
                            emitter.status(TaskState::Canceled).await?;
                            return Ok(());
                        }
                        () = tokio::time::sleep(Duration::from_secs(15)) => {
                            emitter.status(TaskState::Completed).await?;
                            return Ok(());
                        }
                        steered = inbox.recv() => {
                            let Some(steered) = steered else {
                                emitter.status(TaskState::Completed).await?;
                                return Ok(());
                            };
                            if let Some(msg) = steered.user_message() {
                                let t = msg.parts.iter().find_map(Part::text_content).unwrap_or("");
                                if t == "done" {
                                    emit_status_text(ctx, queue, TaskState::Completed, "live-done").await?;
                                    return Ok(());
                                }
                                count += 1;
                                emit_status_text(
                                    ctx,
                                    queue,
                                    TaskState::Working,
                                    format!("echo:{count}:{t}"),
                                )
                                .await?;
                            }
                        }
                    }
                }
            }

            if text == "agent-art" {
                emitter.status(TaskState::Working).await?;
                emitter
                    .artifact("agent-doc", vec![Part::text("v1-agent")], None, Some(true))
                    .await?;
                emit_status_text(ctx, queue, TaskState::InputRequired, "agent-art-ready").await?;
                return Ok(());
            }

            if text == "multi-events" {
                emit_status_text(ctx, queue, TaskState::Working, "step-1").await?;
                emit_status_text(ctx, queue, TaskState::Working, "step-2").await?;
                emitter
                    .artifact("a-1", vec![Part::text("chunk-1")], Some(false), Some(true))
                    .await?;
                emit_status_text(ctx, queue, TaskState::Working, "step-3").await?;
                emit_status_text(ctx, queue, TaskState::InputRequired, "paused-at-input").await?;
                return Ok(());
            }

            if text == "done" {
                emitter.status(TaskState::Working).await?;
                emit_status_text(ctx, queue, TaskState::Completed, "finished").await?;
                return Ok(());
            }

            if text == "two-turn" || first_hist == "two-turn" {
                emitter.status(TaskState::Working).await?;
                if ctx.stored_task.is_some() {
                    emit_status_text(
                        ctx,
                        queue,
                        TaskState::Completed,
                        format!("continued:{text}"),
                    )
                    .await?;
                } else {
                    emit_status_text(ctx, queue, TaskState::InputRequired, "need-more").await?;
                }
                return Ok(());
            }

            // Default: echo received client artifacts and park at InputRequired.
            emitter.status(TaskState::Working).await?;
            let art_texts: Vec<&str> = ctx
                .artifact_updates()
                .iter()
                .flat_map(|u| u.artifact.parts.iter().filter_map(Part::text_content))
                .collect();
            let reply = if art_texts.is_empty() {
                format!("msg:{text}")
            } else {
                format!("arts:{}", art_texts.join("+"))
            };
            emit_status_text(ctx, queue, TaskState::InputRequired, reply).await
        })
    }

    fn allow_user_artifact_update(
        &self,
        _task: &Task,
        existing: &Artifact,
        _update: &TaskArtifactUpdateEvent,
    ) -> A2aResult<()> {
        if self.allow_shared_override {
            return Ok(());
        }
        if existing.role != Some(MessageRole::User) {
            return Err(A2aError::invalid_params("agent-owned artifact"));
        }
        Ok(())
    }

    fn admit_live_input(
        &self,
        _task: &Task,
        params: &MessageSendParams,
    ) -> Result<(), StreamError> {
        if let Some(msg) = params.message.as_ref()
            && msg
                .parts
                .iter()
                .filter_map(Part::text_content)
                .any(|t| t.contains("REJECT_ME"))
        {
            return Err(StreamError::new("INVALID_PARAMS")
                .with_message("declined by executor")
                .with_reference_id(msg.id.0.clone()));
        }
        Ok(())
    }
}

// ── Pillar 6: Client-written user_artifacts (InMemory + SQLite) ──────────────

#[tokio::test]
async fn user_artifacts_capability_validation_and_role_preservation_in_memory_and_sqlite() {
    // 1. Capability opt-in: disabled by default -> rejected with UnsupportedOperation.
    let no_ua_handler = Arc::new(
        RequestHandlerBuilder::new(Part2Executor::new(false))
            .with_agent_card(make_card("http://127.0.0.1:0", false, false))
            .build()
            .unwrap(),
    );
    let art_update =
        TaskArtifactUpdateEvent::new("", "", Artifact::new("u-art-1", vec![Part::text("draft")]));
    let err = no_ua_handler
        .on_send_message(
            MessageSendParams::new(Message::user_text("m-1", "create"))
                .with_artifact_updates(vec![art_update.clone()]),
            false,
            None,
        )
        .await
        .expect_err("user_artifacts disabled must reject artifact_updates");
    assert_eq!(err.to_a2a_error().code, ErrorCode::UnsupportedOperation);

    // 2. Empty send (neither message nor artifact_updates) -> InvalidParams.
    let empty_err = no_ua_handler
        .on_send_message(MessageSendParams::artifact_updates(vec![]), false, None)
        .await
        .expect_err("empty send must fail");
    assert_eq!(empty_err.to_a2a_error().code, ErrorCode::InvalidParams);

    // 3. Test across BOTH InMemory AND SQLite stores!
    let sqlite_store = SqliteTaskStore::new("sqlite::memory:").await.unwrap();
    let stores: Vec<(&str, Arc<dyn TaskStore>)> = vec![
        ("in_memory", Arc::new(InMemoryTaskStore::new())),
        ("sqlite", Arc::new(sqlite_store)),
    ];

    for (label, store) in stores {
        let strict = Arc::new(
            RequestHandlerBuilder::new(Part2Executor::new(false))
                .with_agent_card(make_card("http://127.0.0.1:0", true, false))
                .with_task_store_arc(Arc::clone(&store))
                .build()
                .unwrap(),
        );

        // Artifact-only without taskId is rejected (CORE-USERART-005).
        let no_task_err = strict
            .on_send_message(
                MessageSendParams::artifact_updates(vec![art_update.clone()]),
                false,
                None,
            )
            .await
            .expect_err("artifact-only without taskId must fail");
        assert_eq!(
            no_task_err.to_a2a_error().code,
            ErrorCode::InvalidParams,
            "{label}"
        );

        // PR #2611: task-creating artifact_updates with omitted taskId/contextId + client-spoofed generation.
        let mut spoofed = Artifact::new("u-art-1", vec![Part::text("hello-user")]);
        spoofed.start_generation = Some(999);
        spoofed.end_generation = Some(999);
        spoofed.role = Some(MessageRole::Agent);
        let mut update = TaskArtifactUpdateEvent::new("", "", spoofed);
        update.generation = Some(999);
        let resp = strict
            .on_send_message(
                MessageSendParams::new(Message::user_text("m-create", "hello"))
                    .with_artifact_updates(vec![update]),
                false,
                None,
            )
            .await
            .expect("create with client artifact");
        let task = match resp {
            a2a_protocol_server::SendMessageResult::Response(SendMessageResponse::Task(t)) => t,
            other => panic!("{label}: expected Task, got {other:?}"),
        };
        assert_eq!(task.status.state, TaskState::InputRequired, "{label}");
        let status_txt = task
            .status
            .message
            .as_ref()
            .and_then(|m| m.parts.first())
            .and_then(Part::text_content);
        assert_eq!(status_txt, Some("arts:hello-user"), "{label}");

        let stored = store.get(&task.id).await.unwrap().unwrap();
        let art = stored
            .artifacts
            .as_ref()
            .unwrap()
            .iter()
            .find(|a| a.id.0 == "u-art-1")
            .expect("user artifact persisted");
        assert_eq!(art.role, Some(MessageRole::User), "{label}");
        assert!(
            art.start_generation.is_some_and(|g| g > 0 && g < 999),
            "{label}"
        );
        assert_eq!(art.start_generation, art.end_generation, "{label}");
        assert!(art.updated_at.is_some(), "{label}");
        let initial_start_gen = art.start_generation.unwrap();

        // Artifact-only append continuation updates end_generation & keeps start_generation + Role::User.
        let append_update = TaskArtifactUpdateEvent::new(
            task.id.clone(),
            task.context_id.clone(),
            Artifact::new("u-art-1", vec![Part::text("-appended")]),
        )
        .with_append(true)
        .with_last_chunk(true);
        let _ = strict
            .on_send_message(
                MessageSendParams::artifact_updates(vec![append_update]),
                false,
                None,
            )
            .await
            .expect("artifact-only append");
        let after_append = store.get(&task.id).await.unwrap().unwrap();
        let art2 = after_append
            .artifacts
            .as_ref()
            .unwrap()
            .iter()
            .find(|a| a.id.0 == "u-art-1")
            .unwrap();
        assert_eq!(art2.role, Some(MessageRole::User), "{label}");
        assert_eq!(art2.start_generation, Some(initial_start_gen), "{label}");
        assert!(art2.end_generation.unwrap() > initial_start_gen, "{label}");
        assert_eq!(art2.parts.len(), 2, "{label}");

        // Cross-role rejection: agent-created artifact cannot be edited by client under strict policy.
        let agent_resp = strict
            .on_send_message(
                MessageSendParams::new(Message::user_text("m-ag", "agent-art")),
                false,
                None,
            )
            .await
            .unwrap();
        let agent_task = match agent_resp {
            a2a_protocol_server::SendMessageResult::Response(SendMessageResponse::Task(t)) => t,
            other => panic!("{label}: expected Task, got {other:?}"),
        };
        let bad_edit = TaskArtifactUpdateEvent::new(
            agent_task.id.clone(),
            agent_task.context_id.clone(),
            Artifact::new("agent-doc", vec![Part::text("hijack")]),
        )
        .with_append(false);
        let edit_err = strict
            .on_send_message(
                MessageSendParams::artifact_updates(vec![bad_edit.clone()]),
                false,
                None,
            )
            .await
            .expect_err("cross-role edit must be rejected");
        assert_eq!(
            edit_err.to_a2a_error().code,
            ErrorCode::InvalidParams,
            "{label}"
        );

        // Collaborative override + PR #2589: `append: false` replacement MUST preserve Role::Agent!
        let shared = Arc::new(
            RequestHandlerBuilder::new(Part2Executor::new(true))
                .with_agent_card(make_card("http://127.0.0.1:0", true, false))
                .with_task_store_arc(Arc::clone(&store))
                .build()
                .unwrap(),
        );
        let _ = shared
            .on_send_message(
                MessageSendParams::artifact_updates(vec![bad_edit]),
                false,
                None,
            )
            .await
            .expect("collaborative edit succeeds");
        let after_collab = store.get(&agent_task.id).await.unwrap().unwrap();
        let collab_art = after_collab
            .artifacts
            .as_ref()
            .unwrap()
            .iter()
            .find(|a| a.id.0 == "agent-doc")
            .unwrap();
        assert_eq!(
            collab_art.role,
            Some(MessageRole::Agent),
            "{label}: PR #2589 must preserve original creator role on append: false replacement"
        );
        assert_eq!(collab_art.parts.len(), 1, "{label}");
        assert_eq!(
            collab_art.parts[0].text_content(),
            Some("hijack"),
            "{label}"
        );
    }
}

// ── Pillar 7: SendLiveMessage across gRPC, WebSocket, JSON-RPC, REST, Axum ───

/// ACTS STREAM-LIVE-014. An opening with a task ID and an explicit SSE
/// Accept header streams the continued task. Later inputs still get one ack.
async fn assert_live_continuation(client: &a2a_protocol_client::A2aClient, label: &str) {
    let SendMessageResponse::Task(parked) = client
        .send_message(MessageSendParams::new(Message::user_text(
            format!("{label}-park"),
            "two-turn",
        )))
        .await
        .expect(label)
    else {
        panic!("{label}: expected parked task");
    };
    assert_eq!(parked.status.state, TaskState::InputRequired);
    let mut input = Message::user_text(format!("{label}-continue"), "done");
    input.task_id = Some(parked.id.clone());
    input.context_id = Some(parked.context_id);
    let mut exchange = client
        .send_live_message(StreamRequest::request(MessageSendParams::new(input)))
        .await
        .expect(label);
    tokio::time::timeout(Duration::from_secs(5), async {
        let first = exchange.next().await.unwrap().unwrap();
        assert!(
            matches!(first, StreamResponse::Task(ref t) if t.id == parked.id),
            "{label}: {first:?}"
        );
        let mut completed = false;
        while let Some(event) = exchange.next().await {
            if let StreamResponse::StatusUpdate(status) = event.unwrap() {
                assert_eq!(status.task_id, parked.id);
                completed |= status.status.state == TaskState::Completed;
            }
        }
        assert!(
            completed,
            "{label}: expected a completion event after the snapshot"
        );
    })
    .await
    .expect("live continuation must close");
}

#[tokio::test]
async fn send_live_message_full_duplex_grpc_and_ws_and_http_pr2592() {
    let handler = Arc::new(
        RequestHandlerBuilder::new(Part2Executor::new(false))
            .with_agent_card(make_card("http://127.0.0.1:0", true, false))
            .build()
            .unwrap(),
    );
    let versions = vec![ProtocolVersion::V1_0, ProtocolVersion::V1_1];

    let grpc_cfg = GrpcConfig::default().with_supported_versions(versions.clone());
    let grpc_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let grpc_addr = grpc_listener.local_addr().unwrap();
    let grpc_disp = GrpcDispatcher::new(Arc::clone(&handler), grpc_cfg);
    let _grpc_task =
        tokio::spawn(grpc_disp.serve_with_shutdown(grpc_listener, std::future::pending()));

    let ws_disp = Arc::new(
        WebSocketDispatcher::new(Arc::clone(&handler)).with_supported_versions(versions.clone()),
    );
    let ws_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = ws_listener.local_addr().unwrap();
    let _ws_task = tokio::spawn(ws_disp.serve_with_shutdown(ws_listener, std::future::pending()));

    let dcfg = DispatchConfig::default().with_supported_versions(versions.clone());
    let jsonrpc_bound = Server::bind("127.0.0.1:0").await.unwrap();
    let jsonrpc_addr = jsonrpc_bound.local_addr().unwrap();
    let _j_task = tokio::spawn(jsonrpc_bound.serve_with_shutdown(
        JsonRpcDispatcher::with_config(Arc::clone(&handler), dcfg.clone()),
        std::future::pending(),
    ));

    let rest_bound = Server::bind("127.0.0.1:0").await.unwrap();
    let rest_addr = rest_bound.local_addr().unwrap();
    let _r_task = tokio::spawn(rest_bound.serve_with_shutdown(
        RestDispatcher::with_config(Arc::clone(&handler), dcfg.clone()),
        std::future::pending(),
    ));

    let axum_bound = Server::bind("127.0.0.1:0").await.unwrap();
    let axum_addr = axum_bound.local_addr().unwrap();
    let _a_task = tokio::spawn(axum_bound.serve_with_shutdown(
        A2aRouter::with_config(Arc::clone(&handler), dcfg),
        std::future::pending(),
    ));

    // 1. Native full-duplex gRPC SendLiveMessage (concurrent uplinks, StreamError, half-close).
    let grpc_transport = GrpcTransport::connect_with_config(
        format!("http://{grpc_addr}"),
        GrpcTransportConfig::default().with_protocol_version(ProtocolVersion::V1_1),
    )
    .await
    .unwrap();
    let grpc_client = ClientBuilder::new(format!("http://{grpc_addr}"))
        .with_protocol_version(ProtocolVersion::V1_1)
        .with_custom_transport(grpc_transport)
        .build()
        .unwrap();

    let session = grpc_client
        .send_live_message(StreamRequest::request(MessageSendParams::new(
            Message::user_text("live-g-open", "live-mode"),
        )))
        .await
        .expect("gRPC live open");
    let (uplink, mut downlink) = session.split();

    let first = downlink.next().await.unwrap().unwrap();
    let task_id = match first {
        StreamResponse::Task(t) => t.id,
        other => panic!("expected opening Task snapshot, got {other:?}"),
    };

    loop {
        let ev = downlink.next().await.unwrap().unwrap();
        if matches!(ev, StreamResponse::StatusUpdate(ref s) if s.status.state == TaskState::Working)
        {
            break;
        }
    }

    // Open a second subscriber to prove caller-only StreamError NEVER leaks to other subscribers!
    let mut second_sub = grpc_client
        .subscribe_to_task(task_id.0.clone())
        .await
        .unwrap();
    let _second_snap = second_sub.next().await.unwrap().unwrap();

    // Send unknown/empty payload -> caller-only StreamError, exchange stays open!
    let empty_stream_req: StreamRequest = serde_json::from_value(serde_json::json!({})).unwrap();
    assert!(uplink.send(empty_stream_req).await.unwrap().is_none());
    let err_ev = downlink.next().await.unwrap().unwrap();
    match err_ev {
        StreamResponse::Error(se) => assert_eq!(se.code, "UNSUPPORTED_REQUEST"),
        other => panic!("expected StreamError for unknown payload, got {other:?}"),
    }

    // Send declined message -> caller-only StreamError with referenceId, generation unchanged!
    let gen_before = grpc_client
        .get_task(TaskQueryParams::new(task_id.0.clone()))
        .await
        .unwrap()
        .generation;
    let mut bad_msg = Message::user_text("ref-declined-1", "please REJECT_ME");
    bad_msg.task_id = Some(task_id.clone());
    uplink
        .send_message(MessageSendParams::new(bad_msg))
        .await
        .unwrap();
    let declined_ev = downlink.next().await.unwrap().unwrap();
    match declined_ev {
        StreamResponse::Error(se) => {
            assert_eq!(se.reference_id.as_deref(), Some("ref-declined-1"));
        }
        other => panic!("expected StreamError for declined message, got {other:?}"),
    }
    let gen_after = grpc_client
        .get_task(TaskQueryParams::new(task_id.0.clone()))
        .await
        .unwrap()
        .generation;
    assert_eq!(
        gen_before, gen_after,
        "declined live input must not advance generation"
    );

    // Send valid live message + finish, then half-close uplink before reading Completed!
    let mut ok_msg = Message::user_text("live-g-1", "ping");
    ok_msg.task_id = Some(task_id.clone());
    uplink
        .send_message(MessageSendParams::new(ok_msg))
        .await
        .unwrap();
    let mut done_msg = Message::user_text("live-g-done", "done");
    done_msg.task_id = Some(task_id.clone());
    uplink
        .send_message(MessageSendParams::new(done_msg))
        .await
        .unwrap();
    uplink.close().await;

    let mut saw_echo = false;
    let mut saw_completed = false;
    while let Some(ev) = downlink.next().await {
        if let StreamResponse::StatusUpdate(su) = ev.unwrap() {
            if su
                .status
                .message
                .as_ref()
                .and_then(|m| m.parts.first())
                .and_then(Part::text_content)
                == Some("echo:1:ping")
            {
                saw_echo = true;
            }
            if su.status.state == TaskState::Completed {
                saw_completed = true;
            }
        }
    }
    assert!(
        saw_echo && saw_completed,
        "gRPC downlink must finish after uplink half-close"
    );

    let mut second_saw_error = false;
    let mut second_saw_completed = false;
    while let Some(ev) = second_sub.next().await {
        match ev.unwrap() {
            StreamResponse::Error(_) => second_saw_error = true,
            StreamResponse::StatusUpdate(su) if su.status.state == TaskState::Completed => {
                second_saw_completed = true;
            }
            _ => {}
        }
    }
    assert!(
        !second_saw_error,
        "second subscriber must never see caller-only StreamError"
    );
    assert!(second_saw_completed);

    // 2. Native full-duplex WebSocket SendLiveMessage.
    let ws_transport = WebSocketTransport::connect_with_config(
        format!("ws://{ws_addr}/"),
        WebSocketTransportConfig::default().with_protocol_version(ProtocolVersion::V1_1),
    )
    .await
    .unwrap();
    let ws_client = ClientBuilder::new(format!("ws://{ws_addr}/"))
        .with_protocol_version(ProtocolVersion::V1_1)
        .with_custom_transport(ws_transport)
        .build()
        .unwrap();
    let ws_session = ws_client
        .send_live_message(StreamRequest::request(MessageSendParams::new(
            Message::user_text("live-ws-open", "live-mode"),
        )))
        .await
        .expect("WS live open");
    let (ws_up, mut ws_down) = ws_session.split();
    let ws_task_id = match ws_down.next().await.unwrap().unwrap() {
        StreamResponse::Task(t) => t.id,
        other => panic!("WS expected Task, got {other:?}"),
    };
    let _ = ws_down.next().await.unwrap().unwrap();
    let empty_ws_req: StreamRequest = serde_json::from_value(serde_json::json!({})).unwrap();
    ws_up.send(empty_ws_req).await.unwrap();
    assert!(matches!(
        ws_down.next().await.unwrap().unwrap(),
        StreamResponse::Error(_)
    ));
    let mut ws_done = Message::user_text("live-ws-done", "done");
    ws_done.task_id = Some(ws_task_id);
    ws_up
        .send_message(MessageSendParams::new(ws_done))
        .await
        .unwrap();
    let mut ws_completed = false;
    while let Some(ev) = ws_down.next().await {
        if matches!(ev.unwrap(), StreamResponse::StatusUpdate(su) if su.status.state == TaskState::Completed)
        {
            ws_completed = true;
        }
    }
    assert!(ws_completed, "WS duplex live exchange completed");

    // 3. HTTP PR #2592 SendLiveMessage across JSON-RPC, REST, and Axum!
    for (label, client) in [
        (
            "jsonrpc",
            ClientBuilder::new(format!("http://{jsonrpc_addr}"))
                .with_protocol_version(ProtocolVersion::V1_1)
                .build()
                .unwrap(),
        ),
        (
            "rest",
            ClientBuilder::new(format!("http://{rest_addr}"))
                .with_protocol_binding("HTTP+JSON")
                .with_protocol_version(ProtocolVersion::V1_1)
                .build()
                .unwrap(),
        ),
        (
            "axum",
            ClientBuilder::new(format!("http://{axum_addr}"))
                .with_protocol_binding("HTTP+JSON")
                .with_protocol_version(ProtocolVersion::V1_1)
                .build()
                .unwrap(),
        ),
    ] {
        assert_live_continuation(&client, label).await;

        let empty_http_req: StreamRequest =
            serde_json::from_value(serde_json::json!({"futureUnknownKind": {}})).unwrap();
        let mut empty_sess = client.send_live_message(empty_http_req).await.expect(label);
        let err_frame = empty_sess.next().await.unwrap().unwrap();
        assert!(matches!(err_frame, StreamResponse::Error(_)), "{label}");
        assert!(empty_sess.next().await.is_none(), "{label}");

        let sess = client
            .send_live_message(StreamRequest::request(MessageSendParams::new(
                Message::user_text(format!("live-{label}-open"), "live-mode"),
            )))
            .await
            .expect(label);
        let (up, mut down) = sess.split();
        let tid = match down.next().await.unwrap().unwrap() {
            StreamResponse::Task(t) => t.id,
            other => panic!("{label}: expected Task, got {other:?}"),
        };
        let _ = down.next().await.unwrap().unwrap();

        let mut bad = Message::user_text(format!("live-{label}-bad"), "REJECT_ME");
        bad.task_id = Some(tid.clone());
        let bad_ack = up.send_message(MessageSendParams::new(bad)).await.unwrap();
        assert!(
            matches!(bad_ack, Some(StreamResponse::Error(ref se)) if se.reference_id.as_deref() == Some(&format!("live-{label}-bad"))),
            "{label}: expected StreamResponse::Error, got {bad_ack:?}"
        );

        let mut done = Message::user_text(format!("live-{label}-done"), "done");
        done.task_id = Some(tid.clone());
        let ok_ack = up.send_message(MessageSendParams::new(done)).await.unwrap();
        assert!(
            matches!(ok_ack, Some(StreamResponse::Task(ref t)) if t.id == tid),
            "{label}: expected StreamResponse::Task, got {ok_ack:?}"
        );

        let mut completed = false;
        while let Some(ev) = down.next().await {
            if matches!(ev.unwrap(), StreamResponse::StatusUpdate(su) if su.status.state == TaskState::Completed)
            {
                completed = true;
            }
        }
        assert!(completed, "{label}: HTTP live exchange completed");
    }
}

#[tokio::test]
async fn v1_1_send_streaming_message_stays_open_across_input_required_while_v1_0_closes() {
    let handler = Arc::new(
        RequestHandlerBuilder::new(Part2Executor::new(false))
            .with_agent_card(make_card("http://127.0.0.1:0", false, false))
            .build()
            .unwrap(),
    );
    let bound = Server::bind("127.0.0.1:0").await.unwrap();
    let addr = bound.local_addr().unwrap();
    let _task = tokio::spawn(
        bound.serve_with_shutdown(
            JsonRpcDispatcher::with_config(
                Arc::clone(&handler),
                DispatchConfig::default()
                    .with_supported_versions([ProtocolVersion::V1_0, ProtocolVersion::V1_1]),
            ),
            std::future::pending(),
        ),
    );

    // v1.0 stream closes at InputRequired.
    let c10 = ClientBuilder::new(format!("http://{addr}"))
        .with_protocol_version(ProtocolVersion::V1_0)
        .build()
        .unwrap();
    let mut s10 = c10
        .stream_message(MessageSendParams::new(Message::user_text(
            "m10", "two-turn",
        )))
        .await
        .unwrap();
    let mut saw_input_req_10 = false;
    while let Some(ev) = s10.next().await {
        if matches!(ev.unwrap(), StreamResponse::StatusUpdate(su) if su.status.state == TaskState::InputRequired)
        {
            saw_input_req_10 = true;
        }
    }
    assert!(saw_input_req_10, "v1.0 stream should end at InputRequired");

    // v1.1 stream stays open across InputRequired, receives MessageUpdate + Completed on continuation!
    let c11 = ClientBuilder::new(format!("http://{addr}"))
        .with_protocol_version(ProtocolVersion::V1_1)
        .build()
        .unwrap();
    let mut s11 = c11
        .stream_message(MessageSendParams::new(Message::user_text(
            "m11", "two-turn",
        )))
        .await
        .unwrap();
    let tid = match s11.next().await.unwrap().unwrap() {
        StreamResponse::Task(t) => t.id,
        other => panic!("expected Task, got {other:?}"),
    };
    loop {
        if matches!(
            s11.next().await.unwrap().unwrap(),
            StreamResponse::StatusUpdate(su) if su.status.state == TaskState::InputRequired
        ) {
            break;
        }
    }
    let mut cont = Message::user_text("m11-cont", "second-turn-input");
    cont.task_id = Some(tid);
    let _ = c11
        .send_message(MessageSendParams::new(cont))
        .await
        .unwrap();

    let mut saw_msg_upd = false;
    let mut saw_completed = false;
    while let Some(ev) = s11.next().await {
        match ev.unwrap() {
            StreamResponse::MessageUpdate(_) => saw_msg_upd = true,
            StreamResponse::StatusUpdate(su) if su.status.state == TaskState::Completed => {
                saw_completed = true;
            }
            _ => {}
        }
    }
    assert!(
        saw_msg_upd,
        "v1.1 open stream must emit MessageUpdate on continuation"
    );
    assert!(
        saw_completed,
        "v1.1 open stream must stay open through Completed"
    );
}

// ── Pillar 8: last_seen_generation + GET /tasks/{id}:subscribe ───────────────

#[tokio::test]
async fn resumed_subscription_last_seen_generation_and_rest_get_default() {
    let sqlite_store = SqliteTaskStore::new("sqlite::memory:").await.unwrap();
    let stores: Vec<(&str, Arc<dyn TaskStore>)> = vec![
        ("in_memory", Arc::new(InMemoryTaskStore::new())),
        ("sqlite", Arc::new(sqlite_store)),
    ];

    for (label, store) in stores {
        let handler = Arc::new(
            RequestHandlerBuilder::new(Part2Executor::new(false))
                .with_agent_card(make_card("http://127.0.0.1:0", false, false))
                .with_task_store_arc(Arc::clone(&store))
                .build()
                .unwrap(),
        );
        let dcfg = DispatchConfig::default()
            .with_supported_versions([ProtocolVersion::V1_0, ProtocolVersion::V1_1]);
        let rest_bound = Server::bind("127.0.0.1:0").await.unwrap();
        let rest_addr = rest_bound.local_addr().unwrap();
        let _r = tokio::spawn(rest_bound.serve_with_shutdown(
            RestDispatcher::with_config(Arc::clone(&handler), dcfg),
            std::future::pending(),
        ));

        let client = ClientBuilder::new(format!("http://{rest_addr}"))
            .with_protocol_binding("HTTP+JSON")
            .with_protocol_version(ProtocolVersion::V1_1)
            .build()
            .unwrap();

        let resp = client
            .send_message(MessageSendParams::new(Message::user_text(
                format!("m-resub-{label}"),
                "multi-events",
            )))
            .await
            .unwrap();
        let task = match resp {
            SendMessageResponse::Task(t) => t,
            other => panic!("{label}: expected Task, got {other:?}"),
        };
        let current_gen = task.generation.unwrap();
        assert!(current_gen >= 4, "{label}: gen={current_gen}");

        // Negative last_seen_generation must be rejected with INVALID_PARAMS!
        let neg_err = client
            .subscribe_to_task_from_generation(task.id.0.clone(), -1)
            .await
            .expect_err("negative lastSeenGeneration must fail");
        assert!(
            matches!(
                neg_err,
                ClientError::UnexpectedStatus {
                    status: 400,
                    ref body,
                    ..
                } if body.contains("INVALID_PARAMS") && body.contains("lastSeenGeneration")
            ),
            "{label}: expected HTTP 400 INVALID_PARAMS for lastSeenGeneration, got {neg_err:?}"
        );

        // Contiguous resume from gen 2: PR #2591 skips initial Task snapshot and replays strictly > 2!
        let resume_from = 2i64;
        let mut resumed = client
            .subscribe_to_task_from_generation(task.id.0.clone(), resume_from)
            .await
            .expect("contiguous resume");
        let mut done = Message::user_text(format!("m-done-{label}"), "done");
        done.task_id = Some(task.id.clone());
        let client_clone = ClientBuilder::new(format!("http://{rest_addr}"))
            .with_protocol_binding("HTTP+JSON")
            .with_protocol_version(ProtocolVersion::V1_1)
            .build()
            .unwrap();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let _ = client_clone
                .send_message(MessageSendParams::new(done))
                .await;
        });

        let mut events = Vec::new();
        while let Some(ev) = resumed.next().await {
            events.push(ev.unwrap());
        }
        assert!(
            !matches!(events.first(), Some(StreamResponse::Task(_))),
            "{label}: contiguous resume must skip initial Task snapshot (PR #2591), got {:?}",
            events.first()
        );
        let mut prev_gen = resume_from;
        for ev in &events {
            if let Some(g) = ev.generation() {
                assert!(
                    g > prev_gen,
                    "{label}: generations must strictly increase above {prev_gen}, got {g}"
                );
                prev_gen = g;
            }
        }
        assert!(
            prev_gen > current_gen,
            "{label}: must include completion events"
        );
    }

    // Gap/eviction fallback: future generation (> current_gen) falls back to opening Task snapshot.
    let gap_handler = Arc::new(
        RequestHandlerBuilder::new(Part2Executor::new(false))
            .with_agent_card(make_card("http://127.0.0.1:0", false, false))
            .build()
            .unwrap(),
    );
    let axum_bound = Server::bind("127.0.0.1:0").await.unwrap();
    let axum_addr = axum_bound.local_addr().unwrap();
    let _ax = tokio::spawn(
        axum_bound.serve_with_shutdown(
            A2aRouter::combined_with_config(
                Arc::clone(&gap_handler),
                DispatchConfig::default()
                    .with_supported_versions([ProtocolVersion::V1_0, ProtocolVersion::V1_1]),
            ),
            std::future::pending(),
        ),
    );
    let ax_client = ClientBuilder::new(format!("http://{axum_addr}"))
        .with_protocol_binding("HTTP+JSON")
        .with_protocol_version(ProtocolVersion::V1_1)
        .build()
        .unwrap();
    let resp = ax_client
        .send_message(MessageSendParams::new(Message::user_text(
            "m-gap",
            "multi-events",
        )))
        .await
        .unwrap();
    let tid = match resp {
        SendMessageResponse::Task(t) => t.id,
        _ => panic!("expected Task"),
    };
    let mut fallback = ax_client
        .subscribe_to_task_from_generation(tid.0.clone(), 9999)
        .await
        .unwrap();
    let first = fallback.next().await.unwrap().unwrap();
    assert!(
        matches!(first, StreamResponse::Task(_)),
        "gap/future last_seen_generation must fall back to Task snapshot, got {first:?}"
    );
    // Also verify JSON-RPC returns structured InvalidParams on negative last_seen_generation.
    let ax_rpc = ClientBuilder::new(format!("http://{axum_addr}"))
        .with_protocol_binding("JSONRPC")
        .with_protocol_version(ProtocolVersion::V1_1)
        .build()
        .unwrap();
    let rpc_neg_err = ax_rpc
        .subscribe_to_task_from_generation(tid.0.clone(), -5)
        .await
        .expect_err("JSON-RPC negative lastSeenGeneration must fail");
    assert!(
        matches!(rpc_neg_err, ClientError::Protocol(ref e) if e.code == ErrorCode::InvalidParams),
        "JSON-RPC expected InvalidParams, got {rpc_neg_err:?}"
    );

    // Verify REST client HTTP verb selection on the wire:
    let seen_methods: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let probe_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let probe_addr = probe_listener.local_addr().unwrap();
    let seen_clone = Arc::clone(&seen_methods);
    let _probe = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = probe_listener.accept().await else {
                break;
            };
            let seen = Arc::clone(&seen_clone);
            tokio::spawn(async move {
                let io = hyper_util::rt::TokioIo::new(stream);
                let svc = hyper::service::service_fn(move |req: Request<hyper::body::Incoming>| {
                    let seen = Arc::clone(&seen);
                    async move {
                        seen.lock()
                            .unwrap()
                            .push(format!("{} {}", req.method(), req.uri()));
                        let sse = "data: {\"statusUpdate\":{\"taskId\":\"t-1\",\"contextId\":\"c-1\",\"status\":{\"state\":\"TASK_STATE_COMPLETED\"}}}\n\n";
                        Ok::<_, std::convert::Infallible>(
                            hyper::Response::builder()
                                .status(200)
                                .header("content-type", "text/event-stream")
                                .body(Full::new(Bytes::from(sse)))
                                .unwrap(),
                        )
                    }
                });
                let _ = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new())
                    .serve_connection(io, svc)
                    .await;
            });
        }
    });

    let c11 = ClientBuilder::new(format!("http://{probe_addr}"))
        .with_protocol_binding("HTTP+JSON")
        .with_protocol_version(ProtocolVersion::V1_1)
        .build()
        .unwrap();
    let mut s = c11
        .subscribe_to_task_from_generation("t-1", 5)
        .await
        .unwrap();
    let _ = s.next().await;

    let c10 = ClientBuilder::new(format!("http://{probe_addr}"))
        .with_protocol_binding("HTTP+JSON")
        .with_protocol_version(ProtocolVersion::V1_0)
        .build()
        .unwrap();
    let mut s = c10.subscribe_to_task("t-1").await.unwrap();
    let _ = s.next().await;

    let c11_post = ClientBuilder::new(format!("http://{probe_addr}"))
        .with_protocol_binding("HTTP+JSON")
        .with_protocol_version(ProtocolVersion::V1_1)
        .with_subscribe_method(SubscribeMethod::PostOnly)
        .build()
        .unwrap();
    let mut s = c11_post.subscribe_to_task("t-1").await.unwrap();
    let _ = s.next().await;

    let recorded = seen_methods.lock().unwrap().clone();
    assert_eq!(recorded.len(), 3, "{recorded:?}");
    assert!(
        recorded[0].starts_with("GET /tasks/t-1:subscribe?lastSeenGeneration=5"),
        "v1.1 default must use GET with ?lastSeenGeneration=N: {}",
        recorded[0]
    );
    assert!(
        recorded[1].starts_with("POST /tasks/t-1:subscribe"),
        "v1.0 default must use POST: {}",
        recorded[1]
    );
    assert!(
        recorded[2].starts_with("POST /tasks/t-1:subscribe"),
        "explicit PostOnly override must win on v1.1: {}",
        recorded[2]
    );
}

// ── Pillar 9: Push protocol_version persistence + per-version formatting ─────

#[tokio::test]
async fn push_protocol_version_persistence_and_per_version_webhook_delivery() {
    // 1. Verify protocol_version round-trips through InMemory, SQLite, AND AEAD-sealed SQLite!
    let sqlite_push = SqlitePushConfigStore::new("sqlite::memory:").await.unwrap();
    let cipher = Arc::new(Aes256GcmCipher::new("k-push", [0x42; 32]).unwrap());
    let sealed_sqlite = SqlitePushConfigStore::new("sqlite::memory:")
        .await
        .unwrap()
        .with_cipher(cipher);
    let push_stores: Vec<(&str, Arc<dyn PushConfigStore>)> = vec![
        ("in_memory", Arc::new(InMemoryPushConfigStore::new())),
        ("sqlite", Arc::new(sqlite_push)),
        ("sealed_sqlite", Arc::new(sealed_sqlite)),
    ];
    for (label, store) in push_stores {
        let mut cfg = TaskPushNotificationConfig::new("t-pv", "https://hooks.example.com/v11");
        cfg.id = Some("cfg-pv".to_owned());
        cfg.protocol_version = Some("1.1".to_owned());
        let saved = store.set(cfg).await.expect(label);
        assert_eq!(saved.protocol_version.as_deref(), Some("1.1"), "{label}");
        let loaded = store.get("t-pv", "cfg-pv").await.unwrap().unwrap();
        assert_eq!(loaded.protocol_version.as_deref(), Some("1.1"), "{label}");
    }

    // 2. End-to-end webhook payload formatting for 1.1, 1.0, and bare v0.3 Task (when compat-v0 enabled)!
    let (hook_11_url, hook_11_events, _h11) = spawn_webhook_collector().await;
    let (hook_10_url, hook_10_events, _h10) = spawn_webhook_collector().await;
    #[cfg(feature = "compat-v0")]
    let (hook_03_url, hook_03_events, _h03) = spawn_webhook_collector().await;

    let push_store = Arc::new(SqlitePushConfigStore::new("sqlite::memory:").await.unwrap());
    let sender = HttpPushSender::new().allow_private_urls().allow_http();
    let handler = Arc::new(
        RequestHandlerBuilder::new(Part2Executor::new(false))
            .with_agent_card(make_card("http://127.0.0.1:0", false, true))
            .with_push_config_store_arc(Arc::clone(&push_store) as Arc<dyn PushConfigStore>)
            .with_push_sender(sender)
            .build()
            .unwrap(),
    );

    let mut cfg11 = TaskPushNotificationConfig::for_url(hook_11_url);
    cfg11.protocol_version = Some("1.1".to_owned());
    let resp = handler
        .on_send_message(
            MessageSendParams::new(Message::user_text("m-push-open", "live-mode"))
                .with_configuration(
                    SendMessageConfiguration::new()
                        .with_return_immediately(true)
                        .with_task_push_notification_config(cfg11),
                ),
            false,
            None,
        )
        .await
        .unwrap();
    let task_id = match resp {
        a2a_protocol_server::SendMessageResult::Response(SendMessageResponse::Task(t)) => t.id,
        _ => panic!("expected Task"),
    };

    let mut cfg10 = TaskPushNotificationConfig::new(task_id.0.clone(), hook_10_url);
    cfg10.protocol_version = Some("1.0".to_owned());
    handler.on_create_push_config(cfg10, None).await.unwrap();

    #[cfg(feature = "compat-v0")]
    {
        let mut cfg03 = TaskPushNotificationConfig::new(task_id.0.clone(), hook_03_url);
        cfg03.protocol_version = Some("0.3".to_owned());
        handler.on_create_push_config(cfg03, None).await.unwrap();
    }

    tokio::time::sleep(Duration::from_millis(80)).await;

    let mut bad = Message::user_text("m-push-bad", "REJECT_ME");
    bad.task_id = Some(task_id.clone());
    let _ = handler
        .on_send_live_http(StreamRequest::request(MessageSendParams::new(bad)), None)
        .await
        .unwrap();

    let mut mid = Message::user_text("m-push-mid", "hello-mid");
    mid.task_id = Some(task_id.clone());
    let _ = handler
        .on_send_live_http(StreamRequest::request(MessageSendParams::new(mid)), None)
        .await
        .unwrap();

    let mut done = Message::user_text("m-push-done", "done");
    done.task_id = Some(task_id.clone());
    let _ = handler
        .on_send_live_http(StreamRequest::request(MessageSendParams::new(done)), None)
        .await
        .unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let got_11 = hook_11_events.lock().unwrap().iter().any(|(_, v)| {
            v.pointer("/statusUpdate/status/state")
                .and_then(|s| s.as_str())
                == Some("TASK_STATE_COMPLETED")
        });
        let got_10 = hook_10_events.lock().unwrap().iter().any(|(_, v)| {
            v.pointer("/statusUpdate/status/state")
                .and_then(|s| s.as_str())
                == Some("TASK_STATE_COMPLETED")
        });
        #[cfg(feature = "compat-v0")]
        let got_03 =
            hook_03_events.lock().unwrap().iter().any(|(_, v)| {
                v.pointer("/status/state").and_then(|s| s.as_str()) == Some("completed")
            });
        #[cfg(not(feature = "compat-v0"))]
        let got_03 = true;

        if got_11 && got_10 && got_03 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for push webhooks"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    let evs11 = hook_11_events.lock().unwrap().clone();
    assert!(
        evs11.iter().any(|(_, v)| v.get("messageUpdate").is_some()),
        "1.1 webhook must receive messageUpdate: {evs11:?}"
    );
    assert!(
        !evs11.iter().any(|(_, v)| v.get("error").is_some()),
        "StreamError must never be pushed to webhooks: {evs11:?}"
    );

    let evs10 = hook_10_events.lock().unwrap().clone();
    assert!(
        !evs10.iter().any(|(_, v)| v.get("messageUpdate").is_some()),
        "1.0 webhook must suppress messageUpdate: {evs10:?}"
    );
    assert!(
        !evs10.iter().any(|(_, v)| v.get("error").is_some()),
        "1.0 webhook must never see StreamError: {evs10:?}"
    );

    #[cfg(feature = "compat-v0")]
    {
        let evs03 = hook_03_events.lock().unwrap().clone();
        assert!(!evs03.is_empty());
        for (ct, payload) in &evs03 {
            assert_eq!(
                ct.as_deref(),
                Some("application/json"),
                "0.3 bare Task webhook must use application/json"
            );
            assert_eq!(
                payload.get("kind").and_then(|v| v.as_str()),
                Some("task"),
                "0.3 webhook must be bare v0.3 Task JSON with kind='task': {payload}"
            );
            assert!(
                payload.get("statusUpdate").is_none()
                    && payload.get("messageUpdate").is_none()
                    && payload.get("error").is_none(),
                "0.3 webhook must not be wrapped in StreamResponse: {payload}"
            );
            let state = payload
                .pointer("/status/state")
                .and_then(|s| s.as_str())
                .unwrap();
            assert!(
                state.chars().all(|c| c.is_ascii_lowercase() || c == '-'),
                "0.3 webhook state must be kebab-case: {state}"
            );
        }
    }
}

// ── Pillar 10: Discovery (Accept media type, GET /, /.well-known/ai-catalog.json)

#[tokio::test]
async fn discovery_agent_card_media_type_root_get_and_ai_catalog() {
    let base_card = make_card("http://127.0.0.1:0", true, false);
    let custom_catalog = AiCatalog::new(vec![
        AiCatalogEntry::agent_card_inline("urn:a2a:agent:inline", &base_card).unwrap(),
        AiCatalogEntry::agent_card_url("urn:a2a:agent:remote", "/.well-known/agent-card.json"),
    ])
    .with_host(AiCatalogHost::new("Example Host", "did:web:example.com"));

    let handler = Arc::new(
        RequestHandlerBuilder::new(Part2Executor::new(false))
            .with_agent_card(base_card)
            .with_ai_catalog(custom_catalog)
            .build()
            .unwrap(),
    );

    let dcfg = DispatchConfig::default()
        .with_supported_versions([ProtocolVersion::V1_0, ProtocolVersion::V1_1]);

    let rest_bound = Server::bind("127.0.0.1:0").await.unwrap();
    let rest_addr = rest_bound.local_addr().unwrap();
    let _r = tokio::spawn(rest_bound.serve_with_shutdown(
        RestDispatcher::with_config(Arc::clone(&handler), dcfg.clone()),
        std::future::pending(),
    ));

    let jrpc_bound = Server::bind("127.0.0.1:0").await.unwrap();
    let jrpc_addr = jrpc_bound.local_addr().unwrap();
    let _j = tokio::spawn(jrpc_bound.serve_with_shutdown(
        JsonRpcDispatcher::with_config(Arc::clone(&handler), dcfg.clone()),
        std::future::pending(),
    ));

    let comb_bound = Server::bind("127.0.0.1:0").await.unwrap();
    let comb_addr = comb_bound.local_addr().unwrap();
    let _c = tokio::spawn(comb_bound.serve_with_shutdown(
        CombinedDispatcher::with_config(Arc::clone(&handler), dcfg.clone()),
        std::future::pending(),
    ));

    let axum_bound = Server::bind("127.0.0.1:0").await.unwrap();
    let axum_addr = axum_bound.local_addr().unwrap();
    let _ax = tokio::spawn(axum_bound.serve_with_shutdown(
        A2aRouter::combined_with_config(Arc::clone(&handler), dcfg),
        std::future::pending(),
    ));

    let grpc_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let grpc_addr = grpc_listener.local_addr().unwrap();
    let grpc_disp = GrpcDispatcher::new(
        Arc::clone(&handler),
        GrpcConfig::default()
            .with_supported_versions([ProtocolVersion::V1_0, ProtocolVersion::V1_1]),
    );
    let _g = tokio::spawn(grpc_disp.serve_with_shutdown(grpc_listener, std::future::pending()));

    for (label, addr) in [
        ("rest", rest_addr),
        ("jsonrpc", jrpc_addr),
        ("combined", comb_addr),
        ("axum", axum_addr),
    ] {
        // 1. Accept: application/a2a-agent-card+json on /.well-known/agent-card.json
        let (st, hdrs, body) = http_raw(
            "GET",
            &format!("http://{addr}/.well-known/agent-card.json"),
            &[("accept", A2A_AGENT_CARD_CONTENT_TYPE)],
            None,
        )
        .await;
        assert_eq!(st, 200, "{label}: {body}");
        assert_eq!(
            hdrs.get("content-type").and_then(|v| v.to_str().ok()),
            Some(A2A_AGENT_CARD_CONTENT_TYPE),
            "{label}: expected negotiated card content-type"
        );
        assert!(body.contains("v11-part2-agent"), "{label}");

        // 2. Accept: application/json stays application/json
        let (st, hdrs, _) = http_raw(
            "GET",
            &format!("http://{addr}/.well-known/agent-card.json"),
            &[("accept", "application/json")],
            None,
        )
        .await;
        assert_eq!(st, 200, "{label}");
        assert_eq!(
            hdrs.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/json"),
            "{label}"
        );

        // 3. Root GET / serves the public Agent Card (with Accept negotiation too!)
        let (st, hdrs, body) = http_raw(
            "GET",
            &format!("http://{addr}/"),
            &[("accept", A2A_AGENT_CARD_CONTENT_TYPE)],
            None,
        )
        .await;
        assert_eq!(st, 200, "{label}: GET / must serve public Agent Card");
        assert_eq!(
            hdrs.get("content-type").and_then(|v| v.to_str().ok()),
            Some(A2A_AGENT_CARD_CONTENT_TYPE),
            "{label}"
        );
        assert!(body.contains("v11-part2-agent"), "{label}");

        // 4. Client resolve_agent_card works against application/a2a-agent-card+json
        let card = resolve_agent_card_with_options(
            &format!("http://{addr}"),
            &CardFetchOptions::default(),
        )
        .await
        .expect(label);
        assert_eq!(card.name, "v11-part2-agent", "{label}");

        // 5. /.well-known/ai-catalog.json server + client resolution (inline + URL entries!)
        let catalog = resolve_ai_catalog(&format!("http://{addr}"))
            .await
            .expect(label);
        assert_eq!(catalog.entries.len(), 2, "{label}");
        assert_eq!(
            catalog
                .host
                .as_ref()
                .and_then(|h| h.display_name.as_deref()),
            Some("Example Host"),
            "{label}"
        );
        let cards = resolve_agent_cards_from_catalog(
            &catalog,
            Some(&format!("http://{addr}")),
            &CardFetchOptions::default(),
        )
        .await
        .expect(label);
        assert_eq!(cards.len(), 2, "{label}");
        assert_eq!(cards[0].0, "urn:a2a:agent:inline", "{label}");
        assert_eq!(cards[0].1.name, "v11-part2-agent", "{label}");
        assert_eq!(cards[1].0, "urn:a2a:agent:remote", "{label}");
        assert_eq!(cards[1].1.name, "v11-part2-agent", "{label}");
    }

    // Verify gRPC listener serves /.well-known/ai-catalog.json and negotiates Accept on card!
    let (st, hdrs, body) = http_raw(
        "GET",
        &format!("http://{grpc_addr}/.well-known/agent-card.json"),
        &[("accept", A2A_AGENT_CARD_CONTENT_TYPE)],
        None,
    )
    .await;
    assert_eq!(st, 200, "grpc card: {body}");
    assert_eq!(
        hdrs.get("content-type").and_then(|v| v.to_str().ok()),
        Some(A2A_AGENT_CARD_CONTENT_TYPE)
    );
    let (st, _, body) = http_raw(
        "GET",
        &format!("http://{grpc_addr}{AI_CATALOG_PATH}"),
        &[(A2A_VERSION_HEADER, "1.1")],
        None,
    )
    .await;
    assert_eq!(st, 200, "grpc ai-catalog: {body}");
    assert!(body.contains("urn:a2a:agent:inline"), "{body}");
}

// ── Adversarial Regression Suite (Review Hardening) ──────────────────────────

/// Holds a running turn open without draining its inbox, so a bounded inbox
/// fills up deterministically for testing atomic `OVERLOADED` live rejections.
struct SlowInboxExecutor {
    release: Arc<tokio::sync::Notify>,
}

impl AgentExecutor for SlowInboxExecutor {
    fn execute<'a>(
        &'a self,
        ctx: &'a RequestContext,
        queue: &'a dyn EventQueueWriter,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            emit_status_text(ctx, queue, TaskState::Working, "holding-inbox").await?;
            tokio::select! {
                () = ctx.cancellation_token.cancelled() => {
                    emit_status_text(ctx, queue, TaskState::Canceled, "canceled").await
                }
                () = self.release.notified() => {
                    emit_status_text(ctx, queue, TaskState::Completed, "released").await
                }
            }
        })
    }
}

#[tokio::test]
async fn adversarial_live_running_turn_atomicity_inbox_full_and_artifact_caps() {
    let release = Arc::new(tokio::sync::Notify::new());
    let push_store = Arc::new(InMemoryPushConfigStore::new());
    let limits = a2a_protocol_server::HandlerLimits::default()
        .with_max_artifacts_per_task(2)
        .with_max_parts_per_artifact(2);
    #[allow(deprecated)]
    let steering = a2a_protocol_server::SteeringConfig::default().with_inbox_capacity(1);
    #[allow(deprecated)]
    let handler = Arc::new(
        RequestHandlerBuilder::new(SlowInboxExecutor {
            release: Arc::clone(&release),
        })
        .with_agent_card(make_card("http://127.0.0.1:0", true, true))
        .with_handler_limits(limits)
        .with_steering(steering)
        .with_push_config_store_arc(Arc::clone(&push_store) as Arc<dyn PushConfigStore>)
        .with_push_sender(HttpPushSender::new().allow_private_urls().allow_http())
        .build()
        .unwrap(),
    );

    let dcfg = DispatchConfig::default()
        .with_supported_versions([ProtocolVersion::V1_0, ProtocolVersion::V1_1]);
    let bound = Server::bind("127.0.0.1:0").await.unwrap();
    let addr = bound.local_addr().unwrap();
    let _srv = tokio::spawn(bound.serve_with_shutdown(
        RestDispatcher::with_config(Arc::clone(&handler), dcfg),
        std::future::pending(),
    ));

    let client = ClientBuilder::new(format!("http://{addr}"))
        .with_protocol_version(ProtocolVersion::V1_1)
        .with_protocol_binding("HTTP+JSON")
        .build()
        .unwrap();

    // Open a live task and wait for WORKING.
    let session = client
        .send_live_message(StreamRequest::request(MessageSendParams::new(
            Message::user_text("atom-open", "start"),
        )))
        .await
        .unwrap();
    let (uplink, mut downlink) = session.split();
    let task = match downlink.next().await.unwrap().unwrap() {
        StreamResponse::Task(t) => t,
        other => panic!("expected Task, got {other:?}"),
    };
    let _working = downlink.next().await.unwrap().unwrap();

    // 1. Multi-item artifact_updates batch where item 2 exceeds max_parts_per_artifact (2):
    //    MUST fail atomically with StreamError("INVALID_PARAMS") and NOT persist item 1 or advance generation!
    let gen_before_caps = client
        .get_task(TaskQueryParams::new(task.id.0.clone()))
        .await
        .unwrap()
        .generation;
    let a1 = TaskArtifactUpdateEvent::new(
        task.id.clone(),
        task.context_id.clone(),
        Artifact::new("cap-art", vec![Part::text("p1"), Part::text("p2")]),
    );
    let a2_overflow = TaskArtifactUpdateEvent::new(
        task.id.clone(),
        task.context_id.clone(),
        Artifact::new("cap-art", vec![Part::text("p3-overflow")]),
    )
    .with_append(true);
    let cap_resp = uplink
        .send_message(MessageSendParams::artifact_updates(vec![a1, a2_overflow]))
        .await
        .unwrap()
        .expect("HTTP uplink StreamResponse");
    match cap_resp {
        StreamResponse::Error(se) => {
            assert_eq!(se.code, "INVALID_PARAMS");
            assert_eq!(se.reference_id.as_deref(), Some("cap-art"));
        }
        other => panic!("expected StreamError on parts cap overflow, got {other:?}"),
    }
    let after_cap = client
        .get_task(TaskQueryParams::new(task.id.0.clone()))
        .await
        .unwrap();
    assert_eq!(after_cap.generation, gen_before_caps);
    assert!(
        after_cap.artifacts.as_deref().unwrap_or(&[]).is_empty(),
        "atomic batch rejection must not persist item 1"
    );

    // 2. Fill the capacity-1 inbox with one valid uplink.
    let mut fill_msg = Message::user_text("atom-fill", "fills-slot");
    fill_msg.task_id = Some(task.id.clone());
    let fill_resp = uplink
        .send_message(MessageSendParams::new(fill_msg))
        .await
        .unwrap()
        .expect("fill ack");
    assert!(matches!(fill_resp, StreamResponse::Task(_)));
    let gen_after_fill = client
        .get_task(TaskQueryParams::new(task.id.0.clone()))
        .await
        .unwrap()
        .generation;

    // 3. Second uplink while inbox is FULL, carrying an inline push config:
    //    MUST return StreamError without advancing generation OR storing the push config!
    let mut overflow_msg = Message::user_text("atom-overflow", "must-not-mutate");
    overflow_msg.task_id = Some(task.id.clone());
    let mut inline_push =
        TaskPushNotificationConfig::new(task.id.0.clone(), "http://127.0.0.1:9/rejected");
    inline_push.id = Some("must-not-exist".to_owned());
    let overflow_params = MessageSendParams::new(overflow_msg).with_configuration(
        SendMessageConfiguration::new().with_task_push_notification_config(inline_push),
    );
    let overflow_resp = uplink
        .send_message(overflow_params)
        .await
        .unwrap()
        .expect("overflow StreamError");
    match overflow_resp {
        StreamResponse::Error(se) => {
            assert_eq!(se.reference_id.as_deref(), Some("atom-overflow"));
        }
        other => panic!("expected StreamError on full inbox, got {other:?}"),
    }
    let gen_after_overflow = client
        .get_task(TaskQueryParams::new(task.id.0.clone()))
        .await
        .unwrap()
        .generation;
    assert_eq!(
        gen_after_overflow, gen_after_fill,
        "full inbox StreamError MUST NOT advance generation"
    );
    assert!(
        push_store.list(&task.id.0).await.unwrap().is_empty(),
        "rejected live uplink MUST NOT register inline push config"
    );

    release.notify_one();
    while let Some(ev) = downlink.next().await {
        let ev = ev.unwrap();
        assert!(
            !matches!(ev, StreamResponse::MessageUpdate(ref mu) if mu.message.id.0 == "atom-overflow"),
            "rejected full-inbox message must never be broadcast to downlink"
        );
    }
}

#[tokio::test]
async fn adversarial_websocket_duplex_existing_task_opening_error_and_multitenant_live() {
    let handler = Arc::new(
        RequestHandlerBuilder::new(Part2Executor::new(false))
            .with_agent_card(make_card("http://127.0.0.1:0", true, false))
            .build()
            .unwrap(),
    );
    let versions = vec![ProtocolVersion::V1_0, ProtocolVersion::V1_1];

    let grpc_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let grpc_addr = grpc_listener.local_addr().unwrap();
    let _g = tokio::spawn(
        GrpcDispatcher::new(
            Arc::clone(&handler),
            GrpcConfig::default().with_supported_versions(versions.clone()),
        )
        .serve_with_shutdown(grpc_listener, std::future::pending()),
    );

    let ws_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = ws_listener.local_addr().unwrap();
    let _w = tokio::spawn(
        Arc::new(
            WebSocketDispatcher::new(Arc::clone(&handler))
                .with_supported_versions(versions.clone()),
        )
        .serve_with_shutdown(ws_listener, std::future::pending()),
    );

    let dcfg = DispatchConfig::default().with_supported_versions(versions);
    let rest_bound = Server::bind("127.0.0.1:0").await.unwrap();
    let rest_addr = rest_bound.local_addr().unwrap();
    let _r = tokio::spawn(rest_bound.serve_with_shutdown(
        RestDispatcher::with_config(Arc::clone(&handler), dcfg.clone()),
        std::future::pending(),
    ));

    let axum_bound = Server::bind("127.0.0.1:0").await.unwrap();
    let axum_addr = axum_bound.local_addr().unwrap();
    let _a = tokio::spawn(axum_bound.serve_with_shutdown(
        A2aRouter::with_config(Arc::clone(&handler), dcfg),
        std::future::pending(),
    ));

    // 1. WebSocket opening with empty payload delivers StreamError AND closes cleanly (no hang!).
    let ws_transport = WebSocketTransport::connect_with_config(
        format!("ws://{ws_addr}/"),
        WebSocketTransportConfig::default()
            .with_protocol_version(ProtocolVersion::V1_1)
            .with_request_timeout(Duration::from_secs(5)),
    )
    .await
    .unwrap();
    let ws_client = ClientBuilder::new(format!("ws://{ws_addr}/"))
        .with_protocol_version(ProtocolVersion::V1_1)
        .with_custom_transport(ws_transport)
        .build()
        .unwrap();

    let empty_req: StreamRequest = serde_json::from_value(serde_json::json!({})).unwrap();
    let mut err_session = ws_client.send_live_message(empty_req).await.unwrap();
    let first = tokio::time::timeout(Duration::from_secs(2), err_session.next())
        .await
        .expect("opening StreamError must not time out")
        .unwrap()
        .unwrap();
    assert!(matches!(first, StreamResponse::Error(se) if se.code == "UNSUPPORTED_REQUEST"));
    let second = tokio::time::timeout(Duration::from_secs(2), err_session.next())
        .await
        .expect("WS opening StreamError must terminate cleanly");
    assert!(
        second.is_none(),
        "expected stream end after opening StreamError"
    );

    // 2. WebSocket opening with `request` naming an existing INPUT_REQUIRED task
    //    continues the task and streams downlink through Completed!
    let parked = match ws_client
        .send_message(MessageSendParams::new(Message::user_text(
            "ws-park", "two-turn",
        )))
        .await
        .unwrap()
    {
        SendMessageResponse::Task(t) => t,
        other => panic!("expected Task, got {other:?}"),
    };
    assert_eq!(parked.status.state, TaskState::InputRequired);
    let mut cont_msg = Message::user_text("ws-cont-live", "finish-over-ws");
    cont_msg.task_id = Some(parked.id.clone());
    cont_msg.context_id = Some(parked.context_id.clone());
    let mut ws_cont = ws_client
        .send_live_message(StreamRequest::request(MessageSendParams::new(cont_msg)))
        .await
        .unwrap();
    let mut saw_completed = false;
    while let Some(ev) = tokio::time::timeout(Duration::from_secs(3), ws_cont.next())
        .await
        .expect("WS existing-task live exchange must stream and terminate")
    {
        if matches!(ev.unwrap(), StreamResponse::StatusUpdate(su) if su.status.state == TaskState::Completed)
        {
            saw_completed = true;
        }
    }
    assert!(
        saw_completed,
        "WS live exchange opened with existing taskId must stream to Completed"
    );

    // 3. Multi-tenant A2aClient::send_live_message automatically stamps `tenant`
    //    onto subsequent uplinks across REST and gRPC, and rejects cross-tenant uplinks!
    let rest_acme = Arc::new(
        ClientBuilder::new(format!("http://{rest_addr}"))
            .with_protocol_version(ProtocolVersion::V1_1)
            .with_protocol_binding("HTTP+JSON")
            .with_tenant("acme")
            .build()
            .unwrap(),
    );
    let rest_sess = rest_acme
        .send_live_message(StreamRequest::request(MessageSendParams::new(
            Message::user_text("t-rest-open", "live-mode"),
        )))
        .await
        .unwrap();
    let (rest_up, mut rest_down) = rest_sess.split();
    let rest_tid = match rest_down.next().await.unwrap().unwrap() {
        StreamResponse::Task(t) => t.id,
        other => panic!("expected Task, got {other:?}"),
    };
    let _ = rest_down.next().await.unwrap().unwrap();
    // Send follow-up WITHOUT manually setting tenant -> TenantBoundLiveUplink stamps "acme"!
    let mut rest_done = Message::user_text("t-rest-done", "done");
    rest_done.task_id = Some(rest_tid);
    let ack = rest_up
        .send_message(MessageSendParams::new(rest_done))
        .await
        .unwrap()
        .expect("REST tenant uplink ack");
    assert!(matches!(ack, StreamResponse::Task(_)));
    let mut rest_done_seen = false;
    while let Some(ev) = rest_down.next().await {
        if matches!(ev.unwrap(), StreamResponse::StatusUpdate(su) if su.status.state == TaskState::Completed)
        {
            rest_done_seen = true;
        }
    }
    assert!(
        rest_done_seen,
        "multi-tenant REST live uplink routed cleanly"
    );

    // Same on gRPC + verify cross-tenant duplex mismatch is rejected with StreamError!
    let grpc_t = GrpcTransport::connect_with_config(
        format!("http://{grpc_addr}"),
        GrpcTransportConfig::default().with_protocol_version(ProtocolVersion::V1_1),
    )
    .await
    .unwrap();
    let grpc_acme = ClientBuilder::new(format!("http://{grpc_addr}"))
        .with_protocol_version(ProtocolVersion::V1_1)
        .with_tenant("acme")
        .with_custom_transport(grpc_t)
        .build()
        .unwrap();
    let grpc_sess = grpc_acme
        .send_live_message(StreamRequest::request(MessageSendParams::new(
            Message::user_text("t-grpc-open", "live-mode"),
        )))
        .await
        .unwrap();
    let (grpc_up, mut grpc_down) = grpc_sess.split();
    let grpc_tid = match grpc_down.next().await.unwrap().unwrap() {
        StreamResponse::Task(t) => t.id,
        other => panic!("expected Task, got {other:?}"),
    };
    let _ = grpc_down.next().await.unwrap().unwrap();
    // Verify server-side cross-tenant mismatch on a gRPC duplex exchange returns
    // caller-only StreamError("INVALID_PARAMS") without terminating the stream!
    let mut wrong_tenant_msg = Message::user_text("t-grpc-cross", "hijack");
    wrong_tenant_msg.task_id = Some(grpc_tid.clone());
    let mut wrong_tenant_params = MessageSendParams::new(wrong_tenant_msg);
    wrong_tenant_params.tenant = Some("other-tenant".to_owned());
    let mut wrong_req = StreamRequest::request(wrong_tenant_params);
    wrong_req.tenant = Some("other-tenant".to_owned());
    grpc_up.send(wrong_req).await.unwrap();
    let grpc_cross_err = grpc_down.next().await.unwrap().unwrap();
    assert!(
        matches!(grpc_cross_err, StreamResponse::Error(ref se) if se.code == "INVALID_PARAMS"),
        "gRPC server must reject cross-tenant duplex uplink with StreamError(INVALID_PARAMS), got {grpc_cross_err:?}"
    );

    // Subsequent uplink without manual tenant -> works via TenantBoundLiveUplink!
    let mut grpc_done = Message::user_text("t-grpc-done", "done");
    grpc_done.task_id = Some(grpc_tid.clone());
    grpc_up
        .send_message(MessageSendParams::new(grpc_done))
        .await
        .unwrap();
    let mut grpc_done_seen = false;
    while let Some(ev) = grpc_down.next().await {
        if matches!(ev.unwrap(), StreamResponse::StatusUpdate(su) if su.status.state == TaskState::Completed)
        {
            grpc_done_seen = true;
        }
    }
    assert!(
        grpc_done_seen,
        "multi-tenant gRPC live uplink routed cleanly"
    );

    // Server-side cross-tenant duplex enforcement over WebSocket: open with
    // tenant "acme", then send an uplink naming "other-tenant" -> caller-only
    // StreamError("INVALID_PARAMS"), exchange stays open and finishes cleanly!
    let mut ws_acme_open = StreamRequest::request(MessageSendParams::new(Message::user_text(
        "ws-t-open",
        "live-mode",
    )));
    ws_acme_open.tenant = Some("acme".to_owned());
    let ws_acme_sess = ws_client.send_live_message(ws_acme_open).await.unwrap();
    let (ws_acme_up, mut ws_acme_down) = ws_acme_sess.split();
    let ws_acme_tid = match ws_acme_down.next().await.unwrap().unwrap() {
        StreamResponse::Task(t) => t.id,
        other => panic!("expected Task, got {other:?}"),
    };
    let _ = ws_acme_down.next().await.unwrap().unwrap();
    let mut cross_msg = Message::user_text("ws-t-cross", "hijack");
    cross_msg.task_id = Some(ws_acme_tid.clone());
    let mut cross_req = StreamRequest::request(MessageSendParams::new(cross_msg));
    cross_req.tenant = Some("other-tenant".to_owned());
    ws_acme_up.send(cross_req).await.unwrap();
    let cross_err = ws_acme_down.next().await.unwrap().unwrap();
    assert!(
        matches!(cross_err, StreamResponse::Error(ref se) if se.code == "INVALID_PARAMS"),
        "server must reject cross-tenant duplex uplink with StreamError(INVALID_PARAMS), got {cross_err:?}"
    );
    // Omitted tenant on subsequent uplink inherits bound tenant "acme" and completes!
    let mut ws_acme_done = Message::user_text("ws-t-done", "done");
    ws_acme_done.task_id = Some(ws_acme_tid);
    ws_acme_up
        .send_message(MessageSendParams::new(ws_acme_done))
        .await
        .unwrap();
    let mut ws_acme_completed = false;
    while let Some(ev) = ws_acme_down.next().await {
        if matches!(ev.unwrap(), StreamResponse::StatusUpdate(su) if su.status.state == TaskState::Completed)
        {
            ws_acme_completed = true;
        }
    }
    assert!(
        ws_acme_completed,
        "WS duplex uplink inheriting bound tenant must complete cleanly"
    );

    // 4. Axum empty-body POST /message:live fails open with StreamResponse::Error
    //    AND REST POST /tasks/{id}:subscribe accepts ProtoJSON string lastSeenGeneration!
    let (st, _, body) = http_raw(
        "POST",
        &format!("http://{axum_addr}/message:live"),
        &[
            ("content-type", "application/a2a+json"),
            (A2A_VERSION_HEADER, "1.1"),
        ],
        Some(String::new()),
    )
    .await;
    assert_eq!(st, 200, "Axum empty POST /message:live: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["error"]["code"], "UNSUPPORTED_REQUEST");

    // Verify RFC 9110 §12.5.5 Vary: Accept is always present on Agent Card (even for application/json).
    let (st, hdrs, _) = http_raw(
        "GET",
        &format!("http://{rest_addr}/.well-known/agent-card.json"),
        &[("accept", "application/json")],
        None,
    )
    .await;
    assert_eq!(st, 200);
    let vary = hdrs.get("vary").and_then(|v| v.to_str().ok()).unwrap_or("");
    assert!(
        vary.split(',')
            .any(|t| t.trim().eq_ignore_ascii_case("Accept")),
        "Agent Card response must carry Vary: Accept even for application/json, got: {vary:?}"
    );

    // Verify REST POST /tasks/{id}:subscribe accepts ProtoJSON string-encoded lastSeenGeneration!
    let parked_rest = match rest_acme
        .send_message(MessageSendParams::new(Message::user_text(
            "str-lsg",
            "multi-events",
        )))
        .await
        .unwrap()
    {
        SendMessageResponse::Task(t) => t,
        other => panic!("expected Task, got {other:?}"),
    };
    let rest_acme_done = Arc::clone(&rest_acme);
    let tid_done = parked_rest.id.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        let mut m = Message::user_text("str-lsg-done", "done");
        m.task_id = Some(tid_done);
        let _ = rest_acme_done.send_message(MessageSendParams::new(m)).await;
    });
    let (st, _, sse_body) = http_raw(
        "POST",
        &format!(
            "http://{rest_addr}/acme/tasks/{}:subscribe",
            parked_rest.id.0
        ),
        &[
            ("content-type", "application/a2a+json"),
            ("accept", "text/event-stream"),
            (A2A_VERSION_HEADER, "1.1"),
        ],
        Some(r#"{"lastSeenGeneration":"2"}"#.to_owned()),
    )
    .await;
    assert_eq!(
        st, 200,
        "string lastSeenGeneration POST subscribe: {sse_body}"
    );
    assert!(
        sse_body.contains("TASK_STATE_COMPLETED"),
        "resumed stream must reach completion: {sse_body}"
    );

    // 5. v1.1 SendStreamingMessage targeting an actively running task keeps stream open to Completed!
    let run_sess = rest_acme
        .send_live_message(StreamRequest::request(MessageSendParams::new(
            Message::user_text("v11-stream-run-open", "live-mode"),
        )))
        .await
        .unwrap();
    let (run_up, mut run_down) = run_sess.split();
    let run_tid = match run_down.next().await.unwrap().unwrap() {
        StreamResponse::Task(t) => t.id,
        other => panic!("expected Task, got {other:?}"),
    };
    let _ = run_down.next().await.unwrap().unwrap();
    let mut mid_msg = Message::user_text("v11-stream-mid", "ping");
    mid_msg.task_id = Some(run_tid.clone());
    let mut mid_stream = rest_acme
        .stream_message(MessageSendParams::new(mid_msg))
        .await
        .unwrap();
    let mid_first = mid_stream.next().await.unwrap().unwrap();
    assert!(
        matches!(mid_first, StreamResponse::Task(ref t) if t.status.state == TaskState::Working)
    );
    // Now finish the task via uplink: `mid_stream` MUST stay subscribed and observe Completed!
    let mut done_run = Message::user_text("v11-stream-done", "done");
    done_run.task_id = Some(run_tid);
    let _ = run_up
        .send_message(MessageSendParams::new(done_run))
        .await
        .unwrap();
    let mut mid_saw_completed = false;
    while let Some(ev) = tokio::time::timeout(Duration::from_secs(3), mid_stream.next())
        .await
        .expect("v1.1 stream_message on running task must reach Completed")
    {
        if matches!(ev.unwrap(), StreamResponse::StatusUpdate(su) if su.status.state == TaskState::Completed)
        {
            mid_saw_completed = true;
        }
    }
    assert!(
        mid_saw_completed,
        "v1.1 SendStreamingMessage delivered to a running task must stay subscribed until Completed"
    );

    // 6. PR #2611: artifact-only request where item 2 omits taskId MUST be rejected with InvalidParams!
    let bad_batch = MessageSendParams::artifact_updates(vec![
        TaskArtifactUpdateEvent::new(
            parked_rest.id.clone(),
            parked_rest.context_id.clone(),
            Artifact::new("ok-1", vec![Part::text("a")]),
        ),
        TaskArtifactUpdateEvent::new("", "", Artifact::new("missing-tid", vec![Part::text("b")])),
    ]);
    let batch_err = rest_acme
        .send_message(bad_batch.clone())
        .await
        .expect_err("artifact-only item 2 missing taskId must be rejected");
    assert!(
        matches!(
            batch_err,
            ClientError::UnexpectedStatus { status: 400, ref body, .. }
                if body.contains("INVALID_PARAMS") && body.contains("artifactUpdates[1].taskId")
        ),
        "expected HTTP 400 INVALID_PARAMS on artifactUpdates[1].taskId, got {batch_err:?}"
    );
    let grpc_batch_err = grpc_acme
        .send_message(bad_batch)
        .await
        .expect_err("gRPC artifact-only item 2 missing taskId must be rejected");
    assert!(
        matches!(
            grpc_batch_err,
            ClientError::Protocol(ref e) if e.code == ErrorCode::InvalidParams
        ),
        "expected gRPC InvalidParams, got {grpc_batch_err:?}"
    );
}
