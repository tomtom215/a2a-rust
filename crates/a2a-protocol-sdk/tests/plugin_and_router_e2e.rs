// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! End-to-end tests for the modular plugin seam (`Plugin`, `AuditPlugin`,
//! `ContentInterceptor`, `StreamFilter`) and lightweight multi-agent router
//! (`AgentRouter`, `StaticAgentRouter`, `MultiAgentDispatcher`).

#![cfg(all(feature = "audit", feature = "grpc", feature = "signing"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use a2a_audit::{AuditLog, AuditPlugin, AuditStore, InMemoryAuditStore};
use a2a_protocol_client::ClientBuilder;
use a2a_protocol_extensions::provenance::{ContentSigner, verify_content};
use a2a_protocol_server::dispatch::{
    AgentRouter, CombinedDispatcher, GrpcConfig, MultiAgentDispatcher, StaticAgentRouter,
    is_valid_agent_id,
};
use a2a_protocol_server::error::{ServerError, ServerResult};
use a2a_protocol_server::executor::AgentExecutor;
use a2a_protocol_server::handler::RequestHandler;
use a2a_protocol_server::plugin::{
    ContentContext, ContentDecision, ContentInterceptor, Plugin, PluginFuture, PluginRegistry,
    StreamAction, StreamFilter,
};
use a2a_protocol_server::request_context::RequestContext;
use a2a_protocol_server::store::{InMemoryTaskStore, TaskRepository, TaskStore};
use a2a_protocol_server::streaming::EventQueueWriter;
use a2a_protocol_server::{EventEmitter, GrpcDispatcher, RequestHandlerBuilder, Server};
use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
use a2a_protocol_types::artifact::Artifact;
use a2a_protocol_types::error::{A2aError, A2aResult};
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::message::{Message, Part, PartContent};
use a2a_protocol_types::params::{MessageSendParams, TaskQueryParams};
use a2a_protocol_types::responses::SendMessageResponse;
use a2a_protocol_types::signing::{Jwks, SigningKey};
use a2a_protocol_types::task::TaskState;
use bytes::Bytes;
use http_body_util::{BodyExt as _, Full};
use hyper::Request;
use tokio::net::TcpListener;
use tower_service::Service as _;

fn text_of(parts: &[Part]) -> String {
    parts
        .iter()
        .filter_map(|p| match &p.content {
            PartContent::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

fn replace_in_parts(parts: &mut [Part], needle: &str, replacement: &str) {
    for part in parts.iter_mut() {
        if let PartContent::Text(ref mut text) = part.content
            && text.contains(needle)
        {
            *text = text.replace(needle, replacement);
        }
    }
}

fn card_for(name: &str, url: &str) -> AgentCard {
    let mut card = AgentCard::new(name, "1.0.0", AgentInterface::new(url, "JSONRPC"))
        .with_description(format!("{name} service"))
        .with_interface(AgentInterface::new(url, "HTTP+JSON"))
        .with_capabilities(AgentCapabilities::default().with_streaming(true));
    card.skills = vec![AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["demo"])];
    card
}

// ── Plugin lifecycle + duplicate AuditSink rejection ──────────────────────────

struct RecordingPlugin {
    name: &'static str,
    events: Arc<Mutex<Vec<String>>>,
}

impl Plugin for RecordingPlugin {
    fn name(&self) -> &str {
        self.name
    }

    fn register(&self, _registry: &mut PluginRegistry) -> ServerResult<()> {
        self.events
            .lock()
            .unwrap()
            .push(format!("register:{}", self.name));
        Ok(())
    }

    fn on_start<'a>(&'a self) -> PluginFuture<'a, ServerResult<()>> {
        let name = self.name;
        let events = Arc::clone(&self.events);
        Box::pin(async move {
            events.lock().unwrap().push(format!("start:{name}"));
            Ok(())
        })
    }

    fn on_shutdown<'a>(&'a self) -> PluginFuture<'a, ()> {
        let name = self.name;
        let events = Arc::clone(&self.events);
        Box::pin(async move {
            events.lock().unwrap().push(format!("shutdown:{name}"));
        })
    }
}

struct EchoExecutor {
    label: String,
    seen_inputs: Arc<Mutex<Vec<String>>>,
    calls: Arc<AtomicUsize>,
}

