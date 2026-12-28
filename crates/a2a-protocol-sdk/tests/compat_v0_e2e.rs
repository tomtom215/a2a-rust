// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! End-to-end integration tests for opt-in A2A `v0.x` backwards compatibility
//! (`compat-v0`):
//! - Dual-version HTTP server serving `v1.0` and `v0.3.0` concurrently over
//!   JSON-RPC and HTTP+JSON REST (`/v1/...`), including version-negotiated
//!   `/.well-known/agent-card.json` + `/.well-known/agent.json` discovery,
//!   `ETag`/`304` on `/v1/card`, and `X-A2A-Extensions` echo.
//! - Dual-version gRPC server serving `lf.a2a.v1.A2AService` (`v1.0`) and
//!   `a2a.v1.A2AService` (`v0.3.0`) concurrently on the same port.
//! - Thin `v0.2.x` and `v0.1.0` JSON-RPC client shims, including 404 fallback
//!   to `/.well-known/agent.json` and `AgentCard.authentication` normalization.
//! - Automatic highest-mutually-supported version negotiation (`1.0 > 0.3 > 0.2 > 0.1`).
//! - Strict default v1.0 server rejection of `v0.3` and versionless requests
//!   when `with_v0_compat()` is not enabled.

#![cfg(feature = "compat-v0")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt as _, Full};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::client::legacy::Client as HyperClient;
use hyper_util::rt::{TokioExecutor, TokioIo};
use serde_json::{Value, json};
use tokio::net::TcpListener;

use a2a_protocol_sdk::client::ClientBuilder;
use a2a_protocol_sdk::client::discovery::{
    CardFetchOptions, resolve_agent_card, resolve_agent_card_with_options,
};
use a2a_protocol_sdk::server::agent_executor;
use a2a_protocol_sdk::server::dispatch::{CombinedDispatcher, DispatchConfig};
use a2a_protocol_sdk::server::push::{HttpPushSender, InMemoryPushConfigStore};
use a2a_protocol_sdk::server::{RequestHandlerBuilder, Server};
use a2a_protocol_sdk::types::agent_card::{
    AgentCapabilities, AgentCard, AgentInterface, AgentSkill,
};
use a2a_protocol_sdk::types::artifact::Artifact;
use a2a_protocol_sdk::types::events::{
    StreamResponse, TaskArtifactUpdateEvent, TaskStatusUpdateEvent,
};
use a2a_protocol_sdk::types::extensions::AgentExtension;
use a2a_protocol_sdk::types::message::{Message, MessageId, MessageRole, Part, PartContent};
use a2a_protocol_sdk::types::params::{
    ListPushConfigsParams, ListTasksParams, MessageSendParams, SendMessageConfiguration,
    TaskQueryParams,
};
use a2a_protocol_sdk::types::push::TaskPushNotificationConfig;
use a2a_protocol_sdk::types::responses::SendMessageResponse;
use a2a_protocol_sdk::types::task::{TaskState, TaskStatus};
use a2a_protocol_sdk::types::{
    A2A_EXTENSIONS_HEADER, A2A_LEGACY_EXTENSIONS_HEADER, A2A_VERSION_HEADER, ProtocolVersion,
};

const TEST_EXTENSION_URI: &str = "urn:example:compat-test-ext:v1";

// ── Test Executor ────────────────────────────────────────────────────────────

struct CompatExecutor;

agent_executor!(CompatExecutor, |ctx, queue| async {
    let first_text = ctx
        .message
        .parts
        .iter()
        .find_map(|p| match &p.content {
            PartContent::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .unwrap_or("");

    if first_text == "slow" {
        queue
            .write(StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
                ctx.task_id.clone(),
                ctx.context_id.clone(),
                TaskStatus::with_timestamp(TaskState::Working),
            )))
            .await?;
        for _ in 0..80 {
            if ctx.cancellation_token.is_cancelled() {
                queue
                    .write(StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
                        ctx.task_id.clone(),
                        ctx.context_id.clone(),
                        TaskStatus::with_timestamp(TaskState::Canceled),
                    )))
                    .await?;
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    queue
        .write(StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
            ctx.task_id.clone(),
            ctx.context_id.clone(),
            TaskStatus::with_timestamp(TaskState::Working),
        )))
        .await?;

    queue
        .write(StreamResponse::ArtifactUpdate(
            TaskArtifactUpdateEvent::new(
                ctx.task_id.clone(),
                ctx.context_id.clone(),
                Artifact::new(format!("art-{}", ctx.task_id), ctx.message.parts.clone())
                    .with_name("echo-artifact"),
            )
            .with_last_chunk(true),
        ))
        .await?;

    let reply = Message::new(
        MessageId::new(format!("reply-{}", ctx.task_id)),
        MessageRole::Agent,
        ctx.message.parts.clone(),
    );
    queue
        .write(StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
            ctx.task_id.clone(),
            ctx.context_id.clone(),
            TaskStatus::with_timestamp(TaskState::Completed).with_message(reply),
        )))
        .await
});

fn build_card(http_url: &str, grpc_url: Option<&str>) -> AgentCard {
    let mut caps = AgentCapabilities::none()
        .with_streaming(true)
        .with_push_notifications(true)
        .with_extended_agent_card(true);
    caps.extensions = Some(vec![
        AgentExtension::new(TEST_EXTENSION_URI).with_description("Optional test extension"),
    ]);

    let mut card = AgentCard::new(
        "compat-e2e-agent",
        "1.0.0",
        AgentInterface::jsonrpc(http_url),
    )
    .with_description("Dual-version E2E test agent")
    .with_interface(AgentInterface::rest(http_url))
    .with_capabilities(caps)
    .with_skill(AgentSkill::new("echo", "Echo", "Echoes all parts").with_tags(["test"]));
    if let Some(grpc) = grpc_url {
        card = card.with_interface(AgentInterface::grpc(grpc));
    }
    card.url = Some(http_url.to_owned());
    let modes = vec![
        "text/plain".to_owned(),
        "application/octet-stream".to_owned(),
        "application/pdf".to_owned(),
        "application/json".to_owned(),
    ];
    card.default_input_modes = modes.clone();
    card.default_output_modes = modes;
    card
}

async fn raw_http(
    method: Method,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<Vec<u8>>,
) -> (StatusCode, hyper::HeaderMap, Bytes) {
    let client = HyperClient::builder(TokioExecutor::new()).build_http::<Full<Bytes>>();
    let mut req = Request::builder().method(method).uri(url);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let req = req
        .body(Full::new(Bytes::from(body.unwrap_or_default())))
        .unwrap();
    let resp = client.request(req).await.unwrap();
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, resp_headers, bytes)
}

fn rich_user_message(id: &str, text: &str) -> Message {
    Message::new(
        MessageId::new(id),
        MessageRole::User,
        vec![
            Part::text(text),
            Part::raw(b"binary-bytes".to_vec())
                .with_filename("sample.bin")
                .with_media_type("application/octet-stream"),
            Part::url("https://example.com/file.pdf")
                .with_filename("file.pdf")
                .with_media_type("application/pdf"),
            Part::data(json!({ "nested": [1, 2, 3], "ok": true })),
        ],
    )
}

fn assert_rich_parts(parts: &[Part], expected_text: &str, expect_filename: bool) {
    assert_eq!(parts.len(), 4, "expected 4 round-tripped parts: {parts:?}");
    assert!(matches!(&parts[0].content, PartContent::Text(t) if t == expected_text));
    assert!(matches!(&parts[1].content, PartContent::Raw(b) if b.as_ref() == b"binary-bytes"));
    if expect_filename {
        assert_eq!(parts[1].filename.as_deref(), Some("sample.bin"));
    }
    assert_eq!(
        parts[1].media_type.as_deref(),
        Some("application/octet-stream")
    );
    assert!(
        matches!(&parts[2].content, PartContent::Url(u) if u == "https://example.com/file.pdf")
    );
    assert!(matches!(
        &parts[3].content,
        PartContent::Data(v) if v.get("ok") == Some(&Value::Bool(true))
    ));
}

// ── 1. Dual-Version HTTP Server (JSON-RPC + REST, v1.0 + v0.3 concurrently) ─

