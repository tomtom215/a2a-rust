// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! `BIND-EQUIV-002` (spec §5.1): "all supported protocols MUST return
//! semantically equivalent results for the same requests."
//!
//! Two readings, both tested. The same request sent over each binding makes
//! a task that differs only in what the server mints per call (ids and
//! timestamps). And one task read through each binding is the same task,
//! field for field, after each binding's wire encoding and this SDK's
//! decoding of it.

use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::params::{ListPushConfigsParams, ListTasksParams, TaskQueryParams};
use a2a_protocol_types::parse_iso8601_to_unix_millis;
use a2a_protocol_types::push::TaskPushNotificationConfig;
use serde_json::Value;

use crate::functionality::{HOOK, drain, params, send};
use crate::harness::{Binding, COUNT, NUMBERED, serve};

/// What the server mints per call, and so may differ between two calls
/// that asked the same thing.
const MINTED: [&str; 7] = [
    "id",
    "contextId",
    "taskId",
    "messageId",
    "timestamp",
    "createdAt",
    "updatedAt",
];

fn without_minted(mut value: Value) -> Value {
    fn strip(v: &mut Value) {
        match v {
            Value::Object(map) => {
                for key in MINTED {
                    map.remove(key);
                }
                map.values_mut().for_each(strip);
            }
            Value::Array(items) => items.iter_mut().for_each(strip),
            _ => {}
        }
    }
    strip(&mut value);
    value
}

/// Replaces every `timestamp` with the instant it names, in Unix
/// milliseconds. The JSON bindings carry the string the server stored
/// (`…34.160Z`); gRPC carries a `google.protobuf.Timestamp`, which this
/// SDK's client renders with the fraction's trailing zeros trimmed
/// (`…34.16Z`). Both are RFC 3339 for the same instant, which is what a
/// timestamp means; the strings differ about one run in twenty, whenever
/// the millisecond ends in zero.
fn as_instants(mut value: Value) -> Value {
    fn walk(v: &mut Value) {
        match v {
            Value::Object(map) => {
                for (key, field) in map.iter_mut() {
                    if matches!(key.as_str(), "timestamp" | "createdAt" | "updatedAt") {
                        let at = field.as_str().and_then(parse_iso8601_to_unix_millis);
                        *field = Value::from(at.expect("an RFC 3339 timestamp"));
                    } else {
                        walk(field);
                    }
                }
            }
            Value::Array(items) => items.iter_mut().for_each(walk),
            _ => {}
        }
    }
    walk(&mut value);
    value
}

fn all_equal(answers: &[(Binding, Value)], what: &str) {
    let (first, expected) = &answers[0];
    for (binding, answer) in &answers[1..] {
        assert_eq!(
            answer, expected,
            "{what}: {binding:?} and {first:?} answer differently"
        );
    }
}

/// The same `SendMessage` over each binding: the same task, ids aside.
#[tokio::test]
async fn bind_equiv_002_the_same_send_gets_the_same_task_on_every_binding() {
    let agent = serve(false, true).await;
    let mut answers = Vec::new();
    for binding in Binding::ALL {
        let client = agent.client(binding, None).await;
        let task = send(&client, "the same words")
            .await
            .unwrap_or_else(|e| panic!("{binding:?}: {e}"));
        answers.push((binding, without_minted(serde_json::to_value(task).unwrap())));
    }
    // Not vacuous: the answer carries the state and the echoed artifact.
    let task = &answers[0].1;
    assert_eq!(task["status"]["state"], "TASK_STATE_COMPLETED", "{task}");
    assert_eq!(task["artifacts"][0]["parts"][0]["text"], "the same words");
    all_equal(&answers, "SendMessage");
}