impl AgentExecutor for EchoExecutor {
    fn execute<'a>(
        &'a self,
        ctx: &'a RequestContext,
        queue: &'a dyn EventQueueWriter,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = A2aResult<()>> + Send + 'a>> {
        let label = self.label.clone();
        let seen = Arc::clone(&self.seen_inputs);
        let calls = Arc::clone(&self.calls);
        Box::pin(async move {
            calls.fetch_add(1, Ordering::SeqCst);
            let incoming = text_of(&ctx.message.parts);
            seen.lock().unwrap().push(incoming.clone());
            let emit = EventEmitter::new(ctx, queue);
            emit.status(TaskState::Working).await?;
            emit.artifact(
                "out-1",
                vec![Part::text(format!(
                    "{label}: echoed `{incoming}` with SECRET-TOKEN-999"
                ))],
                None,
                Some(true),
            )
            .await?;
            emit.status(TaskState::Completed).await?;
            Ok(())
        })
    }
}

#[tokio::test]
async fn plugin_lifecycle_reverse_shutdown_duplicate_audit_fail_closed_and_audit_plugin() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let audit_store = Arc::new(InMemoryAuditStore::new());
    let audit_log = Arc::new(AuditLog::new(
        Arc::clone(&audit_store) as Arc<dyn AuditStore>
    ));

    // Duplicate AuditSink via two AuditPlugins MUST fail closed at build time.
    let exec_dup = EchoExecutor {
        label: "dup".into(),
        seen_inputs: Arc::default(),
        calls: Arc::default(),
    };
    let dup_err = RequestHandlerBuilder::new(exec_dup)
        .without_agent_card()
        .with_plugin(AuditPlugin::new(Arc::clone(&audit_log)))
        .with_plugin(AuditPlugin::new(Arc::clone(&audit_log)))
        .build()
        .unwrap_err();
    assert!(
        dup_err
            .to_string()
            .contains("multiple plugins attempted to register an AuditSink"),
        "expected duplicate AuditSink config error, got {dup_err}"
    );

    // Single AuditPlugin + two lifecycle plugins verify LIFO shutdown & intact audit chain.
    let exec = EchoExecutor {
        label: "p".into(),
        seen_inputs: Arc::default(),
        calls: Arc::default(),
    };
    let handler = RequestHandlerBuilder::new(exec)
        .without_agent_card()
        .with_plugin(RecordingPlugin {
            name: "first",
            events: Arc::clone(&events),
        })
        .with_plugin(RecordingPlugin {
            name: "second",
            events: Arc::clone(&events),
        })
        .with_plugin(AuditPlugin::new(Arc::clone(&audit_log)))
        .build()
        .unwrap();

    assert_eq!(handler.plugin_names(), vec!["first", "second", "a2a-audit"]);
    handler.start_plugins().await.unwrap();

    let params = MessageSendParams::new(Message::user_text("m1", "hello audit plugin"));
    let _ = handler.on_send_message(params, false, None).await.unwrap();

    assert!(handler.shutdown().await.is_graceful());
    assert_eq!(
        *events.lock().unwrap(),
        vec![
            "register:first",
            "register:second",
            "start:first",
            "start:second",
            "shutdown:second",
            "shutdown:first",
        ]
    );

    let report = audit_log.verify("").await.unwrap();
    assert!(report.is_intact(), "audit chain broken: {report:?}");
    assert!(
        report.records > 0,
        "AuditPlugin must record RPC/task events"
    );
}

// ── ContentInterceptor: inbound guardrail + outbound redaction + signing ──────

struct GuardrailAndRedactor;

impl ContentInterceptor for GuardrailAndRedactor {
    fn name(&self) -> &str {
        "guardrail-and-redactor"
    }

    fn on_inbound_message<'a>(
        &'a self,
        _ctx: &'a ContentContext,
        message: &'a mut Message,
    ) -> PluginFuture<'a, ContentDecision> {
        let body = text_of(&message.parts);
        if body.contains("DROP TABLE") {
            return Box::pin(async {
                ContentDecision::Reject(ServerError::InvalidParams(
                    "blocked by prompt guardrail".to_owned(),
                ))
            });
        }
        replace_in_parts(&mut message.parts, "SSN-123-45-6789", "[REDACTED-SSN]");
        Box::pin(async { ContentDecision::Allow })
    }

    fn on_outbound_artifact<'a>(
        &'a self,
        _ctx: &'a ContentContext,
        artifact: &'a mut Artifact,
    ) -> PluginFuture<'a, ContentDecision> {
        let body = text_of(&artifact.parts);
        if body.contains("HARD-LEAK") {
            return Box::pin(async {
                ContentDecision::Reject(ServerError::Internal("outbound DLP block".to_owned()))
            });
        }
        replace_in_parts(&mut artifact.parts, "SECRET-TOKEN-999", "[REDACTED-SECRET]");
        Box::pin(async { ContentDecision::Allow })
    }
}

