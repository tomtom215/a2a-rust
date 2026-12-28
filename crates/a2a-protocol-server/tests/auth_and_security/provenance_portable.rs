// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What the queue writer does so the content a signing server serves can
//! always be signed and verified (ADR 0027): it refuses malformed
//! provenance, and unsets the empty strings and lists gRPC cannot carry.
#![cfg(feature = "signing")]

use std::future::Future;
use std::pin::Pin;

use a2a_protocol_extensions::provenance::ContentSigner;
use a2a_protocol_server::builder::RequestHandlerBuilder;
use a2a_protocol_server::handler::SendMessageResult;
use a2a_protocol_server::streaming::EventQueueWriter;
use a2a_protocol_server::{AgentExecutor, EventEmitter, RequestContext};
use a2a_protocol_types::artifact::Artifact;
use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::events::{StreamResponse, TaskArtifactUpdateEvent};
use a2a_protocol_types::message::{Message, Part};
use a2a_protocol_types::params::MessageSendParams;
use a2a_protocol_types::responses::SendMessageResponse;
use a2a_protocol_types::task::TaskState;

fn signer(kid: &str) -> ContentSigner {
    let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
        .expect("a key");
    ContentSigner::ed25519(kid, pkcs8.as_ref()).expect("an Ed25519 signer")
}

#[tokio::test]
async fn malformed_provenance_is_refused_when_written() {
    struct Bad;
    impl AgentExecutor for Bad {
        fn execute<'a>(
            &'a self,
            ctx: &'a RequestContext,
            queue: &'a dyn EventQueueWriter,
        ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
            Box::pin(async move {
                let mut artifact = Artifact::new("a", vec![Part::text("x")]);
                artifact.metadata = Some(serde_json::json!({"a2a-rust.com/provenance": 7}));
                let refused = queue
                    .write(StreamResponse::ArtifactUpdate(
                        TaskArtifactUpdateEvent::new(
                            ctx.task_id.clone(),
                            ctx.context_id.clone(),
                            artifact,
                        ),
                    ))
                    .await;
                assert!(refused.is_err(), "the writer refuses it");
                EventEmitter::new(ctx, queue)
                    .status(TaskState::Completed)
                    .await
            })
        }
    }
    let handler = RequestHandlerBuilder::new(Bad)
        .without_agent_card()
        .with_content_signer(signer("ours"))
        .build()
        .expect("handler");
    let Ok(SendMessageResult::Response(SendMessageResponse::Task(task))) = handler
        .on_send_message(
            MessageSendParams::new(Message::user_text("u", "go")),
            false,
            None,
        )
        .await
    else {
        panic!("a task");
    };
    assert_eq!(task.status.state, TaskState::Completed);
    assert!(task.artifacts.is_none_or(|a| a.is_empty()));
}