#[tokio::test]
async fn dual_http_server_serves_v10_and_v03_jsonrpc_and_rest_concurrently() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");

    let card = build_card(&base_url, None);
    let mut ext_card = card.clone();
    ext_card.description = "Extended dual-version E2E agent".to_owned();

    let handler = Arc::new(
        RequestHandlerBuilder::new(CompatExecutor)
            .with_agent_card(card.clone())
            .with_extended_agent_card(ext_card)
            .with_push_config_store(InMemoryPushConfigStore::new())
            .with_push_sender(HttpPushSender::new().allow_private_urls().allow_http())
            .allow_unauthenticated_extended_card()
            .build()
            .unwrap(),
    );

    let dispatcher = CombinedDispatcher::with_config(
        Arc::clone(&handler),
        DispatchConfig::default().with_v0_compat(),
    );
    let server_handle = tokio::spawn(async move {
        let _ = Server::from_listener(listener)
            .serve_with_shutdown(dispatcher, std::future::pending())
            .await;
    });

    // 1a. Verify version-negotiated /.well-known/agent-card.json & /.well-known/agent.json.
    let (st, hdrs, body) = raw_http(
        Method::GET,
        &format!("{base_url}/.well-known/agent-card.json"),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let vary_tokens: Vec<&str> = hdrs
        .get("vary")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.split(',').map(str::trim).collect())
        .unwrap_or_default();
    assert!(
        vary_tokens
            .iter()
            .any(|t| t.eq_ignore_ascii_case(A2A_VERSION_HEADER))
            && vary_tokens.iter().any(|t| t.eq_ignore_ascii_case("Accept")),
        "dual card must send Vary covering A2A-Version and Accept, got {:?}",
        hdrs.get("vary")
    );
    let dual_json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(dual_json["protocolVersion"], "0.3.0");
    assert!(dual_json["supportedInterfaces"].is_array());
    assert!(dual_json["additionalInterfaces"].is_array());

    let (st, _, body_v1) = raw_http(
        Method::GET,
        &format!("{base_url}/.well-known/agent-card.json"),
        &[(A2A_VERSION_HEADER, "1.0")],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let v1_json: Value = serde_json::from_slice(&body_v1).unwrap();
    assert!(v1_json.get("protocolVersion").is_none());
    assert!(v1_json["supportedInterfaces"].is_array());

    let (st, _, body_v03) = raw_http(
        Method::GET,
        &format!("{base_url}/.well-known/agent-card.json"),
        &[(A2A_VERSION_HEADER, "0.3")],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let v03_json: Value = serde_json::from_slice(&body_v03).unwrap();
    assert_eq!(v03_json["protocolVersion"], "0.3.0");
    assert!(v03_json.get("supportedInterfaces").is_none());
    assert_eq!(v03_json["supportsAuthenticatedExtendedCard"], true);

    let (st, _, body_legacy) = raw_http(
        Method::GET,
        &format!("{base_url}/.well-known/agent.json"),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let legacy_json: Value = serde_json::from_slice(&body_legacy).unwrap();
    assert_eq!(legacy_json["protocolVersion"], "0.3.0");
    assert!(legacy_json.get("supportedInterfaces").is_none());

    // Discover via resolve_agent_card (sends A2A-Version: 1.0 -> gets clean v1.0 card),
    // via A2A-Version: 0.3 (gets strict v0.3 card -> auto-negotiates V0_3!), and
    // verify the headerless dual card supports both V1_0 and V0_3 negotiation.
    let discovered_v1 = resolve_agent_card(&base_url).await.unwrap();
    let discovered_v03 = resolve_agent_card_with_options(
        &base_url,
        &CardFetchOptions::default().with_header(A2A_VERSION_HEADER, "0.3"),
    )
    .await
    .unwrap();
    let dual_card: AgentCard =
        a2a_protocol_sdk::types::compat::v03::card::agent_card_from_v03_json(&dual_json).unwrap();
    assert_eq!(
        ClientBuilder::from_card(&dual_card)
            .unwrap()
            .build()
            .unwrap()
            .protocol_version(),
        ProtocolVersion::V1_0
    );
    assert_eq!(
        ClientBuilder::from_card_with_versions(&dual_card, &[ProtocolVersion::V0_3], &[])
            .unwrap()
            .build()
            .unwrap()
            .protocol_version(),
        ProtocolVersion::V0_3
    );

    // 1b. Auto-negotiated v1.0 client (prefers 1.0 over 0.3) works concurrently.
    let v1_client = ClientBuilder::from_card(&discovered_v1)
        .unwrap()
        .build()
        .unwrap();
    assert_eq!(v1_client.protocol_version(), ProtocolVersion::V1_0);
    let v1_resp = v1_client
        .send_message(MessageSendParams::new(rich_user_message(
            "m-v1", "hello-v1",
        )))
        .await
        .unwrap();
    let SendMessageResponse::Task(v1_task) = v1_resp else {
        panic!("expected v1 Task response");
    };
    assert_eq!(v1_task.status.state, TaskState::Completed);

    // 1c. v0.3 JSON-RPC client (auto-negotiated from v0.3 card!) exercising every v0.3 operation + X-A2A-Extensions.
    let v03_rpc = ClientBuilder::from_card_preferring(&discovered_v03, &["JSONRPC".to_owned()])
        .unwrap()
        .with_extensions([TEST_EXTENSION_URI])
        .build()
        .unwrap();
    assert_eq!(v03_rpc.protocol_version(), ProtocolVersion::V0_3);

    // SendMessage (blocking) with rich parts.
    let resp = v03_rpc
        .send_message(MessageSendParams::new(rich_user_message(
            "m-v03-rpc",
            "hello-v03-rpc",
        )))
        .await
        .unwrap();
    let SendMessageResponse::Task(task) = resp else {
        panic!("expected Task response from v0.3 JSON-RPC");
    };
    assert_eq!(task.status.state, TaskState::Completed);
    let reply_parts = &task.status.message.as_ref().unwrap().parts;
    assert_rich_parts(reply_parts, "hello-v03-rpc", true);

    // GetTask with historyLength.
    let fetched = v03_rpc
        .get_task(TaskQueryParams::new(task.id.0.clone()).with_history_length(1))
        .await
        .unwrap();
    assert_eq!(fetched.id, task.id);

    // SendStreamingMessage (message/stream).
    let mut stream = v03_rpc
        .stream_message(MessageSendParams::new(rich_user_message(
            "m-v03-stream",
            "stream-v03-rpc",
        )))
        .await
        .unwrap();
    let mut saw_artifact = false;
    let mut saw_completed = false;
    while let Some(ev) = stream.next().await {
        match ev.unwrap() {
            StreamResponse::ArtifactUpdate(au) => {
                assert_rich_parts(&au.artifact.parts, "stream-v03-rpc", true);
                assert_eq!(au.last_chunk, Some(true));
                saw_artifact = true;
            }
            StreamResponse::StatusUpdate(su) if su.status.state == TaskState::Completed => {
                saw_completed = true;
            }
            _ => {}
        }
    }
    assert!(saw_artifact && saw_completed);

    // Push config CRUD via v0.3 JSON-RPC.
    let created_push = v03_rpc
        .create_push_config(
            TaskPushNotificationConfig::new(task.id.0.clone(), "https://hook.example/v03")
                .with_id("cfg-v03")
                .with_token("secret-tok"),
        )
        .await
        .unwrap();
    assert_eq!(created_push.id.as_deref(), Some("cfg-v03"));
    assert_eq!(created_push.url, "https://hook.example/v03");

    let got_push = v03_rpc
        .get_push_config(task.id.0.clone(), "cfg-v03")
        .await
        .unwrap();
    assert_eq!(got_push.url, "https://hook.example/v03");

    // Verify raw v0.3 JSON-RPC tasks/pushNotificationConfig/get WITHOUT pushNotificationConfigId
    // AND X-A2A-Extensions response echo.
    let (st, hdrs, raw_push_body) = raw_http(
        Method::POST,
        &format!("{base_url}/"),
        &[
            ("content-type", "application/json"),
            (A2A_LEGACY_EXTENSIONS_HEADER, TEST_EXTENSION_URI),
        ],
        Some(
            serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": "get-push-no-cid",
                "method": "tasks/pushNotificationConfig/get",
                "params": { "id": task.id.0 }
            }))
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        hdrs.get(A2A_LEGACY_EXTENSIONS_HEADER)
            .and_then(|v| v.to_str().ok()),
        Some(TEST_EXTENSION_URI),
        "v0.3 JSON-RPC must echo X-A2A-Extensions"
    );
    let raw_push_json: Value = serde_json::from_slice(&raw_push_body).unwrap();
    assert_eq!(
        raw_push_json["result"]["pushNotificationConfig"]["url"],
        "https://hook.example/v03"
    );

    let listed = v03_rpc
        .list_push_configs(ListPushConfigsParams::new(task.id.0.clone()))
        .await
        .unwrap();
    assert_eq!(listed.configs.len(), 1);
    v03_rpc
        .delete_push_config(task.id.0.clone(), "cfg-v03")
        .await
        .unwrap();
    let listed_after = v03_rpc
        .list_push_configs(ListPushConfigsParams::new(task.id.0.clone()))
        .await
        .unwrap();
    assert!(listed_after.configs.is_empty());

    // GetExtendedAgentCard (agent/getAuthenticatedExtendedCard).
    let ext = v03_rpc.get_extended_agent_card().await.unwrap();
    assert_eq!(ext.description, "Extended dual-version E2E agent");

    // Non-blocking send + SubscribeToTask (tasks/resubscribe) + CancelTask (tasks/cancel).
    let mut slow_params = MessageSendParams::new(Message::new(
        MessageId::new("m-slow-rpc"),
        MessageRole::User,
        vec![Part::text("slow")],
    ));
    slow_params.configuration = Some(SendMessageConfiguration::new().with_return_immediately(true));
    let SendMessageResponse::Task(slow_task) = v03_rpc.send_message(slow_params).await.unwrap()
    else {
        panic!("expected non-blocking Task");
    };
    let mut sub = v03_rpc
        .subscribe_to_task(slow_task.id.0.clone())
        .await
        .unwrap();
    let cancelled = v03_rpc.cancel_task(slow_task.id.0.clone()).await.unwrap();
    assert_eq!(cancelled.status.state, TaskState::Canceled);
    let mut saw_canceled = false;
    while let Some(ev) = sub.next().await {
        if let Ok(StreamResponse::StatusUpdate(su)) = ev
            && su.status.state == TaskState::Canceled
        {
            saw_canceled = true;
            break;
        }
    }
    assert!(saw_canceled, "tasks/resubscribe should receive Canceled");

    // 1d. v0.3 REST (/v1/...) client on the SAME server.
    let v03_rest = ClientBuilder::from_card_preferring(&discovered_v03, &["HTTP+JSON".to_owned()])
        .unwrap()
        .with_extensions([TEST_EXTENSION_URI])
        .build()
        .unwrap();
    assert_eq!(v03_rest.protocol_version(), ProtocolVersion::V0_3);

    let SendMessageResponse::Task(rest_task) = v03_rest
        .send_message(MessageSendParams::new(rich_user_message(
            "m-v03-rest",
            "hello-v03-rest",
        )))
        .await
        .unwrap()
    else {
        panic!("expected Task from v0.3 REST");
    };
    assert_eq!(rest_task.status.state, TaskState::Completed);
    assert_rich_parts(
        &rest_task.status.message.as_ref().unwrap().parts,
        "hello-v03-rest",
        false,
    );

    let fetched_rest = v03_rest
        .get_task(TaskQueryParams::new(rest_task.id.0.clone()).with_history_length(2))
        .await
        .unwrap();
    assert_eq!(fetched_rest.id, rest_task.id);

    let list_rest = v03_rest
        .list_tasks(ListTasksParams::default())
        .await
        .unwrap();
    assert!(list_rest.tasks.iter().any(|t| t.id == rest_task.id));

    // v0.3 REST streaming (POST /v1/message:stream).
    let mut rest_stream = v03_rest
        .stream_message(MessageSendParams::new(rich_user_message(
            "m-v03-rest-stream",
            "stream-v03-rest",
        )))
        .await
        .unwrap();
    let mut rest_saw_completed = false;
    while let Some(ev) = rest_stream.next().await {
        if let StreamResponse::StatusUpdate(su) = ev.unwrap()
            && su.status.state == TaskState::Completed
        {
            rest_saw_completed = true;
        }
    }
    assert!(rest_saw_completed);

    // v0.3 REST push config CRUD.
    let rest_push = v03_rest
        .create_push_config(
            TaskPushNotificationConfig::new(rest_task.id.0.clone(), "https://hook.example/rest")
                .with_id("cfg-rest"),
        )
        .await
        .unwrap();
    assert_eq!(rest_push.url, "https://hook.example/rest");
    let got_rest_push = v03_rest
        .get_push_config(rest_task.id.0.clone(), "cfg-rest")
        .await
        .unwrap();
    assert_eq!(got_rest_push.id.as_deref(), Some("cfg-rest"));
    let list_rest_push = v03_rest
        .list_push_configs(ListPushConfigsParams::new(rest_task.id.0.clone()))
        .await
        .unwrap();
    assert_eq!(list_rest_push.configs.len(), 1);
    v03_rest
        .delete_push_config(rest_task.id.0.clone(), "cfg-rest")
        .await
        .unwrap();

    // v0.3 REST GET /v1/card + ETag / 304 Not Modified + X-A2A-Extensions echo.
    let ext_rest = v03_rest.get_extended_agent_card().await.unwrap();
    assert_eq!(ext_rest.description, "Extended dual-version E2E agent");

    let (st, hdrs, _) = raw_http(
        Method::GET,
        &format!("{base_url}/v1/card"),
        &[(A2A_LEGACY_EXTENSIONS_HEADER, TEST_EXTENSION_URI)],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let etag = hdrs
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .expect("/v1/card should return ETag")
        .to_owned();
    assert_eq!(
        hdrs.get(A2A_LEGACY_EXTENSIONS_HEADER)
            .and_then(|v| v.to_str().ok()),
        Some(TEST_EXTENSION_URI)
    );
    let (st304, _, body304) = raw_http(
        Method::GET,
        &format!("{base_url}/v1/card"),
        &[("if-none-match", &etag)],
        None,
    )
    .await;
    assert_eq!(st304, StatusCode::NOT_MODIFIED);
    assert!(body304.is_empty());

    // v0.3 REST non-blocking + subscribe + cancel.
    let mut slow_rest = MessageSendParams::new(Message::new(
        MessageId::new("m-slow-rest"),
        MessageRole::User,
        vec![Part::text("slow")],
    ));
    slow_rest.configuration = Some(SendMessageConfiguration::new().with_return_immediately(true));
    let SendMessageResponse::Task(slow_rest_task) = v03_rest.send_message(slow_rest).await.unwrap()
    else {
        panic!("expected slow Task from v0.3 REST");
    };
    let mut rest_sub = v03_rest
        .subscribe_to_task(slow_rest_task.id.0.clone())
        .await
        .unwrap();
    let canceled_rest = v03_rest
        .cancel_task(slow_rest_task.id.0.clone())
        .await
        .unwrap();
    assert_eq!(canceled_rest.status.state, TaskState::Canceled);
    let mut rest_sub_canceled = false;
    while let Some(ev) = rest_sub.next().await {
        if let Ok(StreamResponse::StatusUpdate(su)) = ev
            && su.status.state == TaskState::Canceled
        {
            rest_sub_canceled = true;
            break;
        }
    }
    assert!(rest_sub_canceled);

    // Concurrent v1.0 REST client on the SAME server.
    let v1_rest = ClientBuilder::from_card_preferring(&discovered_v1, &["HTTP+JSON".to_owned()])
        .unwrap()
        .build()
        .unwrap();
    assert_eq!(v1_rest.protocol_version(), ProtocolVersion::V1_0);
    let SendMessageResponse::Task(v1_rest_task) = v1_rest
        .send_message(MessageSendParams::new(rich_user_message(
            "m-v1-rest",
            "hello-v1-rest",
        )))
        .await
        .unwrap()
    else {
        panic!("expected Task from v1.0 REST");
    };
    assert_eq!(v1_rest_task.status.state, TaskState::Completed);

    // Dual-version server still rejects unsupported A2A-Version: 2.0.
    let (st20, _, _) = raw_http(
        Method::POST,
        &format!("{base_url}/"),
        &[
            ("content-type", "application/json"),
            (A2A_VERSION_HEADER, "2.0"),
        ],
        Some(
            serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "SendMessage",
                "params": {}
            }))
            .unwrap(),
        ),
    )
    .await;
    // JSON-RPC returns HTTP 200 with VersionNotSupported (-32009) or HTTP error.
    assert!(st20 == StatusCode::OK || st20.is_client_error());

    server_handle.abort();
}