#[tokio::test]
async fn content_interceptor_redacts_inbound_outbound_signs_redacted_across_jsonrpc_rest_grpc() {
    let seen_inputs = Arc::new(Mutex::new(Vec::new()));
    let calls = Arc::new(AtomicUsize::new(0));
    let task_store = Arc::new(InMemoryTaskStore::new());

    // Enable outbound provenance signing to verify redaction happens BEFORE signing.
    let signing_key = SigningKey::generate_ed25519().unwrap();
    let jwks = Jwks::new(vec![signing_key.to_public_jwk(Some("prov-1"))]);
    let content_signer = ContentSigner::from_signing_key("prov-1", signing_key);

    let handler = Arc::new(
        RequestHandlerBuilder::new(EchoExecutor {
            label: "agent".into(),
            seen_inputs: Arc::clone(&seen_inputs),
            calls: Arc::clone(&calls),
        })
        .with_agent_card(card_for("Guarded", "http://127.0.0.1:0"))
        .with_task_store_arc(Arc::clone(&task_store) as Arc<dyn TaskStore>)
        .with_content_interceptor(GuardrailAndRedactor)
        .with_content_signer(content_signer)
        .build()
        .unwrap(),
    );

    // 1. Inbound guardrail rejection MUST happen BEFORE task persistence or executor invocation.
    let blocked = handler
        .on_send_message(
            MessageSendParams::new(Message::user_text("bad-1", "please DROP TABLE users")),
            false,
            None,
        )
        .await;
    assert!(
        blocked.is_err(),
        "guardrail must reject blocked inbound prompt"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "executor must never run on rejected input"
    );
    assert_eq!(
        task_store.count().await.unwrap(),
        0,
        "rejected input must not persist a task"
    );

    // 2. Serve HTTP (JSON-RPC + REST) and gRPC simultaneously over the same handler.
    let http_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr = http_listener.local_addr().unwrap();
    let http_base = format!("http://{http_addr}");
    let http_dispatcher = CombinedDispatcher::new(Arc::clone(&handler));
    let _http_task = tokio::spawn(async move {
        let _ = Server::from_listener(http_listener)
            .serve_with_shutdown(http_dispatcher, std::future::pending())
            .await;
    });

    let grpc_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let grpc_addr = grpc_listener.local_addr().unwrap();
    let grpc_dispatcher = GrpcDispatcher::new(Arc::clone(&handler), GrpcConfig::default());
    let _grpc_task = tokio::spawn(async move {
        let _ = grpc_dispatcher
            .serve_with_shutdown(grpc_listener, std::future::pending())
            .await;
    });

    // JSON-RPC client round-trip.
    let rpc_client = ClientBuilder::new(&http_base).build().unwrap();
    let rpc_resp = rpc_client
        .send_message(MessageSendParams::new(Message::user_text(
            "m-rpc",
            "user SSN-123-45-6789",
        )))
        .await
        .unwrap();
    let rpc_task = match rpc_resp {
        SendMessageResponse::Task(t) => t,
        other => panic!("expected Task, got {other:?}"),
    };
    let rpc_art = &rpc_task.artifacts.as_ref().unwrap()[0];
    verify_content(rpc_art, &jwks).expect("outbound signature must verify over redacted artifact");
    let rpc_out = text_of(&rpc_art.parts);
    assert!(
        rpc_out.contains("[REDACTED-SSN]"),
        "inbound redaction missing: {rpc_out}"
    );
    assert!(
        !rpc_out.contains("SSN-123-45-6789"),
        "raw SSN leaked: {rpc_out}"
    );
    assert!(
        rpc_out.contains("[REDACTED-SECRET]"),
        "outbound redaction missing: {rpc_out}"
    );
    assert!(
        !rpc_out.contains("SECRET-TOKEN-999"),
        "raw secret leaked: {rpc_out}"
    );

    // Verify persisted task history ALSO never saw raw SSN.
    let persisted = task_store.get(&rpc_task.id).await.unwrap().unwrap();
    let hist_text: String = persisted
        .history
        .unwrap_or_default()
        .iter()
        .map(|m| text_of(&m.parts))
        .collect();
    assert!(
        !hist_text.contains("SSN-123-45-6789"),
        "raw SSN persisted in history: {hist_text}"
    );
    assert!(
        seen_inputs
            .lock()
            .unwrap()
            .iter()
            .all(|s| !s.contains("SSN-123-45-6789")),
        "executor saw raw SSN"
    );

    // REST client round-trip (SendMessage + GetTask).
    let rest_client = ClientBuilder::new(&http_base)
        .with_protocol_binding("HTTP+JSON")
        .build()
        .unwrap();
    let rest_fetched = rest_client
        .get_task(TaskQueryParams::new(rpc_task.id.0.clone()))
        .await
        .unwrap();
    let rest_art = &rest_fetched.artifacts.as_ref().unwrap()[0];
    verify_content(rest_art, &jwks)
        .expect("REST GetTask signature verifies over redacted artifact");
    let rest_out = text_of(&rest_art.parts);
    assert!(
        rest_out.contains("[REDACTED-SECRET]"),
        "REST GetTask leaked secret: {rest_out}"
    );
    assert!(
        !rest_out.contains("SECRET-TOKEN-999"),
        "REST GetTask leaked secret: {rest_out}"
    );

    // gRPC client round-trip (SendMessage + GetTask).
    let grpc_client = ClientBuilder::new(format!("http://{grpc_addr}"))
        .with_protocol_binding("GRPC")
        .build_grpc()
        .await
        .unwrap();
    let grpc_resp = grpc_client
        .send_message(MessageSendParams::new(Message::user_text(
            "m-grpc",
            "grpc SSN-123-45-6789",
        )))
        .await
        .unwrap();
    let grpc_task = match grpc_resp {
        SendMessageResponse::Task(t) => t,
        other => panic!("expected Task, got {other:?}"),
    };
    let grpc_art = &grpc_task.artifacts.as_ref().unwrap()[0];
    verify_content(grpc_art, &jwks)
        .expect("gRPC SendMessage signature verifies over redacted artifact");
    let grpc_out = text_of(&grpc_art.parts);
    assert!(
        grpc_out.contains("[REDACTED-SSN]"),
        "gRPC inbound redaction missing: {grpc_out}"
    );
    assert!(
        grpc_out.contains("[REDACTED-SECRET]"),
        "gRPC outbound redaction missing: {grpc_out}"
    );
    assert!(
        !grpc_out.contains("SECRET-TOKEN-999"),
        "gRPC leaked secret: {grpc_out}"
    );

    // Outbound DLP Reject fails closed and NEVER leaks the forbidden payload on the wire.
    let dlp_err = rpc_client
        .send_message(MessageSendParams::new(Message::user_text(
            "m-dlp",
            "please echo HARD-LEAK back",
        )))
        .await
        .unwrap_err();
    assert!(
        !dlp_err.to_string().contains("HARD-LEAK"),
        "outbound rejection leaked secret: {dlp_err}"
    );
}

