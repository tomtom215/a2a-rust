// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! End-to-end tests for gRPC mesh composability:
//! - `GrpcTransport::from_channel` & `from_channel_with_config` (incl. compression)
//! - `GrpcTransport::from_service` (custom Tower middleware layer) &
//!   `GrpcTransport::from_service_with_origin` (in-process `A2aServiceServer`, zero TCP)
//! - `grpc.health.v1.Health` (`Check` healthy/unknown/draining & `Watch` live transition + `SERVICE_UNKNOWN`)
//! - `grpc.reflection.v1.ServerReflection` (`list_services`, `file_containing_symbol`, leading dot, inline error recovery)
//! - gRPC ORCA load reporting (per-call trailing `endpoint-load-metrics-bin` on unary + streaming RPCs,
//!   custom `OrcaMetricsProvider`, and out-of-band `xds.service.orca.v3.OpenRcaService/StreamCoreMetrics`)
//! - Custom `tonic::transport::Server` wiring via `add_to_server` and individual service helpers
//!   (`into_service`, `well_known_card_service`, `admin_grpc_service`, `health_service`, `reflection_service`, `orca_service`).

#![cfg(feature = "grpc")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use a2a_protocol_sdk::client::transport::grpc::{
    Channel, GrpcCompression as ClientGrpcCompression, GrpcTransport, GrpcTransportConfig, Uri,
};
use a2a_protocol_sdk::prelude::*;
use a2a_protocol_sdk::server::auth::BearerTokenAuthInterceptor;
use a2a_protocol_sdk::server::dispatch::AdminControlPlane;
use a2a_protocol_sdk::server::dispatch::grpc::{
    GrpcCompression as ServerGrpcCompression, GrpcConfig, GrpcDispatcher, HEALTH_SERVICE_NAME,
    HealthCheckRequest, HealthCheckResponse, ORCA_LOAD_METRICS_BIN_KEY, ORCA_SERVICE_NAME,
    OrcaLoadReport, OrcaLoadReportRequest, OrcaMetricsProvider, REFLECTION_SERVICE_NAME,
    ServerReflectionRequest, ServerReflectionResponse, ServingStatus, server_reflection_request,
    server_reflection_response,
};
use a2a_protocol_sdk::server::{
    CallContext, EventEmitter, RequestHandlerBuilder, ServerInterceptor,
};
use a2a_protocol_sdk::types::proto as apb;
use a2a_protocol_sdk::types::proto::prost_types::{Duration as ProtoDuration, FileDescriptorProto};
use prost::Message as _;
use tokio_stream::StreamExt as _;
use tonic::codegen::Service;

struct EchoExec;
agent_executor!(EchoExec, |ctx, queue| async {
    let text = ctx.message.text().unwrap_or("empty");
    let emitter = EventEmitter::new(ctx, queue);
    emitter.status(TaskState::Working).await?;
    emitter.complete_with_text(format!("mesh:{text}")).await
});

fn test_card(endpoint: &str) -> AgentCard {
    AgentCard::new("mesh-agent", "1.0.0", AgentInterface::grpc(endpoint))
        .with_description("gRPC mesh test agent")
        .with_capabilities(AgentCapabilities::none().with_streaming(true))
        .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["mesh"]))
}

/// Server interceptor counting requests that carried `x-mesh-layer: active`.
struct MeshHeaderCounter(Arc<AtomicUsize>);

impl ServerInterceptor for MeshHeaderCounter {
    fn before<'a>(
        &'a self,
        ctx: &'a CallContext,
    ) -> Pin<Box<dyn std::future::Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            if ctx.http_headers().get("x-mesh-layer").map(String::as_str) == Some("active") {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
            Ok(())
        })
    }

    fn after<'a>(
        &'a self,
        _ctx: &'a CallContext,
    ) -> Pin<Box<dyn std::future::Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }
}

/// Custom Tower `GrpcService` middleware stamping `x-mesh-layer: active` on
/// every outgoing gRPC request before forwarding to the inner `Channel`.
#[derive(Clone)]
struct InjectMeshHeaderService<S> {
    inner: S,
}