/// The same `SendStreamingMessage` over each binding: the same events, in
/// the same order, ids aside.
#[tokio::test]
async fn bind_equiv_002_the_same_stream_carries_the_same_events_on_every_binding() {
    let agent = serve(false, true).await;
    let mut answers = Vec::new();
    for binding in Binding::ALL {
        let client = agent.client(binding, None).await;
        let events = drain(client.stream_message(params("streamed")).await.unwrap())
            .await
            .unwrap_or_else(|e| panic!("{binding:?}: {e}"));
        answers.push((
            binding,
            without_minted(serde_json::to_value(events).unwrap()),
        ));
    }
    assert!(
        answers[0].1.as_array().is_some_and(|e| e.len() >= 3),
        "a task, an artifact and a final status at least: {}",
        answers[0].1
    );
    all_equal(&answers, "SendStreamingMessage");
}

/// Spec §3.5.2: events are delivered "in the order they were generated",
/// "regardless of protocol binding". The test above shows the bindings agree
/// with each other; this shows each agrees with the agent: sixteen
/// artifacts written `a0` to `a15` arrive as `a0` to `a15` on every binding,
/// after the task and its `WORKING` update and before the final status.
#[tokio::test]
async fn bind_equiv_002_every_binding_delivers_events_in_generation_order() {
    let agent = serve(false, true).await;
    let expected: Vec<String> = (0..NUMBERED).map(|n| format!("a{n}")).collect();
    for binding in Binding::ALL {
        let client = agent.client(binding, None).await;
        let events = drain(client.stream_message(params(COUNT)).await.unwrap())
            .await
            .unwrap_or_else(|e| panic!("{binding:?}: {e}"));
        let shape: Vec<String> = events
            .iter()
            .map(|e| match e {
                StreamResponse::Task(_) => "task".to_owned(),
                StreamResponse::StatusUpdate(u) => format!("status:{}", u.status.state),
                StreamResponse::ArtifactUpdate(a) => a.artifact.id.0.clone(),
                StreamResponse::Message(_) => "message".to_owned(),
                _ => "other".to_owned(),
            })
            .collect();
        let mut want = vec!["task".to_owned(), "status:TASK_STATE_WORKING".to_owned()];
        want.extend(expected.iter().cloned());
        want.push("status:TASK_STATE_COMPLETED".to_owned());
        assert_eq!(shape, want, "{binding:?}");
    }
}

/// One task, read through each binding: `GetTask` (with and without a
/// history limit) and `ListTasks` give the same task, field for field.
#[tokio::test]
async fn bind_equiv_002_one_task_reads_the_same_through_every_binding() {
    let agent = serve(false, true).await;
    let made = send(&agent.client(Binding::JsonRpc, None).await, "read me")
        .await
        .expect("send");
    let id = made.id.0.clone();

    let mut got = Vec::new();
    let mut trimmed = Vec::new();
    let mut listed = Vec::new();
    for binding in Binding::ALL {
        let client = agent.client(binding, None).await;
        let task = client.get_task(TaskQueryParams::new(&id)).await.unwrap();
        got.push((binding, as_instants(serde_json::to_value(task).unwrap())));
        let task = client
            .get_task(TaskQueryParams::new(&id).with_history_length(0))
            .await
            .unwrap();
        trimmed.push((binding, as_instants(serde_json::to_value(task).unwrap())));
        let page = client.list_tasks(ListTasksParams::default()).await.unwrap();
        listed.push((
            binding,
            as_instants(serde_json::to_value(page.tasks).unwrap()),
        ));
    }
    assert_eq!(got[0].1["id"], id.as_str());
    assert!(trimmed[0].1.get("history").is_none(), "{}", trimmed[0].1);
    all_equal(&got, "GetTask");
    all_equal(&trimmed, "GetTask with historyLength 0");
    all_equal(&listed, "ListTasks");
}

