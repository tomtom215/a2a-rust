// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Post-quantum client tests: CNSA 2.0 SHA-384/HMAC-SHA-384 webhook helpers,
//! `CardFetchOptions::with_signature_policy` (dual-signed ML-DSA-87 + EdDSA
//! Agent Card verification), and `ClientBuilder::from_signed_card_with_policy` /
//! `ClientBuilder::with_signature_policy`.

#![cfg(all(feature = "webhook", feature = "signing", feature = "crypto-aws-lc-rs"))]

use a2a_protocol_client::ClientBuilder;
use a2a_protocol_client::discovery::{CardFetchOptions, fetch_card_from_url_with_options};
use a2a_protocol_client::webhook::{
    WebhookHashAlg, WebhookOutcome, WebhookReceiver, digest_sha256, digest_sha384,
    new_notification_token, sign_webhook_hmac_sha256, sign_webhook_hmac_sha384,
    verify_webhook_hmac_sha256, verify_webhook_hmac_sha384,
};
use a2a_protocol_extensions::provenance::{ContentSigner, sign_content};
use a2a_protocol_types::SignaturePolicy;
use a2a_protocol_types::agent_card::{AgentCard, AgentInterface, AgentSkill};
use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
use a2a_protocol_types::message::Message;
use a2a_protocol_types::params::MessageSendParams;
use a2a_protocol_types::push::TaskPushNotificationConfig;
use a2a_protocol_types::signing::{Jwks, SigningKey};
use a2a_protocol_types::task::{ContextId, TaskId, TaskState, TaskStatus};
use http_body_util::Full;
use hyper::body::Bytes;

#[test]
fn webhook_cnsa20_sha384_and_hmac_sha384_helpers_and_receiver() {
    let secret = [0xabu8; 48];
    let payload = br#"{"statusUpdate":{"taskId":"t1"}}"#;

    // SHA-256 and SHA-384 length-prefixed digests separate parts cleanly
    let d256 = digest_sha256(&[b"ab".as_slice(), b"c".as_slice()]);
    assert_eq!(d256.len(), 32);
    assert_ne!(d256, digest_sha256(&[b"a".as_slice(), b"bc".as_slice()]));

    let d384 = digest_sha384(&[b"ab".as_slice(), b"c".as_slice()]);
    assert_eq!(d384.len(), 48);
    assert_ne!(d384, digest_sha384(&[b"a".as_slice(), b"bc".as_slice()]));

    // HMAC-SHA-256 round-trip & tamper detection
    let tag256 = sign_webhook_hmac_sha256(&secret[..32], payload);
    assert!(verify_webhook_hmac_sha256(&secret[..32], payload, &tag256));
    assert!(!verify_webhook_hmac_sha256(
        &secret[..32],
        b"tampered",
        &tag256
    ));
    let mut bad256 = tag256;
    bad256[0] ^= 0x01;
    assert!(!verify_webhook_hmac_sha256(&secret[..32], payload, &bad256));

    // CNSA 2.0 HMAC-SHA-384 round-trip & tamper detection
    let tag384 = sign_webhook_hmac_sha384(&secret, payload);
    assert_eq!(tag384.len(), 48);
    assert!(verify_webhook_hmac_sha384(&secret, payload, &tag384));
    assert!(!verify_webhook_hmac_sha384(&secret, b"tampered", &tag384));
    let mut bad384 = tag384;
    bad384[47] ^= 0x80;
    assert!(!verify_webhook_hmac_sha384(&secret, payload, &bad384));

    // WebhookReceiver configured with SHA-384 internal hashing
    let receiver = WebhookReceiver::new().with_hash_alg(WebhookHashAlg::Sha384);
    assert_eq!(receiver.hash_alg(), WebhookHashAlg::Sha384);
    let token = new_notification_token();
    let mut cfg = TaskPushNotificationConfig::new("t-384", "https://hooks.example/a2a");
    cfg.token = Some(token.clone());
    receiver.register(&cfg).unwrap();

    let event = StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
        TaskId::new("t-384"),
        ContextId::new("c-384"),
        TaskStatus::new(TaskState::Working),
    ));
    let body = serde_json::to_vec(&event).unwrap();
    let mut headers = hyper::HeaderMap::new();
    headers.insert("x-a2a-notification-token", token.parse().unwrap());

    assert!(matches!(
        receiver.receive(&headers, &body),
        WebhookOutcome::Accepted { .. }
    ));
    assert!(matches!(
        receiver.receive(&headers, &body),
        WebhookOutcome::Duplicate { .. }
    ));

    // Switching hash_alg re-indexes registrations and clears incompatible dedup keys
    let switched = receiver.with_hash_alg(WebhookHashAlg::Sha256);
    assert_eq!(switched.hash_alg(), WebhookHashAlg::Sha256);
    assert!(matches!(
        switched.receive(&headers, &body),
        WebhookOutcome::Accepted { .. }
    ));
    assert!(matches!(
        switched.receive(&headers, &body),
        WebhookOutcome::Duplicate { .. }
    ));
}

