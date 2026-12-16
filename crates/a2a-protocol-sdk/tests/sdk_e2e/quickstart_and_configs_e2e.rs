// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! End-to-end tests for the `A2aClient` quickstart methods (`connect`,
//! `send_text`, `stream_text`, `reply_text`) and grouped configuration
//! sub-structs (`Timeouts`, `TlsOptions`, `GrpcOptions`, `MultiTenantConfig`,
//! `GovernanceConfig`, `HandlerLimits` via `with_limits`).

use std::time::Duration;

use a2a_protocol_sdk::prelude::*;
use a2a_protocol_sdk::server::{HeaderTenantResolver, PerTenantConfig, TenantLimits};

struct ConversationalExecutor;

agent_executor!(ConversationalExecutor, |ctx, queue| async {
    let emitter = EventEmitter::new(ctx, queue);
    let text = ctx.message.text().unwrap_or_default().to_owned();
    if text == "need-input" {
        emitter.status(TaskState::InputRequired).await?;
        return Ok(());
    }
    if text == "stream-me" {
        emitter.status(TaskState::Working).await?;
        emitter
            .artifact("chunk-1", vec![Part::text("first chunk")], None, Some(true))
            .await?;
        emitter
            .artifact(
                "chunk-2",
                vec![Part::text("second chunk")],
                None,
                Some(true),
            )
            .await?;
        emitter.status(TaskState::Completed).await?;
        return Ok(());
    }
    emitter.status(TaskState::Working).await?;
    emitter
        .artifact(
            "reply",
            vec![Part::text(format!("echo:{text}"))],
            None,
            Some(true),
        )
        .await?;
    emitter.status(TaskState::Completed).await?;
    Ok(())
});

async fn start_http_agent(
    multi_tenant: Option<MultiTenantConfig>,
    governance: Option<GovernanceConfig>,
) -> (String, tokio::task::JoinHandle<()>) {
    let bound = Server::bind("127.0.0.1:0").await.expect("bind");
    let addr = bound.local_addr().expect("local_addr");
    let base_url = format!("http://{addr}");

    let card = AgentCard::new(
        "Quickstart Agent",
        "1.0.0",
        AgentInterface::jsonrpc(&base_url),
    )
    .with_description("Quickstart and grouped config e2e agent")
    .with_skill(AgentSkill::new("echo", "Echo", "Echoes messages").with_tags(["test"]))
    .with_capabilities(AgentCapabilities::none().with_streaming(true));

    let mut builder = RequestHandlerBuilder::new(ConversationalExecutor)
        .with_agent_card(card)
        .with_limits(HandlerLimits::default().with_max_id_length(256));
    if let Some(mt) = multi_tenant {
        builder = builder.with_multi_tenant(mt);
    }
    if let Some(gov) = governance {
        builder = builder.with_governance(gov);
    }
    let handler = builder.build_arc().expect("build handler");
    let dispatcher = JsonRpcDispatcher::new(handler);

    let server_task = tokio::spawn(async move {
        let _ = bound
            .serve_with_shutdown(dispatcher, std::future::pending())
            .await;
    });
    (base_url, server_task)
}