/// gRPC reads an empty string or list as absent. The writer unsets them, so
/// what is signed is what every binding carries, and a signature verifies
/// after a protobuf round trip.
#[cfg(feature = "grpc")]
#[tokio::test]
async fn a_signature_survives_the_grpc_conversion() {
    struct Blank;
    impl AgentExecutor for Blank {
        fn execute<'a>(
            &'a self,
            ctx: &'a RequestContext,
            queue: &'a dyn EventQueueWriter,
        ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
            Box::pin(async move {
                let mut part = Part::text("x");
                part.media_type = Some(String::new());
                part.filename = Some(String::new());
                let mut artifact = Artifact::new("a", vec![part]);
                artifact.name = Some(String::new());
                artifact.description = Some(String::new());
                artifact.extensions = Some(Vec::new());
                queue
                    .write(StreamResponse::ArtifactUpdate(
                        TaskArtifactUpdateEvent::new(
                            ctx.task_id.clone(),
                            ctx.context_id.clone(),
                            artifact,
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
    let ours = signer("ours");
    let keys = a2a_protocol_types::signing::Jwks::new(vec![ours.public_jwk()]);
    let handler = RequestHandlerBuilder::new(Blank)
        .without_agent_card()
        .with_content_signer(ours)
        .build()
        .expect("handler");
    let Ok(SendMessageResult::Response(SendMessageResponse::Task(task))) = handler
        .on_send_message(
            MessageSendParams::new(Message::user_text("u", "go")),
            false,
            None,
        )
        .await
    else {
        panic!("a task");
    };
    let served = task.artifacts.expect("artifacts").remove(0);
    let proto = a2a_protocol_types::proto::Artifact::try_from(served.clone()).expect("to proto");
    let back = Artifact::try_from(proto).expect("from proto");
    assert_eq!(back, served, "the gRPC round trip changes nothing");
    a2a_protocol_extensions::provenance::verify_content(&back, &keys)
        .expect("and the signature verifies after it");
}

/// Deterministic regression for trailing-zero and sub-millisecond `updated_at`
/// timestamps (`.530Z`, `.500Z`, `.000Z`, `.5Z`, `.530100Z`, `.530100020Z`,
/// `Z`, and non-UTC offsets): provenance signatures MUST survive JSON-RPC,
/// REST, and gRPC protobuf conversion identically.
#[cfg(feature = "grpc")]
#[tokio::test]
async fn provenance_survives_trailing_zero_and_sub_ms_timestamps_across_bindings() {
    use std::sync::Arc;

    use a2a_protocol_server::Server;
    use a2a_protocol_server::dispatch::{DispatchConfig, JsonRpcDispatcher, RestDispatcher};
    use a2a_protocol_types::{A2A_VERSION_HEADER, ProtocolVersion};

    struct Stamped(&'static str);
    impl AgentExecutor for Stamped {
        fn execute<'a>(
            &'a self,
            ctx: &'a RequestContext,
            queue: &'a dyn EventQueueWriter,
        ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
            let ts = self.0;
            Box::pin(async move {
                let mut artifact = Artifact::new("art-ts", vec![Part::text("payload")]);
                artifact.updated_at = Some(ts.to_owned());
                queue
                    .write(StreamResponse::ArtifactUpdate(
                        TaskArtifactUpdateEvent::new(
                            ctx.task_id.clone(),
                            ctx.context_id.clone(),
                            artifact,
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

    let cases = [
        ("2035-06-15T12:34:56.530Z", "2035-06-15T12:34:56.530Z"),
        ("2035-06-15T12:34:56.500Z", "2035-06-15T12:34:56.500Z"),
        ("2035-06-15T12:34:56.000Z", "2035-06-15T12:34:56Z"),
        ("2035-06-15T12:34:56.5Z", "2035-06-15T12:34:56.500Z"),
        ("2035-06-15T12:34:56Z", "2035-06-15T12:34:56Z"),
        ("2035-06-15T12:34:56.530100Z", "2035-06-15T12:34:56.530100Z"),
        (
            "2035-06-15T12:34:56.530100020Z",
            "2035-06-15T12:34:56.530100020Z",
        ),
        ("2035-06-15T14:34:56.530+02:00", "2035-06-15T12:34:56.530Z"),
    ];

    // Artifact.updatedAt was added in 1.1. Negotiate that version on the
    // creating request and both reads to exercise the timestamp signature.
    let version = ProtocolVersion::V1_1;
    let headers = std::collections::HashMap::from([(
        A2A_VERSION_HEADER.to_owned(),
        version.as_str().to_owned(),
    )]);
    let config =
        DispatchConfig::default().with_supported_versions([ProtocolVersion::V1_0, version]);
    for (raw_ts, canonical_ts) in cases {
        let ours = signer("ours");
        let keys = a2a_protocol_types::signing::Jwks::new(vec![ours.public_jwk()]);
        let handler = Arc::new(
            RequestHandlerBuilder::new(Stamped(raw_ts))
                .without_agent_card()
                .with_content_signer(ours)
                .build()
                .expect("handler"),
        );

        let Ok(SendMessageResult::Response(SendMessageResponse::Task(task))) = handler
            .on_send_message(
                MessageSendParams::new(Message::user_text("u", "go")),
                false,
                Some(&headers),
            )
            .await
        else {
            panic!("a task for {raw_ts}");
        };
        let task_id = task.id.0.clone();

        // 1. Direct protobuf wire round-trip (prost encode + decode).
        let served = task.artifacts.expect("artifacts").remove(0);
        assert_eq!(
            served.updated_at.as_deref(),
            Some(canonical_ts),
            "canonical timestamp for {raw_ts}"
        );
        let proto = a2a_protocol_types::proto::Artifact::try_from(served.clone()).expect("proto");
        let back = Artifact::try_from(proto).expect("back");
        assert_eq!(back, served, "proto round-trip for {raw_ts}");
        a2a_protocol_extensions::provenance::verify_content(&back, &keys)
            .unwrap_or_else(|e| panic!("proto verify failed for {raw_ts}: {e}"));

        // 2. Live JSON-RPC and REST GetTask responses carry identical verifiable provenance.
        let rpc_server = Server::bind("127.0.0.1:0").await.expect("rpc bind");
        let rpc_addr = rpc_server.local_addr().expect("rpc addr");
        let rpc_handle = tokio::spawn(rpc_server.serve_with_shutdown(
            JsonRpcDispatcher::with_config(Arc::clone(&handler), config.clone()),
            std::future::pending(),
        ));

        let rest_server = Server::bind("127.0.0.1:0").await.expect("rest bind");
        let rest_addr = rest_server.local_addr().expect("rest addr");
        let rest_handle = tokio::spawn(rest_server.serve_with_shutdown(
            RestDispatcher::with_config(Arc::clone(&handler), config.clone()),
            std::future::pending(),
        ));

        let http_client =
            hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new())
                .build_http::<http_body_util::Full<bytes::Bytes>>();

        // JSON-RPC GetTask
        let rpc_body = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "GetTask",
            "params": { "id": task_id },
        })
        .to_string();
        let rpc_req = hyper::Request::builder()
            .method("POST")
            .uri(format!("http://{rpc_addr}/"))
            .header("content-type", "application/json")
            .header(A2A_VERSION_HEADER, version.as_str())
            .body(http_body_util::Full::new(bytes::Bytes::from(rpc_body)))
            .expect("rpc req");
        let rpc_resp = http_client.request(rpc_req).await.expect("rpc resp");
        let rpc_bytes = http_body_util::BodyExt::collect(rpc_resp.into_body())
            .await
            .expect("rpc bytes")
            .to_bytes();
        let rpc_json: serde_json::Value = serde_json::from_slice(&rpc_bytes).expect("rpc json");
        let rpc_task: a2a_protocol_types::task::Task =
            serde_json::from_value(rpc_json["result"].clone()).expect("rpc task");
        let rpc_art = &rpc_task.artifacts.expect("rpc artifacts")[0];
        assert_eq!(rpc_art.updated_at.as_deref(), Some(canonical_ts));
        a2a_protocol_extensions::provenance::verify_content(rpc_art, &keys)
            .unwrap_or_else(|e| panic!("JSON-RPC verify failed for {raw_ts}: {e}"));

        // REST GetTask
        let rest_req = hyper::Request::builder()
            .method("GET")
            .uri(format!("http://{rest_addr}/tasks/{task_id}"))
            .header(A2A_VERSION_HEADER, version.as_str())
            .body(http_body_util::Full::new(bytes::Bytes::new()))
            .expect("rest req");
        let rest_resp = http_client.request(rest_req).await.expect("rest resp");
        let rest_bytes = http_body_util::BodyExt::collect(rest_resp.into_body())
            .await
            .expect("rest bytes")
            .to_bytes();
        let rest_task: a2a_protocol_types::task::Task =
            serde_json::from_slice(&rest_bytes).expect("rest task");
        let rest_art = &rest_task.artifacts.expect("rest artifacts")[0];
        assert_eq!(rest_art.updated_at.as_deref(), Some(canonical_ts));
        a2a_protocol_extensions::provenance::verify_content(rest_art, &keys)
            .unwrap_or_else(|e| panic!("REST verify failed for {raw_ts}: {e}"));

        rpc_handle.abort();
        rest_handle.abort();
    }
}
