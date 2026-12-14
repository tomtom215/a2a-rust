// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Full-stack SDK end-to-end post-quantum test:
//! - Dual-signed `ML-DSA-87` + `EdDSA` Agent Card served by `GrpcDispatcher`
//!   and verified over HTTP with `SignaturePolicy::Cnsa20`
//! - Over 7 KB `ML-DSA-87` JWT Bearer header plus over 11 KB tracing headers
//!   (over 19 KB HTTP/2 header list) sent end-to-end over `GrpcTransport` to
//!   `GrpcDispatcher`, authenticated by `JwtAuthInterceptor` with
//!   `SignaturePolicy::Cnsa20`
//! - `ML-DSA-87` `ContentSigner` provenance verified by `A2aClient` under
//!   `SignaturePolicy::Cnsa20`.

#![cfg(all(
    feature = "grpc",
    feature = "signing",
    feature = "auth-jwt",
    feature = "crypto-aws-lc-rs"
))]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use a2a_protocol_sdk::client::discovery::{CardFetchOptions, fetch_card_from_url_with_options};
use a2a_protocol_sdk::client::interceptor::{CallInterceptor, ClientRequest, ClientResponse};
use a2a_protocol_sdk::extensions::provenance::ContentSigner;
use a2a_protocol_sdk::prelude::*;
use a2a_protocol_sdk::server::auth::jwt::{Jwks as ServerJwks, JwtAuthInterceptor, JwtValidator};
use a2a_protocol_sdk::server::dispatch::grpc::{GrpcConfig, GrpcDispatcher};
use a2a_protocol_sdk::types::security::{HttpAuthSecurityScheme, SecurityScheme};
use a2a_protocol_sdk::types::signing::{ALG_ML_DSA_87, Jwks as TypesJwks, SigningKey};

struct ReplyExec;
agent_executor!(ReplyExec, |ctx, queue| async {
    let reply = Message::agent_text(
        format!("reply-{}", ctx.task_id),
        "post-quantum gRPC reply verified",
    );
    let _ = queue
        .write(StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
            ctx.task_id.clone(),
            ctx.context_id.clone(),
            TaskStatus::new(TaskState::Completed).with_message(reply),
        )))
        .await;
    Ok(())
});

struct BigPqHeaderInterceptor {
    bearer: String,
    baggage: String,
    tracestate: String,
}

impl CallInterceptor for BigPqHeaderInterceptor {
    async fn before(&self, req: &mut ClientRequest) -> ClientResult<()> {
        req.extra_headers
            .insert("authorization".into(), format!("Bearer {}", self.bearer));
        req.extra_headers
            .insert("baggage".into(), self.baggage.clone());
        req.extra_headers
            .insert("tracestate".into(), self.tracestate.clone());
        Ok(())
    }

    async fn after(&self, _resp: &ClientResponse) -> ClientResult<()> {
        Ok(())
    }
}