#[tokio::test]
async fn quickstart_connect_send_stream_and_reply_text_e2e() {
    let (base_url, server_task) = start_http_agent(None, None).await;

    // 1. One-line connect from base URL + send_text.
    let client = A2aClient::connect(&base_url)
        .await
        .expect("A2aClient::connect from base URL");
    let resp = client
        .send_text("hello quickstart")
        .await
        .expect("send_text");
    let SendMessageResponse::Task(task) = resp else {
        panic!("expected Task response, got {resp:?}");
    };
    assert_eq!(task.status.state, TaskState::Completed);
    let artifact_text = task
        .artifacts
        .as_ref()
        .and_then(|a| a.first())
        .and_then(|a| a.parts.first())
        .and_then(Part::text_content);
    assert_eq!(artifact_text, Some("echo:hello quickstart"));

    // 2. Connect directly from the explicit well-known agent card URL
    //    (including query string + RFC 3986 fragment stripping).
    let card_url = format!("{base_url}/.well-known/agent-card.json?v=1#section");
    let direct_client = A2aClient::connect(&card_url)
        .await
        .expect("A2aClient::connect from explicit card URL with query and fragment");

    // 3. stream_text streams multiple events through completion.
    let mut stream = direct_client
        .stream_text("stream-me")
        .await
        .expect("stream_text");
    let mut artifact_texts = Vec::new();
    let mut saw_completed = false;
    while let Some(item) = stream.next().await {
        match item.expect("stream event") {
            StreamResponse::ArtifactUpdate(ev) => {
                if let Some(t) = ev.artifact.parts.first().and_then(Part::text_content) {
                    artifact_texts.push(t.to_owned());
                }
            }
            StreamResponse::StatusUpdate(ev) if ev.status.state == TaskState::Completed => {
                saw_completed = true;
            }
            _ => {}
        }
    }
    assert!(saw_completed, "stream_text must reach Completed");
    assert_eq!(artifact_texts, vec!["first chunk", "second chunk"]);

    // 4. Multi-turn InputRequired -> reply_text continues exact task & context.
    let parked = client
        .send_text("need-input")
        .await
        .expect("input-required turn");
    let SendMessageResponse::Task(parked_task) = parked else {
        panic!("expected parked Task");
    };
    assert_eq!(parked_task.status.state, TaskState::InputRequired);

    let resumed = client
        .reply_text(
            parked_task.id.clone(),
            parked_task.context_id.clone(),
            "confirmed",
        )
        .await
        .expect("reply_text continuation");
    let SendMessageResponse::Task(done_task) = resumed else {
        panic!("expected completed Task");
    };
    assert_eq!(done_task.id, parked_task.id);
    assert_eq!(done_task.context_id, parked_task.context_id);
    assert_eq!(done_task.status.state, TaskState::Completed);
    let reply_text = done_task
        .artifacts
        .as_ref()
        .and_then(|a| a.last())
        .and_then(|a| a.parts.first())
        .and_then(Part::text_content);
    assert_eq!(reply_text, Some("echo:confirmed"));

    // 5. Error path: reply_text to unknown task fails cleanly with TaskNotFound.
    let err = client
        .reply_text("nonexistent-task-id", "ctx-none", "orphan")
        .await
        .expect_err("reply_text to unknown task must fail");
    assert!(
        matches!(
            err,
            ClientError::Protocol(ref e)
                if e.code == a2a_protocol_sdk::types::ErrorCode::TaskNotFound
        ),
        "expected TaskNotFound, got {err:?}"
    );

    server_task.abort();
}