// ── 2. Dual-Version gRPC Server (lf.a2a.v1 + a2a.v1 concurrently) ───────────

#[cfg(feature = "grpc")]
#[tokio::test]
async fn dual_grpc_server_serves_v10_and_v03_concurrently() {
    use a2a_protocol_sdk::server::dispatch::{GrpcConfig, GrpcDispatcher};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let grpc_addr = listener.local_addr().unwrap();
    let grpc_url = format!("http://{grpc_addr}");

    let card = build_card(&grpc_url, Some(&grpc_url));
    let mut ext_card = card.clone();
    ext_card.description = "Extended gRPC dual-version agent".to_owned();

    let handler = Arc::new(
        RequestHandlerBuilder::new(CompatExecutor)
            .with_agent_card(card.clone())
            .with_extended_agent_card(ext_card)
            .with_push_config_store(InMemoryPushConfigStore::new())
            .with_push_sender(HttpPushSender::new().allow_private_urls().allow_http())
            .allow_unauthenticated_extended_card()
            .build()
            .unwrap(),
    );

    let grpc = GrpcDispatcher::new(Arc::clone(&handler), GrpcConfig::default().with_v0_compat());
    let server_handle = tokio::spawn(async move {
        let _ = grpc
            .serve_with_shutdown(listener, std::future::pending())
            .await;
    });

    // Well-known /.well-known/agent.json is served on the gRPC listener too.
    let (st, _, body) = raw_http(
        Method::GET,
        &format!("{grpc_url}/.well-known/agent.json"),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let legacy_card: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(legacy_card["protocolVersion"], "0.3.0");

    // Discover both v1.0 and v0.3 cards from gRPC listener.
    let discovered_v1 = resolve_agent_card(&grpc_url).await.unwrap();
    let discovered_v03 = resolve_agent_card_with_options(
        &grpc_url,
        &CardFetchOptions::default().with_header(A2A_VERSION_HEADER, "0.3"),
    )
    .await
    .unwrap();

    // Concurrent v1.0 gRPC client (lf.a2a.v1.A2AService).
    let v1_grpc = ClientBuilder::from_card_preferring(&discovered_v1, &["GRPC".to_owned()])
        .unwrap()
        .build_async()
        .await
        .unwrap();
    assert_eq!(v1_grpc.protocol_version(), ProtocolVersion::V1_0);
    let SendMessageResponse::Task(v1_task) = v1_grpc
        .send_message(MessageSendParams::new(rich_user_message(
            "m-grpc-v1",
            "grpc-v1",
        )))
        .await
        .unwrap()
    else {
        panic!("expected Task from v1.0 gRPC");
    };
    assert_eq!(v1_task.status.state, TaskState::Completed);

    // Concurrent v0.3 gRPC client (a2a.v1.A2AService) on the SAME port!
    let v03_grpc = ClientBuilder::from_card_preferring(&discovered_v03, &["GRPC".to_owned()])
        .unwrap()
        .with_extensions([TEST_EXTENSION_URI])
        .build_async()
        .await
        .unwrap();
    assert_eq!(v03_grpc.protocol_version(), ProtocolVersion::V0_3);

    let SendMessageResponse::Task(v03_task) = v03_grpc
        .send_message(MessageSendParams::new(rich_user_message(
            "m-grpc-v03",
            "grpc-v03",
        )))
        .await
        .unwrap()
    else {
        panic!("expected Task from v0.3 gRPC");
    };
    assert_eq!(v03_task.status.state, TaskState::Completed);
    assert_rich_parts(
        &v03_task.status.message.as_ref().unwrap().parts,
        "grpc-v03",
        false,
    );

    let got = v03_grpc
        .get_task(TaskQueryParams::new(v03_task.id.0.clone()).with_history_length(2))
        .await
        .unwrap();
    assert_eq!(got.id, v03_task.id);

    // Streaming over a2a.v1.A2AService.
    let mut stream = v03_grpc
        .stream_message(MessageSendParams::new(rich_user_message(
            "m-grpc-v03-s",
            "grpc-v03-stream",
        )))
        .await
        .unwrap();
    let mut saw_art = false;
    let mut saw_done = false;
    while let Some(ev) = stream.next().await {
        match ev.unwrap() {
            StreamResponse::ArtifactUpdate(au) => {
                assert_rich_parts(&au.artifact.parts, "grpc-v03-stream", false);
                saw_art = true;
            }
            StreamResponse::StatusUpdate(su) if su.status.state == TaskState::Completed => {
                saw_done = true;
            }
            _ => {}
        }
    }
    assert!(saw_art && saw_done);

    // Push config CRUD over a2a.v1.A2AService.
    let created = v03_grpc
        .create_push_config(
            TaskPushNotificationConfig::new(v03_task.id.0.clone(), "https://hook.example/grpc")
                .with_id("cfg-grpc")
                .with_token("grpc-tok"),
        )
        .await
        .unwrap();
    assert_eq!(created.url, "https://hook.example/grpc");
    let fetched = v03_grpc
        .get_push_config(v03_task.id.0.clone(), "cfg-grpc")
        .await
        .unwrap();
    assert_eq!(fetched.id.as_deref(), Some("cfg-grpc"));
    let listed = v03_grpc
        .list_push_configs(ListPushConfigsParams::new(v03_task.id.0.clone()))
        .await
        .unwrap();
    assert_eq!(listed.configs.len(), 1);
    v03_grpc
        .delete_push_config(v03_task.id.0.clone(), "cfg-grpc")
        .await
        .unwrap();

    // GetAgentCard over a2a.v1.A2AService.
    let ext = v03_grpc.get_extended_agent_card().await.unwrap();
    assert_eq!(ext.description, "Extended gRPC dual-version agent");

    // Non-blocking + TaskSubscription + CancelTask over a2a.v1.A2AService.
    let mut slow = MessageSendParams::new(Message::new(
        MessageId::new("m-slow-grpc"),
        MessageRole::User,
        vec![Part::text("slow")],
    ));
    slow.configuration = Some(SendMessageConfiguration::new().with_return_immediately(true));
    let SendMessageResponse::Task(slow_task) = v03_grpc.send_message(slow).await.unwrap() else {
        panic!("expected slow Task from v0.3 gRPC");
    };
    let mut sub = v03_grpc
        .subscribe_to_task(slow_task.id.0.clone())
        .await
        .unwrap();
    let canceled = v03_grpc.cancel_task(slow_task.id.0.clone()).await.unwrap();
    assert_eq!(canceled.status.state, TaskState::Canceled);
    let mut saw_canceled = false;
    while let Some(ev) = sub.next().await {
        if let Ok(StreamResponse::StatusUpdate(su)) = ev
            && su.status.state == TaskState::Canceled
        {
            saw_canceled = true;
            break;
        }
    }
    assert!(saw_canceled);

    server_handle.abort();
}

// ── 3. Thin v0.2.x Client Shim + /.well-known/agent.json Fallback ───────────

async fn spawn_mock_http(
    handler: impl Fn(Method, String, hyper::HeaderMap, Bytes) -> Response<Full<Bytes>>
    + Send
    + Sync
    + 'static,
) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handler = Arc::new(handler);
    let task = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let h = Arc::clone(&handler);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                    let h = Arc::clone(&h);
                    async move {
                        let method = req.method().clone();
                        let path = req.uri().path().to_owned();
                        let headers = req.headers().clone();
                        let body = req.into_body().collect().await.unwrap().to_bytes();
                        Ok::<_, Infallible>(h(method, path, headers, body))
                    }
                });
                let _ = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new())
                    .serve_connection(TokioIo::new(stream), svc)
                    .await;
            });
        }
    });
    (addr, task)
}