// ── StreamFilter: mutate, drop, and fail-closed abort on SSE ──────────────────

struct ChunkingExecutor;

impl AgentExecutor for ChunkingExecutor {
    fn execute<'a>(
        &'a self,
        ctx: &'a RequestContext,
        queue: &'a dyn EventQueueWriter,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = A2aResult<()>> + Send + 'a>> {
        let prompt = text_of(&ctx.message.parts);
        Box::pin(async move {
            let emit = EventEmitter::new(ctx, queue);
            emit.status(TaskState::Working).await?;
            if prompt == "abort-mode" {
                emit.artifact("a1", vec![Part::text("chunk-1-ok")], None, Some(true))
                    .await?;
                emit.artifact("a2", vec![Part::text("ABORT-NOW")], None, Some(true))
                    .await?;
                emit.artifact(
                    "a3",
                    vec![Part::text("POST-ABORT-SECRET-MUST-NOT-LEAK")],
                    None,
                    Some(true),
                )
                .await?;
                emit.status(TaskState::Completed).await?;
            } else {
                emit.artifact("a1", vec![Part::text("keep-me SECRET")], None, Some(true))
                    .await?;
                emit.artifact("a2", vec![Part::text("DROP-ME")], None, Some(true))
                    .await?;
                emit.artifact("a3", vec![Part::text("final-chunk")], None, Some(true))
                    .await?;
                emit.status(TaskState::Completed).await?;
            }
            Ok(())
        })
    }
}