#[tokio::test]
async fn grouped_client_and_server_configs_e2e() {
    use a2a_protocol_sdk::server::approval::ApprovalGate;

    let mt = MultiTenantConfig::new()
        .with_resolver(HeaderTenantResolver::new("x-tenant-id"))
        .with_per_tenant_config(
            PerTenantConfig::default()
                .with_default(TenantLimits::default().with_max_concurrent_tasks(Some(16))),
        )
        .require_resolved_tenant();
    let gov = GovernanceConfig::new()
        .with_approval_gate(ApprovalGate::new().allowing_self_approval())
        .with_halt_poll_interval(Duration::from_secs(2));

    let (base_url, server_task) = start_http_agent(Some(mt), Some(gov)).await;

    // Client configured via grouped Timeouts + TlsOptions (without tenant header -> refused).
    let client_no_tenant = ClientBuilder::connect(&base_url)
        .await
        .expect("connect builder")
        .with_timeouts(
            Timeouts::new()
                .with_request_timeout(Duration::from_secs(10))
                .with_stream_connect_timeout(Duration::from_secs(10))
                .with_stream_idle_timeout(Some(Duration::from_secs(60))),
        )
        .with_tls_options(TlsOptions::disabled().require_https_webhooks(true))
        .build()
        .expect("build client");
    assert!(
        client_no_tenant.send_text("missing tenant").await.is_err(),
        "require_resolved_tenant via MultiTenantConfig must refuse missing tenant header"
    );

    // Client sending the required tenant header succeeds.
    struct TenantHeader;
    impl a2a_protocol_sdk::client::CallInterceptor for TenantHeader {
        async fn before(
            &self,
            req: &mut a2a_protocol_sdk::client::ClientRequest,
        ) -> ClientResult<()> {
            req.extra_headers
                .insert("x-tenant-id".into(), "tenant-alpha".into());
            Ok(())
        }

        async fn after(
            &self,
            _resp: &a2a_protocol_sdk::client::ClientResponse,
        ) -> ClientResult<()> {
            Ok(())
        }
    }

    let client_with_tenant = ClientBuilder::connect(&base_url)
        .await
        .expect("connect builder")
        .with_timeouts(Timeouts::new().with_request_timeout(Duration::from_secs(10)))
        .with_tls_options(TlsOptions::disabled())
        .with_interceptor(TenantHeader)
        .build()
        .expect("build tenant client");
    let resp = client_with_tenant
        .send_text("hello tenant")
        .await
        .expect("tenant request succeeds");
    assert!(matches!(resp, SendMessageResponse::Task(t) if t.status.state == TaskState::Completed));

    server_task.abort();
}

#[cfg(feature = "grpc")]
#[tokio::test]
async fn grpc_options_connects_and_sends_text_e2e() {
    use a2a_protocol_sdk::client::{GrpcBareAddressScheme, GrpcCompression, GrpcOptions};
    use a2a_protocol_sdk::server::dispatch::grpc::GrpcCompression as ServerGrpcCompression;
    use a2a_protocol_sdk::server::{GrpcConfig, GrpcDispatcher};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind grpc");
    let addr = listener.local_addr().expect("addr");
    let card = AgentCard::new(
        "gRPC Quickstart Agent",
        "1.0.0",
        AgentInterface::grpc(addr.to_string()),
    )
    .with_description("gRPC GrpcOptions e2e agent")
    .with_skill(AgentSkill::new("echo", "Echo", "Echoes messages").with_tags(["test"]));
    let handler = RequestHandlerBuilder::new(ConversationalExecutor)
        .with_agent_card(card)
        .with_limits(HandlerLimits::default())
        .build_arc()
        .expect("handler");
    let grpc_cfg = GrpcConfig::default()
        .with_accept_compression([ServerGrpcCompression::Gzip])
        .with_send_compression([ServerGrpcCompression::Gzip]);
    let dispatcher = GrpcDispatcher::new(handler, grpc_cfg);
    let server_task = tokio::spawn(async move {
        let _ = dispatcher
            .serve_with_shutdown(listener, std::future::pending())
            .await;
    });

    let client = ClientBuilder::new(addr.to_string())
        .with_timeouts(Timeouts::new().with_request_timeout(Duration::from_secs(10)))
        .with_grpc_options(
            GrpcOptions::new()
                .with_bare_address_scheme(GrpcBareAddressScheme::Http)
                .with_keep_alive(Duration::from_secs(30), Duration::from_secs(10))
                .with_send_compression(GrpcCompression::Gzip)
                .with_accept_compression([GrpcCompression::Gzip])
                .with_max_message_size(4 * 1024 * 1024),
        )
        .build_grpc()
        .await
        .expect("build_grpc with GrpcOptions");

    let resp = client
        .send_text("hello grpc")
        .await
        .expect("grpc send_text");
    let SendMessageResponse::Task(task) = resp else {
        panic!("expected Task, got {resp:?}");
    };
    assert_eq!(task.status.state, TaskState::Completed);

    server_task.abort();
}