#[tokio::test]
async fn v02_client_shim_discovery_fallback_and_roundtrip() {
    let seen_methods: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_methods_srv = Arc::clone(&seen_methods);
    let url_holder: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let url_srv = Arc::clone(&url_holder);

    let (addr, handle) = spawn_mock_http(move |method, path, headers, body| {
        if method == Method::GET && path == "/.well-known/agent-card.json" {
            return Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body(Full::new(Bytes::from_static(b"not found")))
                .unwrap();
        }
        if method == Method::GET && path == "/.well-known/agent.json" {
            let base = url_srv.lock().unwrap().clone();
            let card = json!({
                "name": "legacy-v02-agent",
                "description": "A2A v0.2.6 agent",
                "url": base,
                "version": "0.2.6",
                "protocolVersion": "0.2.6",
                "capabilities": { "streaming": true, "pushNotifications": true },
                "defaultInputModes": ["text/plain"],
                "defaultOutputModes": ["text/plain"],
                "skills": [{ "id": "s1", "name": "S1", "description": "Skill", "tags": ["v02"] }]
            });
            return Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "application/json")
                .body(Full::new(Bytes::from(serde_json::to_vec(&card).unwrap())))
                .unwrap();
        }
        // Must NOT send A2A-Version: 1.0 to v0.2 peer.
        assert!(headers.get(A2A_VERSION_HEADER).is_none());
        let rpc: Value = serde_json::from_slice(&body).unwrap();
        let rpc_method = rpc["method"].as_str().unwrap().to_owned();
        let id = rpc["id"].clone();
        seen_methods_srv.lock().unwrap().push(rpc_method.clone());

        if rpc_method == "message/stream" {
            let ev1 = json!({
                "jsonrpc": "2.0", "id": id,
                "result": {
                    "kind": "status-update",
                    "taskId": "t-v02-s",
                    "contextId": "c-v02",
                    "status": { "state": "completed" },
                    "final": true
                }
            });
            let sse = format!(
                "event: message\ndata: {}\n\n",
                serde_json::to_string(&ev1).unwrap()
            );
            return Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Full::new(Bytes::from(sse)))
                .unwrap();
        }

        let result = match rpc_method.as_str() {
            "message/send" | "tasks/get" => json!({
                "kind": "task",
                "id": "t-v02",
                "contextId": "c-v02",
                "status": { "state": "completed" }
            }),
            "tasks/cancel" => json!({
                "kind": "task",
                "id": "t-v02",
                "contextId": "c-v02",
                "status": { "state": "canceled" }
            }),
            "tasks/pushNotificationConfig/set" | "tasks/pushNotificationConfig/get" => json!({
                "taskId": "t-v02",
                "pushNotificationConfig": {
                    "id": "p-v02",
                    "url": "https://hook.example/v02"
                }
            }),
            "tasks/pushNotificationConfig/list" => json!([
                {
                    "taskId": "t-v02",
                    "pushNotificationConfig": {
                        "id": "p-v02",
                        "url": "https://hook.example/v02"
                    }
                }
            ]),
            "tasks/pushNotificationConfig/delete" => Value::Null,
            other => panic!("unexpected v0.2 method: {other}"),
        };
        let resp = json!({ "jsonrpc": "2.0", "id": id, "result": result });
        Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "application/json")
            .body(Full::new(Bytes::from(serde_json::to_vec(&resp).unwrap())))
            .unwrap()
    })
    .await;

    let base_url = format!("http://{addr}");
    *url_holder.lock().unwrap() = base_url.clone();

    let card = resolve_agent_card(&base_url).await.unwrap();
    let client = ClientBuilder::from_card(&card).unwrap().build().unwrap();
    assert_eq!(client.protocol_version(), ProtocolVersion::V0_2);

    let SendMessageResponse::Task(t) = client
        .send_message(MessageSendParams::new(Message::new(
            MessageId::new("m1"),
            MessageRole::User,
            vec![Part::text("hi v0.2")],
        )))
        .await
        .unwrap()
    else {
        panic!("expected Task");
    };
    assert_eq!(t.id.0, "t-v02");

    let mut stream = client
        .stream_message(MessageSendParams::new(Message::new(
            MessageId::new("m2"),
            MessageRole::User,
            vec![Part::text("stream v0.2")],
        )))
        .await
        .unwrap();
    let first = stream.next().await.unwrap().unwrap();
    assert!(matches!(
        first,
        StreamResponse::StatusUpdate(su) if su.status.state == TaskState::Completed
    ));

    assert_eq!(
        client
            .get_task(TaskQueryParams::new("t-v02"))
            .await
            .unwrap()
            .id
            .0,
        "t-v02"
    );
    assert_eq!(
        client.cancel_task("t-v02").await.unwrap().status.state,
        TaskState::Canceled
    );
    let push = client
        .create_push_config(
            TaskPushNotificationConfig::new("t-v02", "https://hook.example/v02").with_id("p-v02"),
        )
        .await
        .unwrap();
    assert_eq!(push.url, "https://hook.example/v02");
    let got_push = client.get_push_config("t-v02", "p-v02").await.unwrap();
    assert_eq!(got_push.url, "https://hook.example/v02");

    let listed_push = client
        .list_push_configs(ListPushConfigsParams::new("t-v02"))
        .await
        .unwrap();
    assert_eq!(listed_push.configs.len(), 1);
    client.delete_push_config("t-v02", "p-v02").await.unwrap();

    // Unsupported v0.3+/v1.0 methods fail cleanly on v0.2.
    assert!(client.list_tasks(ListTasksParams::default()).await.is_err());
    assert!(client.get_extended_agent_card().await.is_err());

    let methods = seen_methods.lock().unwrap().clone();
    assert!(methods.contains(&"message/send".to_owned()));
    assert!(methods.contains(&"message/stream".to_owned()));
    assert!(methods.contains(&"tasks/pushNotificationConfig/set".to_owned()));

    handle.abort();
}