#[tokio::test]
async fn grpc_ml_dsa_87_large_bearer_dual_card_and_provenance_cnsa20_e2e() {
    let jwt_key = SigningKey::generate_ml_dsa_87().unwrap();
    let card_pq_key = SigningKey::generate_ml_dsa_87().unwrap();
    let card_ed_key = SigningKey::generate_ed25519().unwrap();
    let content_signer = ContentSigner::generate_ml_dsa_87("content-cnsa-87").unwrap();
    let content_jwk = content_signer.public_jwk();

    let exp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    let claims = serde_json::json!({
        "iss": "https://cnsa-idp.example",
        "aud": "a2a-grpc-cnsa",
        "sub": "grpc-operator",
        "exp": exp,
        "pad": "x".repeat(1024),
    });
    let jwt87 = jwt_key
        .sign_jws_compact(
            &serde_json::to_vec(&claims).unwrap(),
            Some("jwt-87"),
            Some("JWT"),
        )
        .unwrap();
    assert!(
        jwt87.len() > 7_000,
        "expected >7KB ML-DSA-87 JWT, got {} bytes",
        jwt87.len()
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    // Dual-signed Agent Card (ML-DSA-87 + EdDSA) advertising the gRPC interface
    let mut schemes = HashMap::new();
    let mut bearer_scheme = HttpAuthSecurityScheme::new("Bearer");
    bearer_scheme.bearer_format = Some("JWT".into());
    schemes.insert("bearer".into(), SecurityScheme::Http(bearer_scheme));
    let mut card = AgentCard::new(
        "CNSA 2.0 gRPC Agent",
        "1.0.0",
        AgentInterface::grpc(format!("http://{addr}")),
    )
    .with_description("End-to-end post-quantum gRPC agent")
    .with_capabilities(AgentCapabilities::none().with_extensions(vec![
        a2a_protocol_sdk::types::AgentExtension::new(
            a2a_protocol_sdk::extensions::idempotency::IDEMPOTENCY_EXTENSION_URI,
        ),
        a2a_protocol_sdk::types::AgentExtension::new(
            a2a_protocol_sdk::extensions::failure::FAILURE_EXTENSION_URI,
        ),
        a2a_protocol_sdk::types::AgentExtension::new(
            a2a_protocol_sdk::extensions::budget::BUDGET_EXTENSION_URI,
        ),
        a2a_protocol_sdk::types::AgentExtension::new(
            a2a_protocol_sdk::extensions::lineage::LINEAGE_EXTENSION_URI,
        ),
        a2a_protocol_sdk::types::AgentExtension::new(
            a2a_protocol_sdk::extensions::provenance::PROVENANCE_EXTENSION_URI,
        ),
    ]))
    .with_skill(AgentSkill::new("echo", "Echo", "Replies with signed content").with_tags(["pq"]));
    card.security_schemes = Some(schemes);
    card.sign_dual(&card_pq_key, "card-pq-87", &card_ed_key, "card-ed-1")
        .unwrap();

    let server_jwks = ServerJwks::new()
        .with_ml_dsa_raw("jwt-87", ALG_ML_DSA_87, &jwt_key.public_key_bytes())
        .unwrap();
    let jwt_auth = JwtAuthInterceptor::new(
        JwtValidator::new()
            .with_issuer("https://cnsa-idp.example")
            .with_audience("a2a-grpc-cnsa")
            .with_signature_policy(SignaturePolicy::Cnsa20),
        server_jwks,
    );

    let handler = Arc::new(
        RequestHandlerBuilder::new(ReplyExec)
            .with_agent_card(card)
            .with_interceptor(jwt_auth)
            .with_content_signer(content_signer)
            .build()
            .expect("build gRPC handler"),
    );

    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let grpc_task = tokio::spawn(async move {
        let _ = GrpcDispatcher::new(handler, GrpcConfig::default())
            .serve_with_shutdown(listener, async {
                let _ = shutdown_rx.await;
            })
            .await;
    });

    // 1. Discover dual-signed Agent Card from the gRPC listener and verify under Cnsa20
    let card_url = format!("http://{addr}/.well-known/agent-card.json");
    let card_jwks = TypesJwks::new(vec![
        card_ed_key.to_public_jwk(Some("card-ed-1")),
        card_pq_key.to_public_jwk(Some("card-pq-87")),
    ]);
    let discovered = fetch_card_from_url_with_options(
        &card_url,
        &CardFetchOptions::default()
            .with_signature_keys(card_jwks)
            .with_signature_policy(SignaturePolicy::Cnsa20),
    )
    .await
    .expect("dual-signed ML-DSA-87 + EdDSA card must verify under Cnsa20");

    // 2. Call over GrpcTransport with >7KB ML-DSA-87 Bearer JWT + >11KB headers (>19KB total)
    //    and verify ML-DSA-87 signed reply provenance under SignaturePolicy::Cnsa20!
    let client = ClientBuilder::from_card(&discovered)
        .unwrap()
        .allow_plaintext_credentials()
        .with_interceptor(BigPqHeaderInterceptor {
            bearer: jwt87,
            baggage: format!("k={}", "v".repeat(7_500)),
            tracestate: format!("a2a={}", "t".repeat(3_500)),
        })
        .with_content_keys(TypesJwks::new(vec![content_jwk]))
        .with_signature_policy(SignaturePolicy::Cnsa20)
        .require_signed_content()
        .build_grpc()
        .await
        .expect("build gRPC client");

    let response = client
        .send_message(MessageSendParams::new(Message::user_text(
            "grpc-pq-1",
            "hello over ML-DSA-87 gRPC",
        )))
        .await
        .expect(
            "gRPC SendMessage with >7KB ML-DSA-87 bearer JWT and ML-DSA-87 provenance must succeed",
        );

    match response {
        SendMessageResponse::Task(task) => {
            assert_eq!(task.status.state, TaskState::Completed);
            let text = task
                .status
                .message
                .as_ref()
                .and_then(Message::text)
                .unwrap_or_default();
            assert_eq!(text, "post-quantum gRPC reply verified");
        }
        other => panic!("expected completed task, got {other:?}"),
    }

    let _ = shutdown_tx.send(());
    let _ = grpc_task.await;
}