#[cfg(feature = "tls-rustls")]
#[tokio::test]
async fn tls_options_mtls_handshake_e2e() {
    use std::sync::Arc;

    use rustls_pki_types::pem::PemObject;

    let mut ca_params = rcgen::CertificateParams::new(vec![]).expect("ca params");
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    ca_params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "SDK TlsOptions Test CA");
    let ca_key = rcgen::KeyPair::generate().expect("ca key");
    let ca = ca_params.self_signed(&ca_key).expect("self-signed ca");
    let issuer = rcgen::Issuer::new(ca_params, ca_key);

    let server_key = rcgen::KeyPair::generate().expect("server key");
    let server_cert = rcgen::CertificateParams::new(vec!["127.0.0.1".into()])
        .expect("server params")
        .signed_by(&server_key, &issuer)
        .expect("server cert");

    let mut client_params = rcgen::CertificateParams::new(vec!["caller".into()]).expect("client");
    client_params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ClientAuth];
    let client_key = rcgen::KeyPair::generate().expect("client key");
    let client_cert = client_params
        .signed_by(&client_key, &issuer)
        .expect("client cert");

    let provider = a2a_protocol_sdk::client::tls::crypto_provider();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(ca.der().clone()).expect("add ca");
    let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
        Arc::new(roots),
        Arc::clone(&provider),
    )
    .build()
    .expect("client verifier");
    let server_chain =
        rustls_pki_types::CertificateDer::pem_slice_iter(server_cert.pem().as_bytes())
            .collect::<Result<Vec<_>, _>>()
            .expect("server chain");
    let server_priv =
        rustls_pki_types::PrivateKeyDer::from_pem_slice(server_key.serialize_pem().as_bytes())
            .expect("server key");
    let mut server_tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("tls versions")
        .with_client_cert_verifier(verifier)
        .with_single_cert(server_chain, server_priv)
        .expect("server tls config");
    server_tls.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];

    let bound = Server::bind("127.0.0.1:0")
        .await
        .expect("bind")
        .with_tls(server_tls);
    let addr = bound.local_addr().expect("local_addr");
    let base_url = format!("https://{addr}");

    let card = AgentCard::new(
        "mTLS Quickstart Agent",
        "1.0.0",
        AgentInterface::jsonrpc(&base_url),
    )
    .with_description("mTLS TlsOptions e2e agent")
    .with_skill(AgentSkill::new("echo", "Echo", "Echoes messages").with_tags(["test"]));
    let handler = RequestHandlerBuilder::new(ConversationalExecutor)
        .with_agent_card(card)
        .build_arc()
        .expect("handler");
    let server_task = tokio::spawn(async move {
        let _ = bound
            .serve_with_shutdown(JsonRpcDispatcher::new(handler), std::future::pending())
            .await;
    });

    // Without client identity, mTLS server must reject the handshake.
    let no_cert_client = ClientBuilder::new(&base_url)
        .with_tls_options(TlsOptions::new().with_extra_roots_pem(ca.pem().into_bytes()))
        .build()
        .expect("build ca-only client");
    assert!(
        no_cert_client.send_text("unauthorized").await.is_err(),
        "mTLS server must reject client without identity certificate"
    );

    // With CA root + client identity via TlsOptions, mTLS send_text succeeds.
    let mtls_client = ClientBuilder::new(&base_url)
        .with_tls_options(
            TlsOptions::new()
                .with_extra_roots_pem(ca.pem().into_bytes())
                .with_client_identity_pem(
                    client_cert.pem().into_bytes(),
                    client_key.serialize_pem().into_bytes(),
                ),
        )
        .build()
        .expect("build mTLS client");
    let resp = mtls_client
        .send_text("hello mtls")
        .await
        .expect("mTLS send_text must succeed");
    let SendMessageResponse::Task(task) = resp else {
        panic!("expected Task, got {resp:?}");
    };
    assert_eq!(task.status.state, TaskState::Completed);
    let artifact_text = task
        .artifacts
        .as_ref()
        .and_then(|a| a.first())
        .and_then(|a| a.parts.first())
        .and_then(Part::text_content);
    assert_eq!(artifact_text, Some("echo:hello mtls"));

    server_task.abort();
}