// ── 4. Thin v0.1.0 Client Shim + /.well-known/agent.json + Part.type ────────

#[tokio::test]
async fn v01_client_shim_discovery_fallback_and_roundtrip() {
    let seen: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_srv = Arc::clone(&seen);
    let url_holder: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let url_srv = Arc::clone(&url_holder);

    let (addr, handle) = spawn_mock_http(move |method, path, headers, body| {
        if method == Method::GET && path == "/.well-known/agent-card.json" {
            return Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body(Full::new(Bytes::from_static(b"not found")))
                .unwrap();
        }
        if method == Method::GET && path == "/.well-known/agent.json" {
            let base = url_srv.lock().unwrap().clone();
            // Genuine v0.1.0 card: no protocolVersion, no description, uses `authentication`.
            let card = json!({
                "name": "legacy-v01-agent",
                "url": base,
                "version": "0.1.0",
                "capabilities": { "streaming": true, "pushNotifications": true },
                "authentication": { "schemes": ["Bearer"] },
                "skills": [{ "id": "s1", "name": "S1" }]
            });
            return Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "application/json")
                .body(Full::new(Bytes::from(serde_json::to_vec(&card).unwrap())))
                .unwrap();
        }
        assert!(headers.get(A2A_VERSION_HEADER).is_none());
        let rpc: Value = serde_json::from_slice(&body).unwrap();
        let rpc_method = rpc["method"].as_str().unwrap().to_owned();
        let id = rpc["id"].clone();
        seen_srv
            .lock()
            .unwrap()
            .push((rpc_method.clone(), rpc["params"].clone()));

        if rpc_method == "tasks/sendSubscribe" {
            let ev1 = json!({
                "jsonrpc": "2.0", "id": id,
                "result": {
                    "id": "t-v01-s",
                    "artifact": {
                        "index": 0,
                        "append": false,
                        "lastChunk": true,
                        "parts": [{ "type": "text", "text": "v01-chunk" }]
                    }
                }
            });
            let ev2 = json!({
                "jsonrpc": "2.0", "id": id,
                "result": {
                    "id": "t-v01-s",
                    "status": { "state": "completed" },
                    "final": true
                }
            });
            let sse = format!(
                "event: message\ndata: {}\n\nevent: message\ndata: {}\n\n",
                serde_json::to_string(&ev1).unwrap(),
                serde_json::to_string(&ev2).unwrap()
            );
            return Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Full::new(Bytes::from(sse)))
                .unwrap();
        }

        let result = match rpc_method.as_str() {
            "tasks/send" | "tasks/get" => json!({
                "id": "t-v01",
                "sessionId": "sess-42",
                "status": {
                    "state": "completed",
                    "message": {
                        "role": "agent",
                        "parts": [
                            { "type": "text", "text": "hello from v0.1" },
                            { "type": "data", "data": { "v": 1 } }
                        ]
                    }
                }
            }),
            "tasks/cancel" => json!({
                "id": "t-v01",
                "sessionId": "sess-42",
                "status": { "state": "canceled" }
            }),
            "tasks/pushNotification/set" | "tasks/pushNotification/get" => json!({
                "id": "t-v01",
                "pushNotificationConfig": {
                    "url": "https://hook.example/v01",
                    "token": "tok-01"
                }
            }),
            other => panic!("unexpected v0.1 method: {other}"),
        };
        let resp = json!({ "jsonrpc": "2.0", "id": id, "result": result });
        Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "application/json")
            .body(Full::new(Bytes::from(serde_json::to_vec(&resp).unwrap())))
            .unwrap()
    })
    .await;

    let base_url = format!("http://{addr}");
    *url_holder.lock().unwrap() = base_url.clone();

    let card = resolve_agent_card(&base_url).await.unwrap();
    // `authentication: {schemes: ["Bearer"]}` normalized into securitySchemes!
    assert!(
        card.security_schemes
            .as_ref()
            .is_some_and(|s| s.contains_key("bearer"))
    );

    let client = ClientBuilder::from_card(&card).unwrap().build().unwrap();
    assert_eq!(client.protocol_version(), ProtocolVersion::V0_1);

    let mut msg = rich_user_message("m-v01", "hi v0.1");
    msg.context_id = Some("sess-42".into());
    let SendMessageResponse::Task(t) = client
        .send_message(MessageSendParams::new(msg))
        .await
        .unwrap()
    else {
        panic!("expected Task from v0.1");
    };
    assert_eq!(t.id.0, "t-v01");
    assert_eq!(t.context_id.0, "sess-42");
    assert_eq!(t.status.state, TaskState::Completed);

    // Verify wire params used v0.1 TaskSendParams (sessionId + Part.type).
    {
        let recorded = seen.lock().unwrap();
        let (wire_method, wire_params) = &recorded[0];
        assert_eq!(wire_method, "tasks/send");
        assert_eq!(wire_params["sessionId"], "sess-42");
        assert_eq!(wire_params["message"]["parts"][0]["type"], "text");
        assert_eq!(wire_params["message"]["parts"][1]["type"], "file");
        assert_eq!(wire_params["message"]["parts"][3]["type"], "data");
    }

    // Streaming (tasks/sendSubscribe).
    let mut stream = client
        .stream_message(MessageSendParams::new(Message::new(
            MessageId::new("m-v01-s"),
            MessageRole::User,
            vec![Part::text("stream")],
        )))
        .await
        .unwrap();
    let mut saw_art = false;
    let mut saw_done = false;
    while let Some(ev) = stream.next().await {
        match ev.unwrap() {
            StreamResponse::ArtifactUpdate(au) => {
                assert_eq!(au.task_id.0, "t-v01-s");
                assert_eq!(au.last_chunk, Some(true));
                saw_art = true;
            }
            StreamResponse::StatusUpdate(su) if su.status.state == TaskState::Completed => {
                saw_done = true;
            }
            _ => {}
        }
    }
    assert!(saw_art && saw_done);

    assert_eq!(
        client
            .get_task(TaskQueryParams::new("t-v01"))
            .await
            .unwrap()
            .context_id
            .0,
        "sess-42"
    );
    assert_eq!(
        client.cancel_task("t-v01").await.unwrap().status.state,
        TaskState::Canceled
    );
    let push = client
        .create_push_config(
            TaskPushNotificationConfig::new("t-v01", "https://hook.example/v01")
                .with_token("tok-01"),
        )
        .await
        .unwrap();
    assert_eq!(push.url, "https://hook.example/v01");
    let got_push = client.get_push_config("t-v01", "").await.unwrap();
    assert_eq!(got_push.url, "https://hook.example/v01");

    // Unsupported on v0.1.
    assert!(client.list_tasks(ListTasksParams::default()).await.is_err());

    handle.abort();
}

// ── 5. Highest-Mutually-Supported Version Auto-Negotiation ──────────────────

#[test]
fn auto_negotiation_picks_highest_mutually_supported_version() {
    let mut card = AgentCard::new(
        "multi-ver",
        "1.0.0",
        AgentInterface::new("https://agent.example/v01", "JSONRPC").with_protocol_version("0.1"),
    )
    .with_interface(
        AgentInterface::new("https://agent.example/v02", "JSONRPC").with_protocol_version("0.2"),
    )
    .with_interface(
        AgentInterface::new("https://agent.example/v03", "JSONRPC").with_protocol_version("0.3"),
    )
    .with_interface(
        AgentInterface::new("https://agent.example/v10", "JSONRPC").with_protocol_version("1.0"),
    );
    card.description = "Multi-version test card".to_owned();

    let c1 = ClientBuilder::from_card(&card).unwrap().build().unwrap();
    assert_eq!(c1.protocol_version(), ProtocolVersion::V1_0);

    let c03 = ClientBuilder::from_card_with_versions(
        &card,
        &[
            ProtocolVersion::V0_1,
            ProtocolVersion::V0_2,
            ProtocolVersion::V0_3,
        ],
        &[],
    )
    .unwrap()
    .build()
    .unwrap();
    assert_eq!(c03.protocol_version(), ProtocolVersion::V0_3);

    let c02 = ClientBuilder::from_card_with_versions(
        &card,
        &[ProtocolVersion::V0_1, ProtocolVersion::V0_2],
        &[],
    )
    .unwrap()
    .build()
    .unwrap();
    assert_eq!(c02.protocol_version(), ProtocolVersion::V0_2);

    let c01 = ClientBuilder::from_card_with_versions(&card, &[ProtocolVersion::V0_1], &[])
        .unwrap()
        .build()
        .unwrap();
    assert_eq!(c01.protocol_version(), ProtocolVersion::V0_1);

    // No mutual version -> error.
    assert!(ClientBuilder::from_card_with_versions(&card, &[ProtocolVersion::V1_1], &[]).is_err());
}

// ── 6. Strict Default Server Rejects v0.3 & Absent A2A-Version ──────────────