/// A push config made over one binding reads back the same through every
/// binding.
#[tokio::test]
async fn bind_equiv_002_one_push_config_reads_the_same_through_every_binding() {
    let agent = serve(false, true).await;
    let rpc = agent.client(Binding::JsonRpc, None).await;
    let task = send(&rpc, "configure me").await.expect("send");
    let id = task.id.0.clone();
    let made = rpc
        .create_push_config(TaskPushNotificationConfig::new(id.as_str(), HOOK))
        .await
        .expect("create");
    let config_id = made.id.clone().expect("id");

    let mut got = Vec::new();
    let mut listed = Vec::new();
    for binding in Binding::ALL {
        let client = agent.client(binding, None).await;
        let config = client.get_push_config(&id, &config_id).await.unwrap();
        got.push((binding, serde_json::to_value(config).unwrap()));
        let page = client
            .list_push_configs(ListPushConfigsParams::new(id.clone()))
            .await
            .unwrap();
        listed.push((binding, serde_json::to_value(page.configs).unwrap()));
    }
    assert_eq!(got[0].1["url"], HOOK);
    all_equal(&got, "GetTaskPushNotificationConfig");
    all_equal(&listed, "ListTaskPushNotificationConfigs");
}

/// Signed artifact provenance MUST verify identically over live JSON-RPC,
/// REST, and gRPC TCP connections for trailing-zero (`.530Z`, `.000Z`, `.5Z`)
/// and sub-millisecond (`.530100Z`, `.530100020Z`) `updated_at` timestamps.
#[cfg(all(feature = "signing", feature = "grpc"))]
#[tokio::test]
async fn artifact_provenance_survives_trailing_zero_and_sub_ms_timestamps_on_all_bindings() {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Arc;

    use a2a_protocol_client::transport::grpc::GrpcTransportConfig;
    use a2a_protocol_client::{ClientBuilder, GrpcTransport};
    use a2a_protocol_extensions::provenance::{ContentSigner, verify_content};
    use a2a_protocol_server::builder::RequestHandlerBuilder;
    use a2a_protocol_server::dispatch::{DispatchConfig, JsonRpcDispatcher, RestDispatcher};
    use a2a_protocol_server::streaming::EventQueueWriter;
    use a2a_protocol_server::{
        AgentExecutor, EventEmitter, GrpcConfig, GrpcDispatcher, RequestContext, Server,
    };
    use a2a_protocol_types::ProtocolVersion;
    use a2a_protocol_types::artifact::Artifact;
    use a2a_protocol_types::error::A2aResult;
    use a2a_protocol_types::events::{StreamResponse, TaskArtifactUpdateEvent};
    use a2a_protocol_types::message::{Message, Part};
    use a2a_protocol_types::params::MessageSendParams;
    use a2a_protocol_types::responses::SendMessageResponse;
    use a2a_protocol_types::signing::{Jwks, SigningKey};
    use a2a_protocol_types::task::TaskState;

    struct StampedExecutor(&'static str);
    impl AgentExecutor for StampedExecutor {
        fn execute<'a>(
            &'a self,
            ctx: &'a RequestContext,
            queue: &'a dyn EventQueueWriter,
        ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
            let ts = self.0;
            Box::pin(async move {
                let mut art = Artifact::new("art-prov", vec![Part::text("signed-body")]);
                art.updated_at = Some(ts.to_owned());
                queue
                    .write(StreamResponse::ArtifactUpdate(
                        TaskArtifactUpdateEvent::new(
                            ctx.task_id.clone(),
                            ctx.context_id.clone(),
                            art,
                        )
                        .with_last_chunk(true),
                    ))
                    .await?;
                EventEmitter::new(ctx, queue)
                    .status(TaskState::Completed)
                    .await
            })
        }
    }

    for (raw_ts, canonical_ts) in [
        ("2035-06-15T12:34:56.530Z", "2035-06-15T12:34:56.530Z"),
        ("2035-06-15T12:34:56.000Z", "2035-06-15T12:34:56Z"),
        ("2035-06-15T12:34:56.5Z", "2035-06-15T12:34:56.500Z"),
        ("2035-06-15T12:34:56.530100Z", "2035-06-15T12:34:56.530100Z"),
        (
            "2035-06-15T12:34:56.530100020Z",
            "2035-06-15T12:34:56.530100020Z",
        ),
    ] {
        let signing_key = SigningKey::generate_ed25519().expect("ed25519 key");
        let signer = ContentSigner::from_signing_key("k-prov", signing_key);
        let keys = Jwks::new(vec![signer.public_jwk()]);
        let handler = Arc::new(
            RequestHandlerBuilder::new(StampedExecutor(raw_ts))
                .without_agent_card()
                .with_content_signer(signer)
                .build()
                .expect("handler"),
        );

        let versions = [ProtocolVersion::V1_0, ProtocolVersion::V1_1];
        let http = DispatchConfig::default().with_supported_versions(versions);
        let rpc_srv = Server::bind("127.0.0.1:0").await.expect("rpc bind");
        let rpc_addr = rpc_srv.local_addr().expect("rpc addr");
        let rpc_h = tokio::spawn(rpc_srv.serve_with_shutdown(
            JsonRpcDispatcher::with_config(Arc::clone(&handler), http.clone()),
            std::future::pending(),
        ));

        let rest_srv = Server::bind("127.0.0.1:0").await.expect("rest bind");
        let rest_addr = rest_srv.local_addr().expect("rest addr");
        let rest_h = tokio::spawn(rest_srv.serve_with_shutdown(
            RestDispatcher::with_config(Arc::clone(&handler), http),
            std::future::pending(),
        ));

        let grpc_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("grpc bind");
        let grpc_addr = grpc_listener.local_addr().expect("grpc addr");
        let grpc_h = tokio::spawn(
            GrpcDispatcher::new(
                Arc::clone(&handler),
                GrpcConfig::default().with_supported_versions(versions),
            )
            .serve_with_shutdown(grpc_listener, std::future::pending()),
        );

        let SendMessageResponse::Task(created) = ClientBuilder::new(format!("http://{rpc_addr}"))
            .build()
            .expect("create client")
            .send_message(MessageSendParams::new(Message::user_text("u-1", "go")))
            .await
            .expect("send")
        else {
            panic!("expected task");
        };
        let tid = created.id.0.clone();

        // Both readers must verify the same stored artifact. Only the
        // 1.1 wire schema includes updatedAt in the signed content.
        for version in versions {
            let rpc_client = ClientBuilder::new(format!("http://{rpc_addr}"))
                .with_protocol_version(version)
                .build()
                .expect("rpc client");
            let rest_client = ClientBuilder::new(format!("http://{rest_addr}"))
                .with_protocol_binding("HTTP+JSON")
                .with_protocol_version(version)
                .build()
                .expect("rest client");
            let grpc_transport = GrpcTransport::connect_with_config(
                format!("http://{grpc_addr}"),
                GrpcTransportConfig::default().with_protocol_version(version),
            )
            .await
            .expect("grpc connect");
            let grpc_client = ClientBuilder::new(format!("http://{grpc_addr}"))
                .with_custom_transport(grpc_transport)
                .with_protocol_version(version)
                .build()
                .expect("grpc client");

            for (label, client) in [
                ("jsonrpc", &rpc_client),
                ("rest", &rest_client),
                ("grpc", &grpc_client),
            ] {
                let task = client
                    .get_task(TaskQueryParams::new(&tid))
                    .await
                    .unwrap_or_else(|e| panic!("{label} get_task failed for {raw_ts}: {e}"));
                let art = &task.artifacts.expect("artifacts")[0];
                assert_eq!(
                    art.updated_at.as_deref(),
                    (version == ProtocolVersion::V1_1).then_some(canonical_ts),
                    "{label} {version} canonical timestamp for {raw_ts}"
                );
                verify_content(art, &keys).unwrap_or_else(|e| {
                    panic!("{label} {version} provenance failed for {raw_ts}: {e}")
                });
            }
        }

        rpc_h.abort();
        rest_h.abort();
        grpc_h.abort();
    }
}