impl<S, ReqBody> Service<hyper::Request<ReqBody>> for InjectMeshHeaderService<S>
where
    S: Service<hyper::Request<ReqBody>>,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = S::Future;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, mut req: hyper::Request<ReqBody>) -> Self::Future {
        req.headers_mut().insert(
            hyper::header::HeaderName::from_static("x-mesh-layer"),
            hyper::header::HeaderValue::from_static("active"),
        );
        self.inner.call(req)
    }
}

/// Custom ORCA metrics hook attaching synthetic CPU/memory/GPU readings.
struct CustomOrcaProvider;

impl OrcaMetricsProvider for CustomOrcaProvider {
    fn sample(&self, base: &a2a_protocol_sdk::server::LoadReport) -> OrcaLoadReport {
        let mut report = OrcaLoadReport::from_load_report(base);
        report.cpu_utilization = 0.42;
        report.mem_utilization = 0.65;
        report.utilization = BTreeMap::from([("gpu".to_owned(), 0.77)]);
        report
    }
}

fn send_params(id: &str, text: &str) -> MessageSendParams {
    MessageSendParams::new(Message::user_text(id, text))
}

fn first_artifact_text(task: &Task) -> Option<&str> {
    task.artifacts
        .as_ref()?
        .first()?
        .parts
        .first()?
        .text_content()
}