struct DemoStreamFilter;

impl StreamFilter for DemoStreamFilter {
    fn name(&self) -> &str {
        "demo-stream-filter"
    }

    fn filter_event<'a>(
        &'a self,
        _ctx: &'a ContentContext,
        mut event: StreamResponse,
    ) -> PluginFuture<'a, StreamAction> {
        if let StreamResponse::ArtifactUpdate(ref mut u) = event {
            let t = text_of(&u.artifact.parts);
            if t.contains("DROP-ME") {
                return Box::pin(async { StreamAction::Drop });
            }
            if t.contains("ABORT-NOW") {
                return Box::pin(async {
                    StreamAction::Abort(A2aError::internal("stream aborted by guardrail"))
                });
            }
            replace_in_parts(&mut u.artifact.parts, "SECRET", "[MASKED]");
        }
        Box::pin(async move { StreamAction::Emit(event) })
    }
}

#[tokio::test]
async fn stream_filter_mutates_drops_and_aborts_fail_closed_over_sse() {
    let handler = Arc::new(
        RequestHandlerBuilder::new(ChunkingExecutor)
            .with_agent_card(card_for("Streaming", "http://127.0.0.1:0"))
            .with_stream_filter(DemoStreamFilter)
            .build()
            .unwrap(),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let dispatcher = CombinedDispatcher::new(Arc::clone(&handler));
    let _srv = tokio::spawn(async move {
        let _ = Server::from_listener(listener)
            .serve_with_shutdown(dispatcher, std::future::pending())
            .await;
    });

    let client = ClientBuilder::new(&base).build().unwrap();

    // 1. Mutate + Drop mode: `SECRET` becomes `[MASKED]`, `DROP-ME` disappears, `final-chunk` arrives.
    let mut stream = client
        .stream_message(MessageSendParams::new(Message::user_text("s1", "normal")))
        .await
        .unwrap();
    let mut artifacts = Vec::new();
    while let Some(item) = stream.next().await {
        let ev = item.expect("no stream error in normal mode");
        if let StreamResponse::ArtifactUpdate(u) = ev {
            artifacts.push(text_of(&u.artifact.parts));
        }
    }
    assert_eq!(artifacts, vec!["keep-me [MASKED]", "final-chunk"]);

    // 2. Abort mode: `chunk-1-ok` arrives, `ABORT-NOW` aborts with error,
    //    `POST-ABORT-SECRET-MUST-NOT-LEAK` NEVER arrives on the wire.
    let mut abort_stream = client
        .stream_message(MessageSendParams::new(Message::user_text(
            "s2",
            "abort-mode",
        )))
        .await
        .unwrap();
    let mut saw_chunk_1 = false;
    let mut saw_error = false;
    while let Some(item) = abort_stream.next().await {
        match item {
            Ok(StreamResponse::ArtifactUpdate(u)) => {
                let t = text_of(&u.artifact.parts);
                assert!(
                    !t.contains("POST-ABORT-SECRET"),
                    "chunk after Abort leaked to client: {t}"
                );
                if t == "chunk-1-ok" {
                    saw_chunk_1 = true;
                }
            }
            Ok(_) => {}
            Err(err) => {
                saw_error = true;
                assert!(
                    err.to_string().contains("stream aborted by guardrail"),
                    "unexpected abort error: {err}"
                );
            }
        }
    }
    assert!(saw_chunk_1, "chunk before abort should be delivered");
    assert!(
        saw_error,
        "Abort must emit a structured error frame and terminate the stream"
    );
}

// ── MultiAgentDispatcher & AgentRouter ────────────────────────────────────────

#[tokio::test]
async fn multi_agent_router_dispatches_multiple_agents_enforces_id_hygiene_and_tower_service() {
    // Adversarial ID validation unit matrix.
    for bad_id in [
        "",
        ".",
        "..",
        "a/b",
        "a%2fb",
        "a b",
        "a\\b",
        &"x".repeat(129),
    ] {
        assert!(
            !is_valid_agent_id(bad_id),
            "must reject agent_id {bad_id:?}"
        );
    }
    for good_id in ["alpha", "agent-1", "v1.2_beta", "A2A_01"] {
        assert!(
            is_valid_agent_id(good_id),
            "must accept agent_id {good_id:?}"
        );
    }

    let make_handler = |label: &str| {
        Arc::new(
            RequestHandlerBuilder::new(EchoExecutor {
                label: label.to_owned(),
                seen_inputs: Arc::default(),
                calls: Arc::default(),
            })
            .with_agent_card(card_for(label, "http://127.0.0.1:0"))
            .build()
            .unwrap(),
        )
    };

    let router = StaticAgentRouter::new()
        .with_agent("alpha", make_handler("ALPHA"))
        .unwrap()
        .with_agent("beta", make_handler("BETA"))
        .unwrap();
    assert!(router.register("../escape", make_handler("BAD")).is_err());

    // Directory listing disabled (fail closed) by default.
    let mut default_dispatcher = MultiAgentDispatcher::new(router.clone());
    let dir_closed = default_dispatcher
        .call(
            Request::builder()
                .method("GET")
                .uri("/agents")
                .body(Full::new(Bytes::new()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dir_closed.status(), hyper::StatusCode::NOT_FOUND);

    // Adversarial traversal / encoded path segments return 400 Bad Request via Tower Service.
    for bad_uri in [
        "/agents/..",
        "/agents/.",
        "/agents/%2e%2e/alpha",
        "/agents/alpha%2fbeta",
        &format!("/agents/{}", "z".repeat(129)),
    ] {
        let resp = default_dispatcher
            .call(
                Request::builder()
                    .method("GET")
                    .uri(bad_uri)
                    .body(Full::new(Bytes::new()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            hyper::StatusCode::BAD_REQUEST,
            "bad URI {bad_uri} must return 400"
        );
    }

    // Unknown agent returns 404.
    let missing = default_dispatcher
        .call(
            Request::builder()
                .method("GET")
                .uri("/agents/unknown/.well-known/agent-card.json")
                .body(Full::new(Bytes::new()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing.status(), hyper::StatusCode::NOT_FOUND);

    // Opt-in directory listing returns sorted JSON agent IDs.
    let mut listing_dispatcher =
        MultiAgentDispatcher::new(router.clone()).with_directory_listing(true);
    let dir_open = listing_dispatcher
        .call(
            Request::builder()
                .method("GET")
                .uri("/agents")
                .body(Full::new(Bytes::new()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dir_open.status(), hyper::StatusCode::OK);
    let body_bytes = dir_open.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(json, serde_json::json!({ "agents": ["alpha", "beta"] }));

    // Live HTTP server hosting both agents over one port: JSON-RPC + REST + agent cards.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let multi = MultiAgentDispatcher::new(router);
    let _srv = tokio::spawn(async move {
        let _ = Server::from_listener(listener)
            .serve_with_shutdown(multi, std::future::pending())
            .await;
    });

    // Alpha via JSON-RPC.
    let alpha_client = ClientBuilder::new(format!("http://{addr}/agents/alpha"))
        .build()
        .unwrap();
    let alpha_resp = alpha_client
        .send_message(MessageSendParams::new(Message::user_text("a1", "ping")))
        .await
        .unwrap();
    let alpha_task = match alpha_resp {
        SendMessageResponse::Task(t) => t,
        other => panic!("expected Task, got {other:?}"),
    };
    assert!(
        text_of(&alpha_task.artifacts.as_ref().unwrap()[0].parts).starts_with("ALPHA:"),
        "routed to wrong agent"
    );

    // Beta via REST.
    let beta_client = ClientBuilder::new(format!("http://{addr}/agents/beta"))
        .with_protocol_binding("HTTP+JSON")
        .build()
        .unwrap();
    let beta_resp = beta_client
        .send_message(MessageSendParams::new(Message::user_text("b1", "pong")))
        .await
        .unwrap();
    let beta_task = match beta_resp {
        SendMessageResponse::Task(t) => t,
        other => panic!("expected Task, got {other:?}"),
    };
    assert!(
        text_of(&beta_task.artifacts.as_ref().unwrap()[0].parts).starts_with("BETA:"),
        "routed to wrong agent"
    );

    // Verify per-agent Agent Card resolution over the shared listener.
    let card_alpha =
        a2a_protocol_client::discovery::resolve_agent_card(&format!("http://{addr}/agents/alpha"))
            .await
            .unwrap();
    assert_eq!(card_alpha.name, "ALPHA");

    let card_beta =
        a2a_protocol_client::discovery::resolve_agent_card(&format!("http://{addr}/agents/beta"))
            .await
            .unwrap();
    assert_eq!(card_beta.name, "BETA");

    let _ = std::any::type_name::<dyn AgentRouter>();
    let _ = std::any::type_name::<RequestHandler>();
}