#[tokio::test]
async fn card_fetch_and_content_keys_enforce_signature_policy_over_http() {
    let pq87 = SigningKey::generate_ml_dsa_87().unwrap();
    let ed = SigningKey::generate_ed25519().unwrap();

    let mut card = AgentCard::new(
        "Dual-Signed Agent",
        "1.0.0",
        AgentInterface::jsonrpc("https://agent.example/rpc"),
    )
    .with_description("Dual-signed ML-DSA-87 + EdDSA card")
    .with_skill(AgentSkill::new("s1", "S1", "Skill 1").with_tags(["s1"]));
    card.sign_dual(&pq87, "pq-87", &ed, "ed-1").unwrap();
    let card_json = serde_json::to_vec(&card).unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let body = card_json.clone();
            tokio::spawn(async move {
                let io = hyper_util::rt::TokioIo::new(stream);
                let svc = hyper::service::service_fn(move |_req| {
                    let body = body.clone();
                    async move {
                        Ok::<_, std::convert::Infallible>(
                            hyper::Response::builder()
                                .status(200)
                                .header("content-type", "application/json")
                                .body(Full::new(Bytes::from(body)))
                                .unwrap(),
                        )
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(io, svc)
                    .await;
            });
        }
    });

    let url = format!("http://{addr}/.well-known/agent-card.json");
    let classical_jwks = Jwks::new(vec![ed.to_public_jwk(Some("ed-1"))]);
    let combined_jwks = Jwks::new(vec![
        ed.to_public_jwk(Some("ed-1")),
        pq87.to_public_jwk(Some("pq-87")),
    ]);

    // Classical-only JWKS passes HybridOrClassical, fails PostQuantumOnly
    fetch_card_from_url_with_options(
        &url,
        &CardFetchOptions::default()
            .with_signature_keys(classical_jwks.clone())
            .with_signature_policy(SignaturePolicy::HybridOrClassical),
    )
    .await
    .expect("classical JWKS verifies under HybridOrClassical");

    assert!(
        fetch_card_from_url_with_options(
            &url,
            &CardFetchOptions::default()
                .with_signature_keys(classical_jwks.clone())
                .with_signature_policy(SignaturePolicy::PostQuantumOnly),
        )
        .await
        .is_err()
    );

    // Combined JWKS passes Cnsa20 because card carries ML-DSA-87 signature
    fetch_card_from_url_with_options(
        &url,
        &CardFetchOptions::default()
            .with_signature_keys(combined_jwks.clone())
            .with_signature_policy(SignaturePolicy::Cnsa20),
    )
    .await
    .expect("dual-signed ML-DSA-87 + EdDSA card verifies under Cnsa20");

    // ClientBuilder::from_signed_card_with_policy enforces policy on local card JSON
    let card_bytes = serde_json::to_vec(&card).unwrap();
    assert!(
        ClientBuilder::from_signed_card_with_policy(
            &card_bytes,
            classical_jwks,
            SignaturePolicy::PostQuantumOnly,
        )
        .is_err()
    );
    assert!(
        ClientBuilder::from_signed_card_with_policy(
            &card_bytes,
            combined_jwks,
            SignaturePolicy::Cnsa20,
        )
        .is_ok()
    );

    // ClientBuilder::with_signature_policy enforces policy on content provenance replies
    let pq65_signer = ContentSigner::generate_ml_dsa_65("c65").unwrap();
    let pq87_signer = ContentSigner::generate_ml_dsa_87("c87").unwrap();
    let content_jwks = Jwks::new(vec![pq65_signer.public_jwk(), pq87_signer.public_jwk()]);

    let mut msg65 = Message::agent_text("m65", "ML-DSA-65 message");
    sign_content(&mut msg65, &pq65_signer).unwrap();
    let mut msg87 = Message::agent_text("m87", "ML-DSA-87 message");
    sign_content(&mut msg87, &pq87_signer).unwrap();

    // Serve signed replies from a tiny local JSON-RPC stub (echoing request id)
    let msg65_val = serde_json::to_value(&msg65).unwrap();
    let msg87_val = serde_json::to_value(&msg87).unwrap();

    let rpc_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rpc_addr = rpc_listener.local_addr().unwrap();
    tokio::spawn(async move {
        use http_body_util::BodyExt as _;
        loop {
            let Ok((stream, _)) = rpc_listener.accept().await else {
                break;
            };
            let m65 = msg65_val.clone();
            let m87 = msg87_val.clone();
            tokio::spawn(async move {
                let io = hyper_util::rt::TokioIo::new(stream);
                let svc = hyper::service::service_fn(
                    move |req: hyper::Request<hyper::body::Incoming>| {
                        let m65 = m65.clone();
                        let m87 = m87.clone();
                        async move {
                            let is_87 = req.uri().path() == "/87";
                            let req_bytes = req.into_body().collect().await.unwrap().to_bytes();
                            let req_json: serde_json::Value =
                                serde_json::from_slice(&req_bytes).unwrap();
                            let id = req_json.get("id").cloned().unwrap_or(serde_json::json!(1));
                            let body = serde_json::to_vec(&serde_json::json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "message": if is_87 { m87 } else { m65 } }
                            }))
                            .unwrap();
                            Ok::<_, std::convert::Infallible>(
                                hyper::Response::builder()
                                    .status(200)
                                    .header("content-type", "application/json")
                                    .body(Full::new(Bytes::from(body)))
                                    .unwrap(),
                            )
                        }
                    },
                );
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(io, svc)
                    .await;
            });
        }
    });

    let send_params = MessageSendParams::new(Message::user_text("u-1", "hi"));
    let client_pq = ClientBuilder::new(format!("http://{rpc_addr}/65"))
        .with_content_keys(content_jwks.clone())
        .with_signature_policy(SignaturePolicy::PostQuantumOnly)
        .require_signed_content()
        .build()
        .unwrap();
    client_pq
        .send_message(send_params.clone())
        .await
        .expect("ML-DSA-65 reply must verify under PostQuantumOnly");

    let client_cnsa_65 = ClientBuilder::new(format!("http://{rpc_addr}/65"))
        .with_content_keys(content_jwks.clone())
        .with_signature_policy(SignaturePolicy::Cnsa20)
        .require_signed_content()
        .build()
        .unwrap();
    assert!(
        client_cnsa_65
            .send_message(send_params.clone())
            .await
            .is_err()
    );

    let client_cnsa_87 = ClientBuilder::new(format!("http://{rpc_addr}/87"))
        .with_content_keys(content_jwks)
        .with_signature_policy(SignaturePolicy::Cnsa20)
        .require_signed_content()
        .build()
        .unwrap();
    client_cnsa_87
        .send_message(send_params)
        .await
        .expect("ML-DSA-87 reply must verify under Cnsa20");
}