#[tokio::test]
async fn strict_default_server_rejects_v03_and_missing_version_header() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");
    let card = build_card(&base_url, None);

    let handler = Arc::new(
        RequestHandlerBuilder::new(CompatExecutor)
            .with_agent_card(card.clone())
            .with_extended_agent_card(card)
            .with_push_config_store(InMemoryPushConfigStore::new())
            .with_push_sender(HttpPushSender::new().allow_private_urls().allow_http())
            .allow_unauthenticated_extended_card()
            .build()
            .unwrap(),
    );
    // Strict default (NO `.with_v0_compat()`).
    let dispatcher = CombinedDispatcher::new(Arc::clone(&handler));
    let server_handle = tokio::spawn(async move {
        let _ = Server::from_listener(listener)
            .serve_with_shutdown(dispatcher, std::future::pending())
            .await;
    });

    // Legacy /.well-known/agent.json is NOT served on strict v1.0 server:
    // without A2A-Version it hits the version gate (400), and with A2A-Version: 1.0 it returns 404.
    let (st, _, _) = raw_http(
        Method::GET,
        &format!("{base_url}/.well-known/agent.json"),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st_v1, _, _) = raw_http(
        Method::GET,
        &format!("{base_url}/.well-known/agent.json"),
        &[(A2A_VERSION_HEADER, "1.0")],
        None,
    )
    .await;
    assert_eq!(st_v1, StatusCode::NOT_FOUND);

    // Absent A2A-Version header -> VersionNotSupported (-32009).
    let (st, _, body) = raw_http(
        Method::POST,
        &format!("{base_url}/"),
        &[("content-type", "application/json")],
        Some(
            serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "message/send",
                "params": {}
            }))
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let err_json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(err_json["error"]["code"], -32009);

    // Explicit A2A-Version: 0.3 -> VersionNotSupported (-32009).
    let (_, _, body03) = raw_http(
        Method::POST,
        &format!("{base_url}/"),
        &[
            ("content-type", "application/json"),
            (A2A_VERSION_HEADER, "0.3"),
        ],
        Some(
            serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "message/send",
                "params": {}
            }))
            .unwrap(),
        ),
    )
    .await;
    let err03: Value = serde_json::from_slice(&body03).unwrap();
    assert_eq!(err03["error"]["code"], -32009);

    // Ensure v1.0 request still works with A2A-Version: 1.0 (and strict card has no protocolVersion).
    let (st_card, _, card_bytes) = raw_http(
        Method::GET,
        &format!("{base_url}/.well-known/agent-card.json"),
        &[],
        None,
    )
    .await;
    assert_eq!(st_card, StatusCode::OK);
    let strict_card: Value = serde_json::from_slice(&card_bytes).unwrap();
    assert!(strict_card.get("protocolVersion").is_none());

    // Ensure strict gRPC dispatcher does NOT mount a2a.v1.A2AService.
    #[cfg(feature = "grpc")]
    {
        use a2a_protocol_sdk::server::dispatch::{GrpcConfig, GrpcDispatcher};
        let gl = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gaddr = gl.local_addr().unwrap();
        let gurl = format!("http://{gaddr}");
        let grpc = GrpcDispatcher::new(Arc::clone(&handler), GrpcConfig::default());
        let gh = tokio::spawn(async move {
            let _ = grpc.serve_with_shutdown(gl, std::future::pending()).await;
        });

        let v03_grpc_card = AgentCard::new(
            "v03-only-grpc",
            "0.3.0",
            AgentInterface::new(&gurl, "GRPC").with_protocol_version("0.3"),
        );
        let client =
            ClientBuilder::from_card_with_versions(&v03_grpc_card, &[ProtocolVersion::V0_3], &[])
                .unwrap()
                .build_async()
                .await
                .unwrap();
        let res = client
            .send_message(MessageSendParams::new(Message::new(
                MessageId::new("m-unimpl"),
                MessageRole::User,
                vec![Part::text("nope")],
            )))
            .await;
        assert!(
            res.is_err(),
            "strict v1.0 gRPC server must reject v0.3 service calls"
        );
        gh.abort();
    }

    // Confirm header constant is still used.
    let _ = A2A_EXTENSIONS_HEADER;

    server_handle.abort();
}

// ── 7. Protocol Hardening & TCK Edge Cases ──────────────────────────────────

