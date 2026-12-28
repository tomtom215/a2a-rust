// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Fail-closed and legacy discovery regression tests for A2A `0.x` client
//! transports (compiled both with and without the `compat-v0` Cargo feature).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use bytes::Bytes;
use http_body_util::{BodyExt as _, Full};
#[cfg(feature = "compat-v0")]
use hyper::Method;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::{TokioExecutor, TokioIo};
#[cfg(feature = "compat-v0")]
use serde_json::json;
use tokio::net::TcpListener;

#[cfg(not(feature = "compat-v0"))]
use a2a_protocol_client::transport::JsonRpcTransport;
use a2a_protocol_client::transport::{RestTransport, Transport, TypedRequest};
use a2a_protocol_client::{ClientBuilder, ClientError};
use a2a_protocol_types::ProtocolVersion;
use a2a_protocol_types::message::{Message, MessageId, MessageRole, Part};
use a2a_protocol_types::params::MessageSendParams;

fn sample_send_params() -> MessageSendParams {
    MessageSendParams::new(Message::new(
        MessageId::new("m-fail-closed"),
        MessageRole::User,
        vec![Part::text("hello")],
    ))
}

async fn spawn_counting_server() -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = Arc::clone(&hits);
    let handle = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let h = Arc::clone(&hits_srv);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                    let h = Arc::clone(&h);
                    async move {
                        h.fetch_add(1, Ordering::SeqCst);
                        let _ = req.into_body().collect().await;
                        Ok::<_, Infallible>(
                            Response::builder()
                                .status(StatusCode::INTERNAL_SERVER_ERROR)
                                .body(Full::new(Bytes::from_static(b"should never be reached")))
                                .unwrap(),
                        )
                    }
                });
                let _ = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new())
                    .serve_connection(TokioIo::new(stream), svc)
                    .await;
            });
        }
    });
    (format!("http://{addr}"), hits, handle)
}

#[tokio::test]
async fn rest_and_jsonrpc_transports_fail_closed_on_typed_and_v0_paths() {
    let (url, hits, handle) = spawn_counting_server().await;
    let typed = TypedRequest::SendMessage(Box::new(sample_send_params()));

    // REST transport configured with V0_1 must NEVER use the v1.0 typed fast
    // path and must fail closed on both typed and untyped paths (with or
    // without `compat-v0`), hitting the network zero times.
    let rest_v01 = RestTransport::new(&url)
        .unwrap()
        .with_protocol_version(ProtocolVersion::V0_1);
    assert!(
        !rest_v01.supports_typed(),
        "RestTransport with V0_1 must not advertise v1.0 typed fast path"
    );
    let err = rest_v01
        .send_typed_request_with_query(&typed, &HashMap::new(), &[])
        .await
        .expect_err("V0_1 typed REST request must fail closed");
    assert!(matches!(err, ClientError::Config(_)), "got {err:?}");

    let client_rest_v01 = ClientBuilder::new(&url)
        .with_custom_transport(rest_v01)
        .build()
        .unwrap();
    let err = client_rest_v01
        .send_message(sample_send_params())
        .await
        .expect_err("custom V0_1 RestTransport must fail closed");
    assert!(matches!(err, ClientError::Config(_)), "got {err:?}");

    #[cfg(not(feature = "compat-v0"))]
    {
        let rest_v03 = RestTransport::new(&url)
            .unwrap()
            .with_protocol_version(ProtocolVersion::V0_3);
        assert!(
            !rest_v03.supports_typed(),
            "RestTransport with V0_3 must not advertise v1.0 typed fast path without compat-v0"
        );
        let err = rest_v03
            .send_typed_request_with_query(&typed, &HashMap::new(), &[])
            .await
            .expect_err("V0_3 typed REST request without compat-v0 must fail closed");
        assert!(
            matches!(err, ClientError::Config(ref msg) if msg.contains("compat-v0")),
            "expected compat-v0 config error, got {err:?}"
        );

        let client_rest_v03 = ClientBuilder::new(&url)
            .with_custom_transport(rest_v03)
            .build()
            .unwrap();
        let err = client_rest_v03
            .send_message(sample_send_params())
            .await
            .expect_err("custom V0_3 RestTransport without compat-v0 must fail closed");
        assert!(
            matches!(err, ClientError::Config(ref msg) if msg.contains("compat-v0")),
            "expected compat-v0 config error, got {err:?}"
        );

        let rpc_v03 = JsonRpcTransport::new(&url)
            .unwrap()
            .with_protocol_version(ProtocolVersion::V0_3);
        assert!(
            !rpc_v03.supports_typed(),
            "JsonRpcTransport with V0_3 must not advertise v1.0 typed fast path without compat-v0"
        );
        let err = rpc_v03
            .send_typed_request_with_query(&typed, &HashMap::new(), &[])
            .await
            .expect_err("V0_3 typed JSON-RPC request without compat-v0 must fail closed");
        assert!(
            matches!(err, ClientError::Config(ref msg) if msg.contains("compat-v0")),
            "expected compat-v0 config error, got {err:?}"
        );
    }

    // Balanced transport must fail closed at build time for unsupported 0.x
    // combinations (V0_1 on REST, or V0_3 when compat-v0 is disabled).
    let endpoints = a2a_protocol_client::balance::StaticEndpoints::new([&url]);
    let balanced_v01_rest = ClientBuilder::new(&url)
        .with_protocol_binding("HTTP+JSON")
        .with_protocol_version(ProtocolVersion::V0_1)
        .with_balancing(
            endpoints,
            a2a_protocol_client::balance::BalancePolicy::default(),
        )
        .build();
    assert!(
        matches!(balanced_v01_rest, Err(ClientError::Config(_))),
        "balanced V0_1 REST must fail closed at build(): {balanced_v01_rest:?}"
    );

    #[cfg(not(feature = "compat-v0"))]
    {
        let endpoints = a2a_protocol_client::balance::StaticEndpoints::new([&url]);
        let balanced_v03 = ClientBuilder::new(&url)
            .with_protocol_version(ProtocolVersion::V0_3)
            .with_balancing(
                endpoints,
                a2a_protocol_client::balance::BalancePolicy::default(),
            )
            .build();
        assert!(
            matches!(balanced_v03, Err(ClientError::Config(ref msg)) if msg.contains("compat-v0")),
            "balanced V0_3 without compat-v0 must fail closed at build(): {balanced_v03:?}"
        );
    }

    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "fail-closed 0.x transports must never transmit a v1.0 wire request"
    );
    handle.abort();
}