#[tokio::test]
async fn grpc_transport_from_channel_and_tower_service_and_in_process() {
    let seen_mesh_headers = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let endpoint = format!("http://{addr}");

    let handler = Arc::new(
        RequestHandlerBuilder::new(EchoExec)
            .with_agent_card(test_card(&endpoint))
            .with_interceptor(MeshHeaderCounter(Arc::clone(&seen_mesh_headers)))
            .build()
            .expect("build handler"),
    );

    let server_cfg = GrpcConfig::default()
        .with_accept_compression([ServerGrpcCompression::Gzip])
        .with_send_compression([ServerGrpcCompression::Gzip]);

    let dispatcher = GrpcDispatcher::new(Arc::clone(&handler), server_cfg);
    let in_process_svc = dispatcher.into_service();

    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let server_task = tokio::spawn(async move {
        let _ = dispatcher
            .serve_with_shutdown(listener, async {
                let _ = shutdown_rx.await;
            })
            .await;
    });

    // 1. GrpcTransport::from_channel_with_config over an externally managed tonic::Channel
    //    with gzip compression preserved.
    let channel = Channel::from_shared(endpoint.clone())
        .unwrap()
        .tcp_nodelay(true)
        .connect()
        .await
        .expect("connect tonic Channel");
    let client_cfg = GrpcTransportConfig::default()
        .with_send_compression(ClientGrpcCompression::Gzip)
        .with_accept_compression([ClientGrpcCompression::Gzip]);
    let transport = GrpcTransport::from_channel_with_config(channel.clone(), &endpoint, client_cfg);
    assert_eq!(transport.endpoint(), endpoint);

    let client = ClientBuilder::new(&endpoint)
        .with_custom_transport(transport)
        .build()
        .expect("build client from_channel");

    let SendMessageResponse::Task(task) = client
        .send_message(send_params("ch-1", "via-channel"))
        .await
        .expect("send_message via from_channel")
    else {
        panic!("expected Task response");
    };
    assert_eq!(task.status.state, TaskState::Completed);
    assert_eq!(first_artifact_text(&task), Some("mesh:via-channel"));

    // 2. GrpcTransport::from_service wrapping the Channel in a custom Tower middleware layer.
    let layered_svc = InjectMeshHeaderService { inner: channel };
    let layered_transport =
        GrpcTransport::from_service(layered_svc, &endpoint, GrpcTransportConfig::default());
    let layered_client = ClientBuilder::new(&endpoint)
        .with_custom_transport(layered_transport)
        .build()
        .expect("build client from_service");

    let SendMessageResponse::Task(task2) = layered_client
        .send_message(send_params("svc-1", "via-tower-layer"))
        .await
        .expect("send_message via from_service")
    else {
        panic!("expected Task response");
    };
    assert_eq!(first_artifact_text(&task2), Some("mesh:via-tower-layer"));
    assert_eq!(
        seen_mesh_headers.load(Ordering::SeqCst),
        1,
        "Tower middleware layer must have stamped x-mesh-layer on the gRPC request"
    );

    // 3. GrpcTransport::from_service_with_origin calling an in-process A2aServiceServer
    //    directly with ZERO TCP sockets (both unary and streaming!).
    let origin: Uri = "http://in-process.local".parse().unwrap();
    let inproc_transport = GrpcTransport::from_service_with_origin(
        in_process_svc,
        origin,
        GrpcTransportConfig::default(),
    );
    assert_eq!(inproc_transport.endpoint(), "http://in-process.local/");

    let inproc_client = ClientBuilder::new("http://in-process.local")
        .with_custom_transport(inproc_transport)
        .build()
        .expect("build in-process gRPC client");

    let SendMessageResponse::Task(inproc_task) = inproc_client
        .send_message(send_params("inproc-1", "zero-tcp"))
        .await
        .expect("in-process unary send_message")
    else {
        panic!("expected Task response");
    };
    assert_eq!(first_artifact_text(&inproc_task), Some("mesh:zero-tcp"));

    let mut stream = inproc_client
        .stream_message(send_params("inproc-stream", "zero-tcp-stream"))
        .await
        .expect("in-process streaming send_message");
    let mut saw_artifact = false;
    let mut saw_completed = false;
    while let Some(ev) = stream.next().await {
        match ev.expect("stream event") {
            StreamResponse::ArtifactUpdate(au) => {
                if au.artifact.parts.first().and_then(|p| p.text_content())
                    == Some("mesh:zero-tcp-stream")
                {
                    saw_artifact = true;
                }
            }
            StreamResponse::StatusUpdate(su) if su.status.state == TaskState::Completed => {
                saw_completed = true;
            }
            _ => {}
        }
    }
    assert!(saw_artifact, "in-process stream must yield echoed artifact");
    assert!(
        saw_completed,
        "in-process stream must yield Completed status"
    );

    let _ = shutdown_tx.send(());
    let _ = server_task.await;
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn grpc_health_reflection_orca_and_custom_server_wiring_e2e() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let endpoint = format!("http://{addr}");

    let handler = Arc::new(
        RequestHandlerBuilder::new(EchoExec)
            .with_agent_card(test_card(&endpoint))
            .build()
            .expect("build handler"),
    );

    let admin = AdminControlPlane::new(
        Arc::clone(&handler),
        BearerTokenAuthInterceptor::new(["admin-secret"]),
    )
    .expect("build admin control plane");
    let dispatcher = GrpcDispatcher::new(Arc::clone(&handler), GrpcConfig::default())
        .with_admin(admin)
        .with_health_service()
        .with_reflection()
        .with_orca_metrics_provider(Arc::new(CustomOrcaProvider));

    // Verify all individual wiring accessors return enabled companion services.
    assert!(dispatcher.well_known_card_service().is_some());
    assert!(dispatcher.admin_grpc_service().is_some());
    assert!(dispatcher.admin_http_service().is_some());

    // Wire everything onto a caller-owned custom `tonic::transport::Server`
    // using `add_to_server` (plus a fast watch interval on health for deterministic test timing).
    let router = tonic::transport::Server::builder()
        .tcp_nodelay(true)
        .accept_http1(true)
        .add_service(dispatcher.into_orca_service())
        .add_service(dispatcher.well_known_card_service().unwrap())
        .add_service(dispatcher.admin_grpc_service().unwrap())
        .add_service(dispatcher.admin_http_service().unwrap())
        .add_service(
            dispatcher
                .health_service()
                .with_watch_interval(Duration::from_millis(50)),
        )
        .add_service(dispatcher.reflection_service())
        .add_service(
            dispatcher
                .orca_service()
                .with_min_interval(Duration::from_millis(30)),
        );

    // Also verify `add_to_server` compiles and builds cleanly on a fresh Server builder.
    let _built_via_helper = dispatcher.add_to_server(
        tonic::transport::Server::builder()
            .tcp_nodelay(true)
            .accept_http1(true),
    );
    drop(_built_via_helper);

    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
    let server_task = tokio::spawn(async move {
        let _ = router
            .serve_with_incoming_shutdown(incoming, async {
                let _ = shutdown_rx.await;
            })
            .await;
    });

    let channel = Channel::from_shared(endpoint.clone())
        .unwrap()
        .tcp_nodelay(true)
        .connect()
        .await
        .expect("connect to custom tonic server");

    // ── 1. WellKnownCard served over HTTP/1.1 alongside gRPC ─────────────
    let discovered = a2a_protocol_sdk::client::discovery::fetch_card_from_url(&format!(
        "{endpoint}/.well-known/agent-card.json"
    ))
    .await
    .expect("fetch /.well-known/agent-card.json from custom tonic server");
    assert_eq!(discovered.name, "mesh-agent");

    // ── 2. grpc.reflection.v1.ServerReflection ───────────────────────────
    {
        let mut grpc = tonic::client::Grpc::new(channel.clone());
        grpc.ready().await.unwrap();
        let codec =
            tonic_prost::ProstCodec::<ServerReflectionRequest, ServerReflectionResponse>::default();
        let path = hyper::http::uri::PathAndQuery::from_static(
            "/grpc.reflection.v1.ServerReflection/ServerReflectionInfo",
        );
        let queries = vec![
            ServerReflectionRequest {
                host: "localhost".into(),
                message_request: Some(server_reflection_request::MessageRequest::ListServices(
                    String::new(),
                )),
            },
            ServerReflectionRequest {
                host: "localhost".into(),
                message_request: Some(
                    server_reflection_request::MessageRequest::FileContainingSymbol(
                        "lf.a2a.v1.A2AService".into(),
                    ),
                ),
            },
            ServerReflectionRequest {
                host: "localhost".into(),
                message_request: Some(
                    server_reflection_request::MessageRequest::FileContainingSymbol(
                        ".lf.a2a.v1.SendMessageRequest".into(),
                    ),
                ),
            },
            // Unknown symbol must return inline ErrorResponse without terminating the stream.
            ServerReflectionRequest {
                host: "localhost".into(),
                message_request: Some(
                    server_reflection_request::MessageRequest::FileContainingSymbol(
                        "does.not.Exist".into(),
                    ),
                ),
            },
            // Subsequent valid request on the same bidi stream must still succeed.
            ServerReflectionRequest {
                host: "localhost".into(),
                message_request: Some(server_reflection_request::MessageRequest::ListServices(
                    String::new(),
                )),
            },
        ];
        let mut stream = grpc
            .streaming(
                tonic::Request::new(tokio_stream::iter(queries)),
                path,
                codec,
            )
            .await
            .expect("open reflection stream")
            .into_inner();

        // Response 1: list_services
        let r1 = stream.next().await.unwrap().unwrap();
        let Some(server_reflection_response::MessageResponse::ListServicesResponse(list)) =
            r1.message_response
        else {
            panic!("expected ListServicesResponse, got {r1:?}");
        };
        let names: Vec<String> = list.service.into_iter().map(|s| s.name).collect();
        assert!(
            names.contains(&"lf.a2a.v1.A2AService".to_owned()),
            "{names:?}"
        );
        assert!(names.contains(&HEALTH_SERVICE_NAME.to_owned()), "{names:?}");
        assert!(
            names.contains(&REFLECTION_SERVICE_NAME.to_owned()),
            "{names:?}"
        );
        assert!(names.contains(&ORCA_SERVICE_NAME.to_owned()), "{names:?}");

        // Response 2: file_containing_symbol("lf.a2a.v1.A2AService")
        let r2 = stream.next().await.unwrap().unwrap();
        let Some(server_reflection_response::MessageResponse::FileDescriptorResponse(fdr)) =
            r2.message_response
        else {
            panic!("expected FileDescriptorResponse, got {r2:?}");
        };
        assert!(
            !fdr.file_descriptor_proto.is_empty(),
            "descriptor list must be non-empty"
        );
        let decoded_files: Vec<FileDescriptorProto> = fdr
            .file_descriptor_proto
            .iter()
            .map(|b| FileDescriptorProto::decode(b.as_slice()).expect("valid FileDescriptorProto"))
            .collect();
        assert!(
            decoded_files.iter().any(|f| f
                .service
                .iter()
                .any(|s| s.name.as_deref() == Some("A2AService"))),
            "reflection must include lf.a2a.v1.A2AService descriptor"
        );

        // Response 3: leading-dot symbol lookup
        let r3 = stream.next().await.unwrap().unwrap();
        assert!(matches!(
            r3.message_response,
            Some(server_reflection_response::MessageResponse::FileDescriptorResponse(_))
        ));

        // Response 4: inline NOT_FOUND error
        let r4 = stream.next().await.unwrap().unwrap();
        let Some(server_reflection_response::MessageResponse::ErrorResponse(err)) =
            r4.message_response
        else {
            panic!("expected ErrorResponse, got {r4:?}");
        };
        assert_eq!(err.error_code, tonic::Code::NotFound as i32);

        // Response 5: stream survived inline error and answered again
        let r5 = stream.next().await.unwrap().unwrap();
        assert!(matches!(
            r5.message_response,
            Some(server_reflection_response::MessageResponse::ListServicesResponse(_))
        ));
    }

    // ── 3. Per-call ORCA trailing metadata on unary AND streaming RPCs ───
    {
        let mut grpc = tonic::client::Grpc::new(channel.clone());
        grpc.ready().await.unwrap();
        let codec =
            tonic_prost::ProstCodec::<apb::SendMessageRequest, apb::SendMessageResponse>::default();
        let mut req = tonic::Request::new(
            apb::SendMessageRequest::try_from(send_params("orca-u1", "orca-unary")).unwrap(),
        );
        req.metadata_mut()
            .insert("a2a-version", "1.0".parse().unwrap());
        let resp = grpc
            .unary(
                req,
                hyper::http::uri::PathAndQuery::from_static("/lf.a2a.v1.A2AService/SendMessage"),
                codec,
            )
            .await
            .expect("unary SendMessage");
        let bin = resp
            .metadata()
            .get_bin(ORCA_LOAD_METRICS_BIN_KEY)
            .expect("unary response must carry endpoint-load-metrics-bin trailing metadata");
        let report = OrcaLoadReport::from_wire_bytes(&bin.to_bytes().unwrap())
            .expect("decode OrcaLoadReport");
        assert!((report.cpu_utilization - 0.42).abs() < 1e-6);
        assert!((report.mem_utilization - 0.65).abs() < 1e-6);
        assert_eq!(report.utilization.get("gpu").copied(), Some(0.77));
        assert!(report.named_metrics.contains_key("running"));

        // Streaming RPC trailers also carry endpoint-load-metrics-bin!
        let mut stream_grpc = tonic::client::Grpc::new(channel.clone());
        stream_grpc.ready().await.unwrap();
        let stream_codec =
            tonic_prost::ProstCodec::<apb::SendMessageRequest, apb::StreamResponse>::default();
        let mut sreq = tonic::Request::new(
            apb::SendMessageRequest::try_from(send_params("orca-s1", "orca-stream")).unwrap(),
        );
        sreq.metadata_mut()
            .insert("a2a-version", "1.0".parse().unwrap());
        let mut streaming = stream_grpc
            .server_streaming(
                sreq,
                hyper::http::uri::PathAndQuery::from_static(
                    "/lf.a2a.v1.A2AService/SendStreamingMessage",
                ),
                stream_codec,
            )
            .await
            .expect("server_streaming SendStreamingMessage")
            .into_inner();
        while let Some(item) = streaming.next().await {
            item.expect("stream item");
        }
        let trailers = streaming
            .trailers()
            .await
            .expect("read trailers")
            .expect("streaming RPC must emit trailers");
        let sbin = trailers
            .get_bin(ORCA_LOAD_METRICS_BIN_KEY)
            .expect("streaming trailers must carry endpoint-load-metrics-bin");
        let sreport = OrcaLoadReport::from_wire_bytes(&sbin.to_bytes().unwrap())
            .expect("decode streaming OrcaLoadReport");
        assert!((sreport.cpu_utilization - 0.42).abs() < 1e-6);
    }

    // ── 4. Out-of-band xds.service.orca.v3.OpenRcaService/StreamCoreMetrics ─
    {
        let mut grpc = tonic::client::Grpc::new(channel.clone());
        grpc.ready().await.unwrap();
        let codec = tonic_prost::ProstCodec::<OrcaLoadReportRequest, OrcaLoadReport>::default();
        let mut stream = grpc
            .server_streaming(
                tonic::Request::new(OrcaLoadReportRequest {
                    // Request 1 ms (below server floor) to verify safe clamping.
                    report_interval: Some(ProtoDuration {
                        seconds: 0,
                        nanos: 1_000_000,
                    }),
                    request_cost_names: Vec::new(),
                }),
                hyper::http::uri::PathAndQuery::from_static(
                    "/xds.service.orca.v3.OpenRcaService/StreamCoreMetrics",
                ),
                codec,
            )
            .await
            .expect("open OpenRcaService/StreamCoreMetrics")
            .into_inner();

        let first = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("immediate ORCA sample")
            .unwrap()
            .unwrap();
        assert!((first.cpu_utilization - 0.42).abs() < 1e-6);

        let second = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("second periodic ORCA sample")
            .unwrap()
            .unwrap();
        assert!((second.mem_utilization - 0.65).abs() < 1e-6);
    }

    // ── 5. grpc.health.v1.Health (Check + Watch + draining transition) ───
    {
        let check = |service: &str| {
            let ch = channel.clone();
            let svc_name = service.to_owned();
            async move {
                let mut grpc = tonic::client::Grpc::new(ch);
                grpc.ready().await.unwrap();
                let codec =
                    tonic_prost::ProstCodec::<HealthCheckRequest, HealthCheckResponse>::default();
                grpc.unary(
                    tonic::Request::new(HealthCheckRequest { service: svc_name }),
                    hyper::http::uri::PathAndQuery::from_static("/grpc.health.v1.Health/Check"),
                    codec,
                )
                .await
            }
        };

        let overall = check("").await.expect("Check overall").into_inner();
        assert_eq!(overall.serving_status(), ServingStatus::Serving);

        let a2a = check("lf.a2a.v1.A2AService")
            .await
            .expect("Check A2AService")
            .into_inner();
        assert_eq!(a2a.serving_status(), ServingStatus::Serving);

        let unknown = check("unknown.Service")
            .await
            .expect_err("unknown service must return NOT_FOUND");
        assert_eq!(unknown.code(), tonic::Code::NotFound);

        // Watch("unknown.Service") yields SERVICE_UNKNOWN without failing with NOT_FOUND.
        {
            let mut grpc = tonic::client::Grpc::new(channel.clone());
            grpc.ready().await.unwrap();
            let codec =
                tonic_prost::ProstCodec::<HealthCheckRequest, HealthCheckResponse>::default();
            let mut watch_unknown = grpc
                .server_streaming(
                    tonic::Request::new(HealthCheckRequest {
                        service: "unknown.Service".into(),
                    }),
                    hyper::http::uri::PathAndQuery::from_static("/grpc.health.v1.Health/Watch"),
                    codec,
                )
                .await
                .expect("Watch unknown service opens stream")
                .into_inner();
            let item = tokio::time::timeout(Duration::from_secs(2), watch_unknown.next())
                .await
                .expect("Watch unknown yields immediately")
                .unwrap()
                .unwrap();
            assert_eq!(item.serving_status(), ServingStatus::ServiceUnknown);
        }

        // Watch("lf.a2a.v1.A2AService") emits Serving, then NotServing once draining starts!
        let mut grpc = tonic::client::Grpc::new(channel.clone());
        grpc.ready().await.unwrap();
        let codec = tonic_prost::ProstCodec::<HealthCheckRequest, HealthCheckResponse>::default();
        let mut watch = grpc
            .server_streaming(
                tonic::Request::new(HealthCheckRequest {
                    service: "lf.a2a.v1.A2AService".into(),
                }),
                hyper::http::uri::PathAndQuery::from_static("/grpc.health.v1.Health/Watch"),
                codec,
            )
            .await
            .expect("Watch A2AService")
            .into_inner();

        let initial = tokio::time::timeout(Duration::from_secs(2), watch.next())
            .await
            .expect("initial Watch item")
            .unwrap()
            .unwrap();
        assert_eq!(initial.serving_status(), ServingStatus::Serving);

        // Trigger draining — Watch must push NotServing and Check must return NotServing.
        handler.begin_draining();

        let transitioned = tokio::time::timeout(Duration::from_secs(2), watch.next())
            .await
            .expect("draining Watch transition")
            .unwrap()
            .unwrap();
        assert_eq!(transitioned.serving_status(), ServingStatus::NotServing);

        let after_drain = check("").await.expect("Check after drain").into_inner();
        assert_eq!(after_drain.serving_status(), ServingStatus::NotServing);
    }

    let _ = shutdown_tx.send(());
    let _ = server_task.await;
}