#[tokio::test]
async fn v03_protocol_edge_cases_and_axum_router() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");

    let card = build_card(&base_url, None);
    let handler = Arc::new(
        RequestHandlerBuilder::new(CompatExecutor)
            .with_agent_card(card.clone())
            .with_extended_agent_card(card)
            .with_push_config_store(InMemoryPushConfigStore::new())
            .with_push_sender(HttpPushSender::new().allow_private_urls().allow_http())
            .allow_unauthenticated_extended_card()
            .build()
            .unwrap(),
    );

    let dispatcher = CombinedDispatcher::with_config(
        Arc::clone(&handler),
        DispatchConfig::default().with_v0_compat(),
    );
    let server_handle = tokio::spawn(async move {
        let _ = Server::from_listener(listener)
            .serve_with_shutdown(dispatcher, std::future::pending())
            .await;
    });

    // 7a. JSON-RPC Invalid Request (-32600) echoes valid string/number `id`
    // while keeping `id: null` for invalid id types.
    let (st, _, body) = raw_http(
        Method::POST,
        &format!("{base_url}/"),
        &[("content-type", "application/json")],
        Some(
            serde_json::to_vec(&json!({
                "jsonrpc": "1.0",
                "id": "bad-ver-1",
                "method": "tasks/get",
                "params": {"id": "t1"}
            }))
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["error"]["code"], -32600);
    assert_eq!(v["id"], "bad-ver-1");

    let (st, _, body) = raw_http(
        Method::POST,
        &format!("{base_url}/"),
        &[("content-type", "application/json")],
        Some(serde_json::to_vec(&json!({"jsonrpc": "2.0", "id": 42})).unwrap()),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["error"]["code"], -32600);
    assert_eq!(v["id"], 42);

    // 7b. Create a task, set push config WITHOUT explicit id, then fetch via
    // `pushNotificationConfigId: "default"` on both JSON-RPC and REST, and verify
    // REST returns lowerCamelCase `pushNotificationConfig`.
    let v03_rpc = ClientBuilder::new(&base_url)
        .with_protocol_version(ProtocolVersion::V0_3)
        .build()
        .unwrap();
    let SendMessageResponse::Task(task) = v03_rpc
        .send_message(MessageSendParams::new(Message::new(
            MessageId::new("m-edge-push"),
            MessageRole::User,
            vec![Part::text("hello")],
        )))
        .await
        .unwrap()
    else {
        panic!("expected task");
    };

    let (st, _, set_body) = raw_http(
        Method::POST,
        &format!("{base_url}/"),
        &[("content-type", "application/json")],
        Some(
            serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": "set-no-id",
                "method": "tasks/pushNotificationConfig/set",
                "params": {
                    "id": task.id.0,
                    "pushNotificationConfig": { "url": "https://hook.example/default-test" }
                }
            }))
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let set_json: Value = serde_json::from_slice(&set_body).unwrap();
    assert_eq!(
        set_json["result"]["pushNotificationConfig"]["url"],
        "https://hook.example/default-test"
    );

    let (st, _, get_default_body) = raw_http(
        Method::POST,
        &format!("{base_url}/"),
        &[("content-type", "application/json")],
        Some(
            serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": "get-default",
                "method": "tasks/pushNotificationConfig/get",
                "params": { "id": task.id.0, "pushNotificationConfigId": "default" }
            }))
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let get_default_json: Value = serde_json::from_slice(&get_default_body).unwrap();
    assert_eq!(
        get_default_json["result"]["pushNotificationConfig"]["url"],
        "https://hook.example/default-test"
    );

    // REST GET /v1/tasks/{id}/pushNotificationConfigs/default returns camelCase pushNotificationConfig.
    let (st, _, rest_default_body) = raw_http(
        Method::GET,
        &format!(
            "{base_url}/v1/tasks/{}/pushNotificationConfigs/default",
            task.id.0
        ),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let rest_default_json: Value = serde_json::from_slice(&rest_default_body).unwrap();
    assert_eq!(
        rest_default_json["pushNotificationConfig"]["url"],
        "https://hook.example/default-test"
    );

    // Nonexistent task with "default" still returns TaskNotFound (-32001).
    let (st, _, missing_push) = raw_http(
        Method::POST,
        &format!("{base_url}/"),
        &[("content-type", "application/json")],
        Some(
            serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": "get-missing",
                "method": "tasks/pushNotificationConfig/get",
                "params": { "id": "does-not-exist", "pushNotificationConfigId": "default" }
            }))
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let missing_json: Value = serde_json::from_slice(&missing_push).unwrap();
    assert_eq!(missing_json["error"]["code"], -32001);

    // 7c. v0.3 tasks/resubscribe on nonexistent task with Accept: text/event-stream
    // returns text/event-stream containing JSON-RPC error frame, and our v0.3 client
    // surfaces it as TaskNotFound.
    let (st, hdrs, sse_err_body) = raw_http(
        Method::POST,
        &format!("{base_url}/"),
        &[
            ("content-type", "application/json"),
            ("accept", "text/event-stream"),
        ],
        Some(
            serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": "resub-missing",
                "method": "tasks/resubscribe",
                "params": { "id": "nonexistent-task" }
            }))
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        hdrs.get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.starts_with("text/event-stream")),
        "expected text/event-stream, got {:?}",
        hdrs.get("content-type")
    );
    let sse_text = String::from_utf8_lossy(&sse_err_body);
    assert!(
        sse_text.contains("-32001"),
        "expected -32001 in SSE frame: {sse_text}"
    );

    let client_resub = v03_rpc.subscribe_to_task("nonexistent-task").await;
    assert!(
        matches!(
            client_resub,
            Err(a2a_protocol_sdk::client::ClientError::Protocol(ref e))
                if e.code == a2a_protocol_sdk::types::ErrorCode::TaskNotFound
        ),
        "v0.3 client must decode SSE leading error frame as TaskNotFound"
    );

    // 7d. RestDispatcher must NOT fall through non-/v1/... paths to v1.0 when
    // negotiated protocol_version == V0_3.
    let (st, hdrs, _) = raw_http(
        Method::POST,
        &format!("{base_url}/message:send"),
        &[
            ("content-type", "application/json"),
            (A2A_VERSION_HEADER, "0.3"),
        ],
        Some(
            serde_json::to_vec(&json!({
                "message": {
                    "messageId": "m-wrong-path",
                    "role": "ROLE_USER",
                    "parts": [{"text": "nope"}]
                }
            }))
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(
        hdrs.get(A2A_VERSION_HEADER).and_then(|v| v.to_str().ok()),
        Some("0.3")
    );

    // 7e. A2aRouter (Axum) with_v0_compat serves /.well-known/agent.json, /v1/message:send,
    // and rejects non-/v1 paths negotiated as 0.3 with 404.
    #[cfg(feature = "axum")]
    {
        use a2a_protocol_sdk::server::A2aRouter;

        let ax_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ax_addr = ax_listener.local_addr().unwrap();
        let ax_base = format!("http://{ax_addr}");
        let ax_router = A2aRouter::combined_with_config(
            Arc::clone(&handler),
            DispatchConfig::default().with_v0_compat(),
        );
        let ax_handle = tokio::spawn(async move {
            let _ = Server::from_listener(ax_listener)
                .serve_with_shutdown(ax_router, std::future::pending())
                .await;
        });

        let (st, _, legacy_card) = raw_http(
            Method::GET,
            &format!("{ax_base}/.well-known/agent.json"),
            &[],
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let legacy_val: Value = serde_json::from_slice(&legacy_card).unwrap();
        assert_eq!(legacy_val["protocolVersion"], "0.3.0");

        let ax_v03_rest = ClientBuilder::new(&ax_base)
            .with_protocol_binding("HTTP+JSON")
            .with_protocol_version(ProtocolVersion::V0_3)
            .build()
            .unwrap();
        let SendMessageResponse::Task(ax_task) = ax_v03_rest
            .send_message(MessageSendParams::new(Message::new(
                MessageId::new("m-axum-v03"),
                MessageRole::User,
                vec![Part::text("hello-axum-v03")],
            )))
            .await
            .unwrap()
        else {
            panic!("expected Task from A2aRouter /v1/message:send");
        };
        assert_eq!(ax_task.status.state, TaskState::Completed);

        let (st, _, _) = raw_http(
            Method::POST,
            &format!("{ax_base}/message:send"),
            &[
                ("content-type", "application/json"),
                (A2A_VERSION_HEADER, "0.3"),
            ],
            Some(b"{}".to_vec()),
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND);

        ax_handle.abort();
    }

    server_handle.abort();
}

// ── 8. Review Hardening Regressions ─────────────────────────────────────────

#[tokio::test]
async fn v03_review_hardening_regressions() {
    use a2a_protocol_sdk::types::security::{
        HttpAuthSecurityScheme, SecurityRequirement, SecurityScheme, StringList,
    };
    use std::collections::HashMap;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");

    let mut card = build_card(&base_url, None);
    let mut schemes = HashMap::new();
    schemes.insert(
        "bearer".to_owned(),
        SecurityScheme::Http(HttpAuthSecurityScheme::new("bearer")),
    );
    card.security_schemes = Some(schemes);
    let mut req_map = HashMap::new();
    req_map.insert("bearer".to_owned(), StringList::new(Vec::<String>::new()));
    card.security_requirements = Some(vec![SecurityRequirement::new(req_map)]);

    let handler = Arc::new(
        RequestHandlerBuilder::new(CompatExecutor)
            .with_agent_card(card.clone())
            .with_extended_agent_card(card)
            .with_push_config_store(InMemoryPushConfigStore::new())
            .with_push_sender(HttpPushSender::new().allow_private_urls().allow_http())
            .authenticated_upstream()
            .allow_unauthenticated_extended_card()
            .build()
            .unwrap(),
    );

    let dispatcher = CombinedDispatcher::with_config(
        Arc::clone(&handler),
        DispatchConfig::default().with_v0_compat(),
    );
    let server_handle = tokio::spawn(async move {
        let _ = Server::from_listener(listener)
            .serve_with_shutdown(dispatcher, std::future::pending())
            .await;
    });

    // 8a. Dual-version /.well-known/agent-card.json MUST emit v0.3-compatible
    // securitySchemes on headerless requests (v0.3 clients never send
    // A2A-Version), while A2A-Version: 1.0 returns v1.0 securitySchemes, and
    // BOTH deserialize into canonical v1.0 AgentCard.
    let (st, _, dual_bytes) = raw_http(
        Method::GET,
        &format!("{base_url}/.well-known/agent-card.json"),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let dual_val: Value = serde_json::from_slice(&dual_bytes).unwrap();
    assert_eq!(
        dual_val["securitySchemes"]["bearer"]["type"], "http",
        "headerless dual card must emit v0.3-valid securitySchemes: {dual_val}"
    );
    let dual_parsed: AgentCard = serde_json::from_slice(&dual_bytes)
        .expect("v1.0 AgentCard must also deserialize dual card with v0.3 securitySchemes");
    assert!(dual_parsed.security_schemes.is_some());

    let (st, _, v1_bytes) = raw_http(
        Method::GET,
        &format!("{base_url}/.well-known/agent-card.json"),
        &[(A2A_VERSION_HEADER, "1.0")],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let v1_val: Value = serde_json::from_slice(&v1_bytes).unwrap();
    assert!(v1_val["securitySchemes"]["bearer"]["httpAuthSecurityScheme"].is_object());

    // 8b. v0.3 REST client configured with a tenant MUST NOT prepend
    // `/{tenant}/v1/...` or fail with 404.
    let v03_rest_with_tenant = ClientBuilder::new(&base_url)
        .with_protocol_binding("HTTP+JSON")
        .with_protocol_version(ProtocolVersion::V0_3)
        .with_tenant("acme-corp")
        .build()
        .unwrap();
    let SendMessageResponse::Task(task_a) = v03_rest_with_tenant
        .send_message(MessageSendParams::new(Message::new(
            MessageId::new("m-tenant-a"),
            MessageRole::User,
            vec![Part::text("task-a")],
        )))
        .await
        .expect("v0.3 REST send with tenant configured must hit /v1/message:send")
    else {
        panic!("expected Task A");
    };
    let SendMessageResponse::Task(task_b) = v03_rest_with_tenant
        .send_message(MessageSendParams::new(Message::new(
            MessageId::new("m-tenant-b"),
            MessageRole::User,
            vec![Part::text("task-b")],
        )))
        .await
        .unwrap()
    else {
        panic!("expected Task B");
    };

    // 8c. Security: POST /v1/tasks/{task_a}/pushNotificationConfigs MUST bind
    // to URL path `task_a` even if JSON body names `task_b`, and MUST honor
    // `?config_id=` query parameter; list MUST honor snake_case `?page_size=1`.
    let (st, _, body) = raw_http(
        Method::POST,
        &format!(
            "{base_url}/v1/tasks/{}/pushNotificationConfigs?config_id=from-query",
            task_a.id.0
        ),
        &[("content-type", "application/json")],
        Some(
            serde_json::to_vec(&json!({
                "name": format!("tasks/{}/pushNotificationConfigs/smuggled", task_b.id.0),
                "pushNotificationConfig": {
                    "url": "https://hook.example/bound-to-a"
                }
            }))
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let created: Value = serde_json::from_slice(&body).unwrap();
    assert!(
        created["name"]
            .as_str()
            .is_some_and(|n| n.starts_with(&format!("tasks/{}/", task_a.id.0))),
        "webhook must attach to path task_a, NOT body task_b: {created}"
    );
    let task_b_configs = v03_rest_with_tenant
        .list_push_configs(ListPushConfigsParams::new(task_b.id.0.clone()))
        .await
        .unwrap();
    assert!(
        task_b_configs.configs.is_empty(),
        "body task_id smuggling must not attach webhook to task_b"
    );

    // Create a second push config on task_a with query config_id when body omits id/name.
    let (st, _, q_body) = raw_http(
        Method::POST,
        &format!(
            "{base_url}/v1/tasks/{}/pushNotificationConfigs?config_id=query-only-id",
            task_a.id.0
        ),
        &[("content-type", "application/json")],
        Some(
            serde_json::to_vec(&json!({
                "pushNotificationConfig": {
                    "url": "https://hook.example/from-query"
                }
            }))
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let q_json: Value = serde_json::from_slice(&q_body).unwrap();
    assert_eq!(q_json["pushNotificationConfig"]["id"], "query-only-id");

    // Verify snake_case `?page_size=1` on GET /v1/tasks/{id}/pushNotificationConfigs.
    let (st, _, page_body) = raw_http(
        Method::GET,
        &format!(
            "{base_url}/v1/tasks/{}/pushNotificationConfigs?page_size=1",
            task_a.id.0
        ),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let page_json: Value = serde_json::from_slice(&page_body).unwrap();
    assert_eq!(
        page_json["configs"].as_array().map(Vec::len),
        Some(1),
        "snake_case page_size=1 must be honored: {page_json}"
    );

    // 8d. JsonRpcDispatcher MUST NOT echo X-A2A-Extensions on v1.0 requests or
    // rejected version requests.
    let (st, hdrs, _) = raw_http(
        Method::POST,
        &format!("{base_url}/"),
        &[
            ("content-type", "application/json"),
            (A2A_VERSION_HEADER, "1.0"),
            (A2A_LEGACY_EXTENSIONS_HEADER, TEST_EXTENSION_URI),
        ],
        Some(
            serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": "v1-legacy-ext",
                "method": "GetTask",
                "params": { "id": task_a.id.0 }
            }))
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        hdrs.get(A2A_EXTENSIONS_HEADER).is_none()
            && hdrs.get(A2A_LEGACY_EXTENSIONS_HEADER).is_none(),
        "v1.0 request sending only legacy X-A2A-Extensions must not echo extensions: {hdrs:?}"
    );

    let (_, hdrs_bad_ver, _) = raw_http(
        Method::POST,
        &format!("{base_url}/"),
        &[
            ("content-type", "application/json"),
            (A2A_VERSION_HEADER, "2.0"),
            (A2A_EXTENSIONS_HEADER, TEST_EXTENSION_URI),
        ],
        Some(
            serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": "bad-ver-ext",
                "method": "GetTask",
                "params": { "id": task_a.id.0 }
            }))
            .unwrap(),
        ),
    )
    .await;
    assert!(
        hdrs_bad_ver.get(A2A_EXTENSIONS_HEADER).is_none()
            && hdrs_bad_ver.get(A2A_LEGACY_EXTENSIONS_HEADER).is_none(),
        "version-rejected JSON-RPC response must not echo extensions: {hdrs_bad_ver:?}"
    );

    // 8e. Balanced v0.3 client works end-to-end (must not hit v1.0 typed fast path).
    let endpoints = a2a_protocol_sdk::client::balance::StaticEndpoints::new([&base_url]);
    let balanced_v03 = ClientBuilder::new(&base_url)
        .with_protocol_version(ProtocolVersion::V0_3)
        .with_balancing(
            endpoints,
            a2a_protocol_sdk::client::balance::BalancePolicy::default(),
        )
        .build()
        .unwrap();
    let SendMessageResponse::Task(bal_task) = balanced_v03
        .send_message(MessageSendParams::new(Message::new(
            MessageId::new("m-bal-v03"),
            MessageRole::User,
            vec![Part::text("balanced-v03")],
        )))
        .await
        .expect("balanced v0.3 client must succeed")
    else {
        panic!("expected Task from balanced v0.3 client");
    };
    assert_eq!(bal_task.status.state, TaskState::Completed);

    // 8f. Dual-version gRPC server: lf.a2a.v1.A2AService MUST reject 0.3 and
    // missing a2a-version metadata; strict v0.3 gRPC server MUST NOT mount
    // lf.a2a.v1.A2AService at all.
    #[cfg(feature = "grpc")]
    {
        use a2a_protocol_sdk::server::dispatch::{GrpcConfig, GrpcDispatcher};
        use a2a_protocol_sdk::types::proto as apb;

        let get_task_path =
            hyper::http::uri::PathAndQuery::from_static("/lf.a2a.v1.A2AService/GetTask");

        // Dual gRPC server
        let dl = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let daddr = dl.local_addr().unwrap();
        let durl = format!("http://{daddr}");
        let dual_grpc =
            GrpcDispatcher::new(Arc::clone(&handler), GrpcConfig::default().with_v0_compat());
        let dh = tokio::spawn(async move {
            let _ = dual_grpc
                .serve_with_shutdown(dl, std::future::pending())
                .await;
        });

        let channel = tonic::transport::Endpoint::from_shared(durl.clone())
            .unwrap()
            .connect()
            .await
            .unwrap();
        let mut grpc = tonic::client::Grpc::new(channel);
        grpc.ready().await.unwrap();
        let codec = tonic_prost::ProstCodec::<apb::GetTaskRequest, apb::Task>::default();

        // Missing a2a-version on lf.a2a.v1 MUST fail with FailedPrecondition (VersionNotSupported).
        let err_missing = grpc
            .unary(
                tonic::Request::new(apb::GetTaskRequest {
                    id: task_a.id.0.clone(),
                    ..Default::default()
                }),
                get_task_path.clone(),
                codec.clone(),
            )
            .await
            .expect_err("lf.a2a.v1 must reject missing a2a-version even on dual server");
        assert_eq!(err_missing.code(), tonic::Code::FailedPrecondition);

        // Explicit a2a-version: 0.3 on lf.a2a.v1 MUST also fail with FailedPrecondition.
        grpc.ready().await.unwrap();
        let mut req03 = tonic::Request::new(apb::GetTaskRequest {
            id: task_a.id.0.clone(),
            ..Default::default()
        });
        req03
            .metadata_mut()
            .insert("a2a-version", "0.3".parse().unwrap());
        let err_03 = grpc
            .unary(req03, get_task_path.clone(), codec.clone())
            .await
            .expect_err("lf.a2a.v1 must reject a2a-version: 0.3 on dual server");
        assert_eq!(err_03.code(), tonic::Code::FailedPrecondition);

        dh.abort();

        // Strict v0.3-only gRPC server: lf.a2a.v1 MUST be Unimplemented while a2a.v1 succeeds!
        let sl = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let saddr = sl.local_addr().unwrap();
        let surl = format!("http://{saddr}");
        let strict_v03_grpc = GrpcDispatcher::new(
            Arc::clone(&handler),
            GrpcConfig::default().with_supported_versions([ProtocolVersion::V0_3]),
        );
        let sh = tokio::spawn(async move {
            let _ = strict_v03_grpc
                .serve_with_shutdown(sl, std::future::pending())
                .await;
        });

        let schannel = tonic::transport::Endpoint::from_shared(surl.clone())
            .unwrap()
            .connect()
            .await
            .unwrap();
        let mut sgrpc = tonic::client::Grpc::new(schannel);
        sgrpc.ready().await.unwrap();
        let mut req10 = tonic::Request::new(apb::GetTaskRequest {
            id: task_a.id.0.clone(),
            ..Default::default()
        });
        req10
            .metadata_mut()
            .insert("a2a-version", "1.0".parse().unwrap());
        let err_unimpl = sgrpc
            .unary(req10, get_task_path, codec)
            .await
            .expect_err("strict v0.3 gRPC server must not mount lf.a2a.v1.A2AService");
        assert_eq!(err_unimpl.code(), tonic::Code::Unimplemented);

        let v03_client = ClientBuilder::new(&surl)
            .with_protocol_binding("GRPC")
            .with_protocol_version(ProtocolVersion::V0_3)
            .build_async()
            .await
            .unwrap();
        let got = v03_client
            .get_task(TaskQueryParams::new(task_a.id.0.clone()))
            .await
            .expect("strict v0.3 gRPC server must still serve a2a.v1.A2AService");
        assert_eq!(got.id, task_a.id);

        sh.abort();
    }

    // 8g. WebSocketDispatcher must never accept 0.x even if passed to with_supported_versions.
    #[cfg(feature = "websocket")]
    {
        use a2a_protocol_sdk::server::dispatch::websocket::WebSocketDispatcher;

        let wl = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let waddr = wl.local_addr().unwrap();
        let ws = Arc::new(
            WebSocketDispatcher::new(Arc::clone(&handler))
                .with_supported_versions([ProtocolVersion::V0_3]),
        );
        let wh = tokio::spawn(async move {
            let _ = ws.serve_with_shutdown(wl, std::future::pending()).await;
        });

        let (st, _, _) = raw_http(
            Method::GET,
            &format!("http://{waddr}/"),
            &[
                ("upgrade", "websocket"),
                ("connection", "Upgrade"),
                ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
                ("sec-websocket-version", "13"),
                (A2A_VERSION_HEADER, "0.3"),
            ],
            None,
        )
        .await;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "WebSocketDispatcher must reject A2A-Version: 0.3"
        );
        wh.abort();
    }

    // 8h. Dual-version A2aRouter: v1.0 tenant literally named "v1" + CORS preflight on /v1/*.
    #[cfg(feature = "axum")]
    {
        use a2a_protocol_sdk::server::A2aRouter;
        use a2a_protocol_sdk::server::dispatch::CorsConfig;

        let ax_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ax_addr = ax_listener.local_addr().unwrap();
        let ax_base = format!("http://{ax_addr}");
        let ax_router = A2aRouter::combined_with_config(
            Arc::clone(&handler),
            DispatchConfig::default().with_v0_compat(),
        )
        .with_cors(CorsConfig::permissive());
        let ax_handle = tokio::spawn(async move {
            let _ = Server::from_listener(ax_listener)
                .serve_with_shutdown(ax_router, std::future::pending())
                .await;
        });

        let (st, hdrs, _) = raw_http(
            Method::OPTIONS,
            &format!("{ax_base}/v1/message:send"),
            &[
                ("origin", "https://app.example"),
                ("access-control-request-method", "POST"),
            ],
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        assert!(hdrs.get("access-control-allow-origin").is_some());

        let (st, hdrs, body) = raw_http(
            Method::POST,
            &format!("{ax_base}/v1/message:send"),
            &[
                ("content-type", "application/json"),
                (A2A_VERSION_HEADER, "1.0"),
            ],
            Some(
                serde_json::to_vec(&json!({
                    "message": {
                        "messageId": "m-tenant-v1",
                        "role": "ROLE_USER",
                        "parts": [{"text": "hello tenant v1"}]
                    }
                }))
                .unwrap(),
            ),
        )
        .await;
        assert_eq!(
            st,
            StatusCode::OK,
            "v1.0 tenant literally named 'v1' must succeed: {}",
            String::from_utf8_lossy(&body)
        );
        assert_eq!(
            hdrs.get(A2A_VERSION_HEADER).and_then(|v| v.to_str().ok()),
            Some("1.0")
        );

        ax_handle.abort();
    }

    // 8i. DispatchConfig::with_supported_versions must filter out unservable v0.1/v0.2.
    let cfg_v01 = DispatchConfig::default()
        .with_supported_versions([ProtocolVersion::V0_1, ProtocolVersion::V0_2]);
    assert_eq!(cfg_v01.supported_versions, vec![ProtocolVersion::V1_0]);

    server_handle.abort();
}