#[cfg(feature = "grpc")]
#[tokio::test]
async fn grpc_transport_fails_closed_on_typed_v0_paths() {
    use a2a_protocol_client::transport::grpc::{GrpcTransport, GrpcTransportConfig};

    let channel = tonic::transport::Endpoint::from_static("http://127.0.0.1:9").connect_lazy();
    let typed = TypedRequest::SendMessage(Box::new(sample_send_params()));

    let grpc_v01 = GrpcTransport::from_channel_with_config(
        channel.clone(),
        "http://127.0.0.1:9",
        GrpcTransportConfig::default().with_protocol_version(ProtocolVersion::V0_1),
    );
    assert!(
        !grpc_v01.supports_typed(),
        "GrpcTransport with V0_1 must not advertise v1.0 typed fast path"
    );
    let err = grpc_v01
        .send_typed_request_with_query(&typed, &HashMap::new(), &[])
        .await
        .expect_err("V0_1 typed gRPC request must fail closed");
    assert!(matches!(err, ClientError::Config(_)), "got {err:?}");

    #[cfg(not(feature = "compat-v0"))]
    {
        let grpc_v03 = GrpcTransport::from_channel_with_config(
            channel,
            "http://127.0.0.1:9",
            GrpcTransportConfig::default().with_protocol_version(ProtocolVersion::V0_3),
        );
        assert!(
            !grpc_v03.supports_typed(),
            "GrpcTransport with V0_3 must not advertise v1.0 typed fast path without compat-v0"
        );
        let err = grpc_v03
            .send_typed_request_with_query(&typed, &HashMap::new(), &[])
            .await
            .expect_err("V0_3 typed gRPC request without compat-v0 must fail closed");
        assert!(
            matches!(err, ClientError::Config(ref msg) if msg.contains("compat-v0")),
            "expected compat-v0 config error, got {err:?}"
        );
    }
}

#[cfg(feature = "compat-v0")]
#[tokio::test]
async fn caching_resolver_and_unauthenticated_v01_cards_fallback_cleanly() {
    use a2a_protocol_client::discovery::{CachingCardResolver, resolve_agent_card};

    for (label, auth_field) in [
        ("null-auth", Some(serde_json::Value::Null)),
        ("no-auth", None),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let base_srv = base_url.clone();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let b = base_srv.clone();
                let af = auth_field.clone();
                tokio::spawn(async move {
                    let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                        let b = b.clone();
                        let af = af.clone();
                        async move {
                            let method = req.method().clone();
                            let path = req.uri().path().to_owned();
                            let _ = req.into_body().collect().await;
                            if method == Method::GET && path == "/.well-known/agent-card.json" {
                                return Ok::<_, Infallible>(
                                    Response::builder()
                                        .status(StatusCode::NOT_FOUND)
                                        .body(Full::new(Bytes::from_static(b"not found")))
                                        .unwrap(),
                                );
                            }
                            if method == Method::GET && path == "/.well-known/agent.json" {
                                let mut card = json!({
                                    "name": format!("v01-{label}"),
                                    "url": b,
                                    "version": "0.1.0",
                                    "capabilities": { "streaming": true },
                                    "skills": [{ "id": "s1", "name": "S1" }]
                                });
                                if let Some(val) = af {
                                    card.as_object_mut()
                                        .unwrap()
                                        .insert("authentication".into(), val);
                                }
                                return Ok::<_, Infallible>(
                                    Response::builder()
                                        .status(StatusCode::OK)
                                        .header("content-type", "application/json")
                                        .body(Full::new(Bytes::from(
                                            serde_json::to_vec(&card).unwrap(),
                                        )))
                                        .unwrap(),
                                );
                            }
                            Ok::<_, Infallible>(
                                Response::builder()
                                    .status(StatusCode::NOT_FOUND)
                                    .body(Full::new(Bytes::new()))
                                    .unwrap(),
                            )
                        }
                    });
                    let _ = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new())
                        .serve_connection(TokioIo::new(stream), svc)
                        .await;
                });
            }
        });

        let card = resolve_agent_card(&base_url)
            .await
            .unwrap_or_else(|e| panic!("resolve_agent_card failed for {label}: {e}"));
        assert_eq!(card.name, format!("v01-{label}"));
        assert!(
            !card.description.is_empty(),
            "{label}: description defaulted"
        );
        assert!(
            !card.default_input_modes.is_empty(),
            "{label}: defaultInputModes defaulted"
        );
        assert_eq!(card.supported_interfaces[0].protocol_version, "0.1");

        let cached = CachingCardResolver::new(&base_url)
            .unwrap()
            .resolve()
            .await
            .unwrap_or_else(|e| panic!("CachingCardResolver::new failed for {label}: {e}"));
        assert_eq!(cached.name, format!("v01-{label}"));

        handle.abort();
    }
}
