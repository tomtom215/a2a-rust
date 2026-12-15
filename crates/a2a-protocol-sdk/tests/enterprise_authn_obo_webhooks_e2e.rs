// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! End-to-end integration tests for enterprise authentication, pooled per-call
//! `CallOptions` OBO, `DPoP`, RFC 7523 `private_key_jwt`, workload identity
//! federation, interactive `AuthRequiredHandler`, Standard Webhooks
//! HMAC-SHA256 / CNSA 2.0 HMAC-SHA384 + replay window, `A2A-Delivery-Id`
//! deduplication, and distributed `WebhookRegistrationStore`.

#![cfg(all(feature = "auth-jwt", feature = "signing", feature = "webhook"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use a2a_protocol_sdk::client::token_provider::{
    ClientAssertionSigner, DpopAuthInterceptor, DpopProofSigner, ExchangeRequest,
    JWT_BEARER_CLIENT_ASSERTION_TYPE, ProjectedFileTokenProvider, TokenExchange,
    WorkloadIdentityRequest, WorkloadIdentityTokenProvider,
};
use a2a_protocol_sdk::client::webhook::{
    StoredWebhookRegistration, WEBHOOK_ID_HEADER, WEBHOOK_SIGNATURE_HEADER,
    WEBHOOK_TIMESTAMP_HEADER, WebhookError, WebhookOutcome, WebhookReceiver,
    WebhookRegistrationStore, WebhookRejection, WebhookSignaturePolicy, new_notification_token,
    sign_standard_webhook_sha384, sign_standard_webhook_v1,
};
use a2a_protocol_sdk::client::{
    AuthContext, AuthRequiredDecision, AuthRequiredHandler, BearerAuthInterceptor, CallOptions,
    ClientBuilder, ClientError, ClientResult, OAuth2ClientCredentials, TokenProvider,
};
use a2a_protocol_sdk::server::auth::dpop::DpopVerifier;
use a2a_protocol_sdk::server::auth::jwt::{Jwks, JwtAuthInterceptor, JwtValidator};
use a2a_protocol_sdk::server::dispatch::JsonRpcDispatcher;
use a2a_protocol_sdk::server::push::{
    HttpPushSender, PushSender, WebhookSigningAlg, WebhookSigningConfig,
};
use a2a_protocol_sdk::server::serve::Server;
use a2a_protocol_sdk::server::{
    AgentExecutor, BearerTokenAuthInterceptor, ClaimsTenantResolver, EventEmitter, RequestHandler,
    RequestHandlerBuilder, TenantAwareInMemoryPushConfigStore, TenantAwareInMemoryTaskStore,
};
use a2a_protocol_sdk::types::events::{StreamResponse, TaskStatusUpdateEvent};
use a2a_protocol_sdk::types::message::{Message, MessageId, MessageRole, Part};
use a2a_protocol_sdk::types::params::{MessageSendParams, TaskQueryParams};
use a2a_protocol_sdk::types::push::TaskPushNotificationConfig;
use a2a_protocol_sdk::types::security::{HttpAuthSecurityScheme, SecurityScheme};
use a2a_protocol_sdk::types::signing::{
    JwsSigner, LocalJwsSigner, SigningKey, sign_jws_compact_async,
};
use a2a_protocol_sdk::types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};
use a2a_protocol_sdk::types::{AgentCard, AgentInterface, AgentSkill, SendMessageResponse};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn bearer_card(url: &str) -> AgentCard {
    let mut card = AgentCard::new(
        "Enterprise E2E Agent",
        "1.0.0",
        AgentInterface::new(url, "JSONRPC"),
    )
    .with_description("Enterprise E2E test agent")
    .with_skill(
        AgentSkill::new("echo", "Echo", "Echoes requests").with_tags(vec!["test".to_owned()]),
    );
    card.security_schemes = Some(HashMap::from([(
        "bearer".to_owned(),
        SecurityScheme::Http(HttpAuthSecurityScheme::new("bearer")),
    )]));
    card
}

async fn spawn_jsonrpc_server(
    handler: Arc<RequestHandler>,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let dispatcher = Arc::new(JsonRpcDispatcher::new(handler));
    let handle = tokio::spawn(async move {
        let _ = Server::from_listener(listener)
            .serve_with_shutdown(dispatcher, std::future::pending())
            .await;
    });
    (format!("http://{addr}"), handle)
}

fn send_params(id: &str, text: &str) -> MessageSendParams {
    MessageSendParams::new(Message::new(
        MessageId::new(id),
        MessageRole::User,
        vec![Part::text(text)],
    ))
}

#[tokio::test]
async fn pooled_client_concurrent_obo_call_options_and_bearer_override() {
    struct EchoPrincipalExecutor;
    a2a_protocol_sdk::server::agent_executor!(EchoPrincipalExecutor, |ctx, queue| async {
        let emitter = EventEmitter::new(ctx, queue);
        emitter.complete_with_text("delegated-ok").await?;
        Ok(())
    });

    let signing_key = SigningKey::generate_ed25519().unwrap();
    let jws_signer: Arc<dyn JwsSigner> =
        Arc::new(LocalJwsSigner::new("obo-k1", signing_key).unwrap());
    let pub_jwk = jws_signer.public_jwk().unwrap();
    let jwks_json = serde_json::json!({ "keys": [pub_jwk] });
    let jwks = Jwks::from_json(&serde_json::to_vec(&jwks_json).unwrap()).unwrap();

    let validator = JwtValidator::new()
        .with_issuer("https://idp.example")
        .with_audience("https://agent.example");
    let auth = JwtAuthInterceptor::new(validator, jwks);

    let handler = Arc::new(
        RequestHandlerBuilder::new(EchoPrincipalExecutor)
            .with_agent_card(bearer_card("http://127.0.0.1"))
            .with_task_store(TenantAwareInMemoryTaskStore::new())
            .with_push_config_store(TenantAwareInMemoryPushConfigStore::new())
            .with_interceptor(auth)
            .with_tenant_resolver(ClaimsTenantResolver::new())
            .require_resolved_tenant()
            .build()
            .unwrap(),
    );
    let (url, server) = spawn_jsonrpc_server(handler).await;

    // An OBO TokenProvider that inspects per-call AuthContext (principal + subject_token)
    // and mints a user-scoped JWT on a single shared pooled A2aClient.
    struct OboProvider {
        signer: Arc<dyn JwsSigner>,
        invalidations: AtomicUsize,
    }
    impl TokenProvider for OboProvider {
        fn access_token<'a>(
            &'a self,
            ctx: &'a AuthContext,
        ) -> Pin<Box<dyn Future<Output = ClientResult<String>> + Send + 'a>> {
            Box::pin(async move {
                let principal = ctx
                    .principal
                    .clone()
                    .unwrap_or_else(|| "service-account".to_owned());
                let tenant = ctx.tenant.clone().unwrap_or_else(|| "shared".to_owned());
                let subject_tok = ctx
                    .subject_token
                    .as_ref()
                    .map(|z| z.as_str().to_owned())
                    .unwrap_or_default();
                let payload = serde_json::to_vec(&serde_json::json!({
                    "iss": "https://idp.example",
                    "aud": "https://agent.example",
                    "sub": principal,
                    "org_id": tenant,
                    "obo_src": subject_tok,
                    "exp": now_secs() + 300,
                }))
                .unwrap();
                sign_jws_compact_async(self.signer.as_ref(), &payload, Some("JWT"))
                    .await
                    .map_err(|e| ClientError::Transport(e.to_string()))
            })
        }

        fn invalidate(&self, _token: &str) {
            self.invalidations.fetch_add(1, Ordering::SeqCst);
        }
    }

    let provider = Arc::new(OboProvider {
        signer: Arc::clone(&jws_signer),
        invalidations: AtomicUsize::new(0),
    });
    let client = Arc::new(
        ClientBuilder::new(&url)
            .with_interceptor(BearerAuthInterceptor::new(
                Arc::clone(&provider) as Arc<dyn TokenProvider>
            ))
            .build()
            .unwrap(),
    );

    // Concurrent calls for Alice (tenant-a) and Bob (tenant-b) over ONE pooled client.
    let c1 = Arc::clone(&client);
    let c2 = Arc::clone(&client);
    let (res_alice, res_bob) = tokio::join!(
        c1.send_message_with_options(
            send_params("m-alice", "hi from alice"),
            CallOptions::new()
                .with_header("x-request-tag", "alice-tag")
                .with_auth_context(
                    AuthContext::new()
                        .with_principal("alice")
                        .with_tenant("tenant-a")
                        .with_subject_token("alice-subject-tok"),
                ),
        ),
        c2.send_message_with_options(
            send_params("m-bob", "hi from bob"),
            CallOptions::new()
                .with_header("x-request-tag", "bob-tag")
                .with_auth_context(
                    AuthContext::new()
                        .with_principal("bob")
                        .with_tenant("tenant-b")
                        .with_subject_token("bob-subject-tok"),
                ),
        ),
    );

    let alice_task_id = match res_alice.unwrap() {
        SendMessageResponse::Task(t) => t.id.0,
        other => panic!("expected task: {other:?}"),
    };
    let bob_task_id = match res_bob.unwrap() {
        SendMessageResponse::Task(t) => t.id.0,
        other => panic!("expected task: {other:?}"),
    };

    // Bob MUST NOT be able to read Alice's task (isolated tenant + caller partition).
    let cross = client
        .get_task_with_options(
            TaskQueryParams::new(alice_task_id.clone()),
            CallOptions::new().with_auth_context(
                AuthContext::new()
                    .with_principal("bob")
                    .with_tenant("tenant-b"),
            ),
        )
        .await;
    assert!(cross.is_err(), "Bob must not see Alice's task");

    // Alice CAN read her own task; Bob CAN read his own task.
    let a_got = client
        .get_task_with_options(
            TaskQueryParams::new(alice_task_id.clone()),
            CallOptions::new().with_auth_context(
                AuthContext::new()
                    .with_principal("alice")
                    .with_tenant("tenant-a"),
            ),
        )
        .await
        .unwrap();
    assert_eq!(a_got.id.0, alice_task_id);
    let b_got = client
        .get_task_with_options(
            TaskQueryParams::new(bob_task_id.clone()),
            CallOptions::new().with_auth_context(
                AuthContext::new()
                    .with_principal("bob")
                    .with_tenant("tenant-b"),
            ),
        )
        .await
        .unwrap();
    assert_eq!(b_got.id.0, bob_task_id);

    // Explicit per-call bearer override that gets 401 MUST NOT invalidate shared provider!
    let bad_override = client
        .get_task_with_options(
            TaskQueryParams::new(alice_task_id),
            CallOptions::new().with_bearer_token("invalid.override.jwt"),
        )
        .await;
    assert!(matches!(
        bad_override,
        Err(ClientError::UnexpectedStatus { status: 401, .. })
    ));
    assert_eq!(
        provider.invalidations.load(Ordering::SeqCst),
        0,
        "401 on explicit per-call bearer override must not invalidate shared provider"
    );

    server.abort();
}

#[tokio::test]
async fn dpop_end_to_end_live_http_roundtrip_and_bearer_rejection() {
    struct SimpleExec;
    a2a_protocol_sdk::server::agent_executor!(SimpleExec, |ctx, queue| async {
        EventEmitter::new(ctx, queue)
            .complete_with_text("dpop-verified")
            .await?;
        Ok(())
    });

    // Issuer key signs the access token; client DPoP key signs per-request DPoP proofs.
    let idp_key = SigningKey::generate_ed25519().unwrap();
    let idp_signer: Arc<dyn JwsSigner> = Arc::new(LocalJwsSigner::new("idp-1", idp_key).unwrap());
    let idp_jwks = Jwks::from_json(
        &serde_json::to_vec(&serde_json::json!({ "keys": [idp_signer.public_jwk().unwrap()] }))
            .unwrap(),
    )
    .unwrap();

    let dpop_key = SigningKey::generate_es384().unwrap();
    let dpop_signer =
        DpopProofSigner::new(Arc::new(LocalJwsSigner::new("dpop-1", dpop_key).unwrap()));
    let jkt = dpop_signer.jwk_thumbprint().unwrap();

    let bound_access_token = sign_jws_compact_async(
        idp_signer.as_ref(),
        &serde_json::to_vec(&serde_json::json!({
            "iss": "https://idp.example",
            "aud": "https://dpop-agent.example",
            "sub": "dpop-client",
            "cnf": { "jkt": jkt },
            "exp": now_secs() + 300,
        }))
        .unwrap(),
        Some("JWT"),
    )
    .await
    .unwrap();

    let validator = JwtValidator::new()
        .with_issuer("https://idp.example")
        .with_audience("https://dpop-agent.example");
    let jwt_auth = JwtAuthInterceptor::new(validator, idp_jwks).require_dpop(DpopVerifier::new());

    let handler = Arc::new(
        RequestHandlerBuilder::new(SimpleExec)
            .with_agent_card(bearer_card("http://127.0.0.1"))
            .with_interceptor(jwt_auth)
            .build()
            .unwrap(),
    );
    let (url, server) = spawn_jsonrpc_server(handler).await;

    // 1. Client with DpopAuthInterceptor succeeds across multiple calls (fresh jti per call).
    let token_provider: Arc<dyn TokenProvider> = Arc::new(
        a2a_protocol_sdk::client::StaticTokenProvider::new(bound_access_token),
    );
    let dpop_client = ClientBuilder::new(&url)
        .with_interceptor(DpopAuthInterceptor::new(
            Arc::clone(&token_provider),
            dpop_signer,
            format!("{url}/"),
        ))
        .build()
        .unwrap();

    let r1 = dpop_client
        .send_message(send_params("dpop-1", "first"))
        .await
        .expect("first DPoP call must succeed");
    assert!(matches!(r1, SendMessageResponse::Task(_)));

    let r2 = dpop_client
        .send_message(send_params("dpop-2", "second"))
        .await
        .expect("second DPoP call with fresh jti must succeed");
    assert!(matches!(r2, SendMessageResponse::Task(_)));

    // 2. Plain BearerAuthInterceptor presenting the same DPoP-bound token MUST be rejected (401)!
    let bearer_only_client = ClientBuilder::new(&url)
        .with_interceptor(BearerAuthInterceptor::new(token_provider))
        .build()
        .unwrap();
    let err = bearer_only_client
        .send_message(send_params("dpop-bearer-fail", "should fail"))
        .await
        .expect_err("Bearer without DPoP proof must fail");
    assert!(matches!(
        err,
        ClientError::UnexpectedStatus { status: 401, .. }
    ));

    server.abort();
}

#[tokio::test]
async fn private_key_jwt_rfc7523_and_projected_workload_token_provider() {
    // Live mock IdP verifying RFC 7523 `client_assertion` JWTs for both
    // client_credentials and RFC 8693 token exchange!
    let client_key = SigningKey::generate_es384().unwrap();
    let client_jws: Arc<dyn JwsSigner> =
        Arc::new(LocalJwsSigner::new("cli-k1", client_key).unwrap());
    let client_jwks = Arc::new(
        Jwks::from_json(
            &serde_json::to_vec(&serde_json::json!({ "keys": [client_jws.public_jwk().unwrap()] }))
                .unwrap(),
        )
        .unwrap(),
    );
    let seen_jtis = Arc::new(Mutex::new(HashSet::<String>::new()));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token_url = format!("http://{addr}/oauth/token");
    let expected_aud = token_url.clone();

    let jwks_srv = Arc::clone(&client_jwks);
    let jtis_srv = Arc::clone(&seen_jtis);
    let srv = tokio::spawn(async move {
        let validator = JwtValidator::new()
            .with_issuer("my-agent-client")
            .with_audience(expected_aud);
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let jwks = Arc::clone(&jwks_srv);
            let jtis = Arc::clone(&jtis_srv);
            let validator = validator.clone();
            tokio::spawn(async move {
                let svc = service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                    let jwks = Arc::clone(&jwks);
                    let jtis = Arc::clone(&jtis);
                    let validator = validator.clone();
                    async move {
                        // Must NOT send Basic Authorization header when using private_key_jwt.
                        assert!(
                            req.headers().get("authorization").is_none(),
                            "private_key_jwt must omit Authorization: Basic"
                        );
                        let body = req.into_body().collect().await.unwrap().to_bytes();
                        let form: HashMap<String, String> =
                            url_form_decode(std::str::from_utf8(&body).unwrap());
                        assert!(!form.contains_key("client_secret"));
                        assert_eq!(
                            form.get("client_assertion_type").map(String::as_str),
                            Some(JWT_BEARER_CLIENT_ASSERTION_TYPE)
                        );
                        let assertion = form.get("client_assertion").expect("client_assertion");
                        // Verify assertion signature & claims using our server JwtAuthInterceptor!
                        let ctx = a2a_protocol_sdk::server::CallContext::new("Token")
                            .with_http_header("authorization", format!("Bearer {assertion}"));
                        let interceptor = JwtAuthInterceptor::new(validator, (*jwks).clone());
                        a2a_protocol_sdk::server::ServerInterceptor::before(&interceptor, &ctx)
                            .await
                            .expect("client_assertion signature & claims must verify");
                        let claims = ctx.principal_claims().unwrap();
                        assert_eq!(claims.sub.as_deref(), Some("my-agent-client"));
                        let jti = claims.claim_str("jti").expect("jti claim").to_owned();
                        assert!(jtis.lock().unwrap().insert(jti), "jti must be unique");

                        let resp_json = if form.get("grant_type").map(String::as_str)
                            == Some("client_credentials")
                        {
                            r#"{"access_token":"jwt-cc-token","token_type":"Bearer","expires_in":300}"#
                        } else {
                            r#"{"access_token":"jwt-obo-token","issued_token_type":"urn:ietf:params:oauth:token-type:access_token","token_type":"Bearer","expires_in":300}"#
                        };
                        Ok::<_, hyper::Error>(
                            hyper::Response::builder()
                                .status(200)
                                .header("content-type", "application/json")
                                .body(Full::new(Bytes::from(resp_json)))
                                .unwrap(),
                        )
                    }
                });
                let _ = hyper_util::server::conn::auto::Builder::new(
                    hyper_util::rt::TokioExecutor::new(),
                )
                .serve_connection(TokioIo::new(stream), svc)
                .await;
            });
        }
    });

    let assertion_signer =
        ClientAssertionSigner::new(client_jws, "my-agent-client", token_url.clone());

    // 1. OAuth2ClientCredentials with RFC 7523 private_key_jwt.
    let cc = OAuth2ClientCredentials::with_private_key_jwt(&token_url, assertion_signer.clone());
    let tok = cc.access_token(&AuthContext::new()).await.unwrap();
    assert_eq!(tok, "jwt-cc-token");

    // 2. TokenExchange (RFC 8693) with RFC 7523 private_key_jwt.
    let ex = TokenExchange::with_private_key_jwt(&token_url, assertion_signer);
    let exchanged = ex
        .exchange(&ExchangeRequest::new("user-sub-token").with_audience("https://worker.example"))
        .await
        .unwrap();
    assert_eq!(&*exchanged.access_token, "jwt-obo-token");
    assert_eq!(seen_jtis.lock().unwrap().len(), 2);

    srv.abort();

    // 3. ProjectedFileTokenProvider + WorkloadIdentityTokenProvider file rotation.
    let path = std::env::temp_dir().join(format!("a2a-workload-token-{}.txt", std::process::id()));
    tokio::fs::write(&path, "k8s-projected-v1\n").await.unwrap();
    let wl = WorkloadIdentityTokenProvider::new(
        Arc::new(ProjectedFileTokenProvider::new(&path)),
        WorkloadIdentityRequest::new().with_audience("https://agent.example"),
    );
    let t1 = wl.access_token(&AuthContext::new()).await.unwrap();
    assert_eq!(t1, "k8s-projected-v1");
    // Rotate token file and invalidate cached token (simulating 401 rotation).
    tokio::fs::write(&path, "k8s-projected-v2\n").await.unwrap();
    wl.invalidate(&t1);
    let t2 = wl.access_token(&AuthContext::new()).await.unwrap();
    assert_eq!(t2, "k8s-projected-v2");
    let _ = tokio::fs::remove_file(&path).await;
}

fn url_form_decode(raw: &str) -> HashMap<String, String> {
    raw.split('&')
        .filter(|pair| !pair.is_empty())
        .filter_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            Some((pct_decode(k), pct_decode(v)))
        })
        .collect()
}

fn pct_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
                    && let Ok(val) = u8::from_str_radix(hex, 16)
                {
                    out.push(val);
                    i += 3;
                    continue;
                }
                out.push(bytes[i]);
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[tokio::test]
async fn auth_required_handler_step_up_and_round_cap() {
    struct StepUpExecutor;
    impl AgentExecutor for StepUpExecutor {
        fn execute<'a>(
            &'a self,
            ctx: &'a a2a_protocol_sdk::server::RequestContext,
            queue: &'a dyn a2a_protocol_sdk::server::EventQueueWriter,
        ) -> Pin<Box<dyn Future<Output = a2a_protocol_sdk::types::A2aResult<()>> + Send + 'a>>
        {
            Box::pin(async move {
                let emitter = EventEmitter::new(ctx, queue);
                let text = ctx.message.text().unwrap_or("");
                if text == "step-up-consented" {
                    emitter.complete_with_text("step-up-succeeded").await?;
                } else {
                    emitter
                        .auth_required("Please consent for step-up access")
                        .await?;
                }
                Ok(())
            })
        }
    }

    let handler = Arc::new(
        RequestHandlerBuilder::new(StepUpExecutor)
            .with_agent_card(bearer_card("http://127.0.0.1"))
            .with_interceptor(BearerTokenAuthInterceptor::new([
                "initial-tok",
                "step-up-tok",
            ]))
            .share_tasks_across_callers()
            .build()
            .unwrap(),
    );
    let (url, server) = spawn_jsonrpc_server(handler).await;

    struct ConsentHandler {
        rounds: AtomicUsize,
        always_fail: bool,
    }
    impl AuthRequiredHandler for ConsentHandler {
        fn on_auth_required<'a>(
            &'a self,
            task: &'a Task,
        ) -> Pin<Box<dyn Future<Output = ClientResult<AuthRequiredDecision>> + Send + 'a>> {
            Box::pin(async move {
                self.rounds.fetch_add(1, Ordering::SeqCst);
                let mut msg = Message::new(
                    MessageId::new(format!("resume-{}", self.rounds.load(Ordering::SeqCst))),
                    MessageRole::User,
                    vec![Part::text(if self.always_fail {
                        "still-unconsented"
                    } else {
                        "step-up-consented"
                    })],
                );
                msg.task_id = Some(task.id.clone());
                msg.context_id = Some(task.context_id.clone());
                Ok(AuthRequiredDecision::continue_with(
                    MessageSendParams::new(msg),
                    Some(CallOptions::new().with_bearer_token("step-up-tok")),
                ))
            })
        }
    }

    // 1. Successful interactive step-up resumption.
    let consent = Arc::new(ConsentHandler {
        rounds: AtomicUsize::new(0),
        always_fail: false,
    });
    let client = ClientBuilder::new(&url)
        .with_interceptor(BearerAuthInterceptor::new(Arc::new(
            a2a_protocol_sdk::client::StaticTokenProvider::new("initial-tok"),
        )))
        .with_auth_required_handler(Arc::clone(&consent) as Arc<dyn AuthRequiredHandler>)
        .build()
        .unwrap();

    let resp = client
        .send_message(send_params("start-1", "do sensitive op"))
        .await
        .unwrap();
    let SendMessageResponse::Task(task) = resp else {
        panic!("expected task");
    };
    assert_eq!(task.status.state, TaskState::Completed);
    assert_eq!(consent.rounds.load(Ordering::SeqCst), 1);

    // 2. Round cap stops infinite AuthRequired loops cleanly.
    let looping = Arc::new(ConsentHandler {
        rounds: AtomicUsize::new(0),
        always_fail: true,
    });
    let capped_client = ClientBuilder::new(&url)
        .with_interceptor(BearerAuthInterceptor::new(Arc::new(
            a2a_protocol_sdk::client::StaticTokenProvider::new("initial-tok"),
        )))
        .with_auth_required_handler(Arc::clone(&looping) as Arc<dyn AuthRequiredHandler>)
        .with_max_auth_required_rounds(2)
        .build()
        .unwrap();

    let resp = capped_client
        .send_message(send_params("start-2", "loop"))
        .await
        .unwrap();
    let SendMessageResponse::Task(task) = resp else {
        panic!("expected task");
    };
    assert_eq!(task.status.state, TaskState::AuthRequired);
    assert_eq!(looping.rounds.load(Ordering::SeqCst), 2);

    server.abort();
}

#[tokio::test]
async fn standard_webhooks_sha256_cnsa20_sha384_replay_dedup_and_distributed_store() {
    // 1. Live HttpPushSender -> live HTTP receiver testing Standard Webhooks
    //    HMAC-SHA256, CNSA 2.0 HMAC-SHA384, and Dual signing + verification!
    let secret_v1 = b"super-secret-webhook-key-at-least-48-bytes-long-0123456789".to_vec();
    let secret_v2 = b"rotated-secret-webhook-key-at-least-48-bytes-long-9876543210".to_vec();
    let tok = new_notification_token();

    let mut config = TaskPushNotificationConfig::new("task-wh-1", "http://127.0.0.1");
    config.id = Some("cfg-1".to_owned());
    config.token = Some(tok.clone());

    let captured_req = Arc::new(Mutex::new(None::<(hyper::HeaderMap, Vec<u8>)>));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    config.url = format!("http://{addr}/hook");

    let cap_srv = Arc::clone(&captured_req);
    let srv = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let cap = Arc::clone(&cap_srv);
            tokio::spawn(async move {
                let svc = service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                    let cap = Arc::clone(&cap);
                    async move {
                        let headers = req.headers().clone();
                        let body = req.into_body().collect().await.unwrap().to_bytes().to_vec();
                        *cap.lock().unwrap() = Some((headers, body));
                        Ok::<_, hyper::Error>(
                            hyper::Response::builder()
                                .status(200)
                                .body(Full::new(Bytes::new()))
                                .unwrap(),
                        )
                    }
                });
                let _ = hyper_util::server::conn::auto::Builder::new(
                    hyper_util::rt::TokioExecutor::new(),
                )
                .serve_connection(TokioIo::new(stream), svc)
                .await;
            });
        }
    });

    let event = StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
        TaskId::new("task-wh-1"),
        ContextId::new("ctx-wh-1"),
        TaskStatus::new(TaskState::Working),
    ));

    // Dual-signed delivery (both v1 HMAC-SHA256 and v1-sha384 CNSA 2.0 HMAC-SHA384).
    let sender = HttpPushSender::new()
        .allow_http()
        .allow_private_urls()
        .with_webhook_signing(
            WebhookSigningConfig::new(secret_v1.clone())
                .with_algorithm(WebhookSigningAlg::DualSha256AndSha384),
        );
    sender.send(&config.url, &event, &config).await.unwrap();
    let (headers, body) = captured_req.lock().unwrap().take().unwrap();
    assert!(headers.get(WEBHOOK_ID_HEADER).is_some());
    assert!(headers.get(WEBHOOK_TIMESTAMP_HEADER).is_some());
    assert!(headers.get(WEBHOOK_SIGNATURE_HEADER).is_some());

    // Accepted by SHA-256 receiver AND by CNSA 2.0 SHA-384 receiver!
    let recv_256 = WebhookReceiver::new()
        .with_signature_verification(WebhookSignaturePolicy::HmacSha256, secret_v1.clone())
        .require_delivery_id();
    recv_256.register(&config).unwrap();
    assert!(matches!(
        recv_256.receive(&headers, &body),
        WebhookOutcome::Accepted { .. }
    ));

    let recv_384 = WebhookReceiver::new()
        .with_signature_verification(WebhookSignaturePolicy::HmacSha384, secret_v2)
        .with_additional_signing_secret(secret_v1.clone())
        .require_delivery_id();
    recv_384.register(&config).unwrap();
    assert!(matches!(
        recv_384.receive(&headers, &body),
        WebhookOutcome::Accepted { .. }
    ));

    // Tampered body MUST fail with 401 InvalidSignature.
    let mut tampered_body = body.clone();
    tampered_body.push(b' ');
    assert!(matches!(
        recv_384.receive(&headers, &tampered_body),
        WebhookOutcome::Rejected(WebhookRejection::InvalidSignature)
    ));

    // SHA-256-only delivery MUST be rejected by CNSA 2.0 HMAC-SHA384 receiver!
    let sha256_sender = HttpPushSender::new()
        .allow_http()
        .allow_private_urls()
        .with_webhook_signing(WebhookSigningConfig::new(secret_v1.clone()));
    sha256_sender
        .send(&config.url, &event, &config)
        .await
        .unwrap();
    let (h256, b256) = captured_req.lock().unwrap().take().unwrap();
    assert!(matches!(
        recv_384.receive(&h256, &b256),
        WebhookOutcome::Rejected(WebhookRejection::InvalidSignature)
    ));

    // Stale timestamp outside replay window MUST fail with 401 StaleTimestamp.
    let old_ts = i64::try_from(now_secs()).unwrap() - 600;
    let mut stale_hdrs = h256.clone();
    let stale_id = "deliv-stale-1";
    stale_hdrs.insert("a2a-delivery-id", stale_id.parse().unwrap());
    stale_hdrs.insert(WEBHOOK_ID_HEADER, stale_id.parse().unwrap());
    stale_hdrs.insert(
        WEBHOOK_TIMESTAMP_HEADER,
        old_ts.to_string().parse().unwrap(),
    );
    stale_hdrs.insert(
        WEBHOOK_SIGNATURE_HEADER,
        sign_standard_webhook_v1(&secret_v1, stale_id, old_ts, &b256)
            .parse()
            .unwrap(),
    );
    assert!(matches!(
        recv_256.receive(&stale_hdrs, &b256),
        WebhookOutcome::Rejected(WebhookRejection::StaleTimestamp)
    ));

    // Mismatched `A2A-Delivery-Id` vs `webhook-id` MUST fail with 400 MissingDeliveryId.
    let mut mismatch_hdrs = h256.clone();
    mismatch_hdrs.insert("a2a-delivery-id", "different-id".parse().unwrap());
    assert!(matches!(
        recv_256.receive(&mismatch_hdrs, &b256),
        WebhookOutcome::Rejected(WebhookRejection::MissingDeliveryId)
    ));

    // Dedup by A2A-Delivery-Id: SAME delivery id + DIFFERENT JSON whitespace bytes = Duplicate!
    let now_i64 = i64::try_from(now_secs()).unwrap();
    let body_variant_1 = serde_json::to_vec(&event).unwrap();
    let body_variant_2 = serde_json::to_vec_pretty(&event).unwrap();
    assert_ne!(body_variant_1, body_variant_2);

    let make_signed_headers = |deliv_id: &str, body_bytes: &[u8]| {
        let mut h = hyper::HeaderMap::new();
        h.insert("a2a-notification-token", tok.parse().unwrap());
        h.insert("a2a-delivery-id", deliv_id.parse().unwrap());
        h.insert(WEBHOOK_ID_HEADER, deliv_id.parse().unwrap());
        h.insert(
            WEBHOOK_TIMESTAMP_HEADER,
            now_i64.to_string().parse().unwrap(),
        );
        h.insert(
            WEBHOOK_SIGNATURE_HEADER,
            sign_standard_webhook_sha384(&secret_v1, deliv_id, now_i64, body_bytes)
                .parse()
                .unwrap(),
        );
        h
    };
    let h_v1 = make_signed_headers("deliv-dedup-42", &body_variant_1);
    let h_v2 = make_signed_headers("deliv-dedup-42", &body_variant_2);
    assert!(matches!(
        recv_384.receive(&h_v1, &body_variant_1),
        WebhookOutcome::Accepted { .. }
    ));
    assert!(matches!(
        recv_384.receive(&h_v2, &body_variant_2),
        WebhookOutcome::Duplicate { .. }
    ));

    // Missing delivery id with `require_delivery_id()` rejected with 400.
    let recv_req_id = WebhookReceiver::new().require_delivery_id();
    recv_req_id.register(&config).unwrap();
    let mut no_id_hdrs = hyper::HeaderMap::new();
    no_id_hdrs.insert("a2a-notification-token", tok.parse().unwrap());
    assert!(matches!(
        recv_req_id.receive(&no_id_hdrs, &body_variant_1),
        WebhookOutcome::Rejected(WebhookRejection::MissingDeliveryId)
    ));

    // 2. Multi-replica distributed WebhookRegistrationStore (Replica A + Replica B).
    #[derive(Default)]
    struct SharedMockStore {
        regs: Mutex<HashMap<Vec<u8>, StoredWebhookRegistration>>,
        seen: Mutex<HashSet<Vec<u8>>>,
    }
    impl WebhookRegistrationStore for SharedMockStore {
        fn put<'a>(
            &'a self,
            token_digest: &'a [u8],
            registration: StoredWebhookRegistration,
        ) -> Pin<Box<dyn Future<Output = Result<(), WebhookError>> + Send + 'a>> {
            Box::pin(async move {
                self.regs
                    .lock()
                    .unwrap()
                    .insert(token_digest.to_vec(), registration);
                Ok(())
            })
        }

        fn get_by_token_digest<'a>(
            &'a self,
            token_digest: &'a [u8],
        ) -> Pin<
            Box<dyn Future<Output = Result<Option<StoredWebhookRegistration>, String>> + Send + 'a>,
        > {
            Box::pin(async move { Ok(self.regs.lock().unwrap().get(token_digest).cloned()) })
        }

        fn delete<'a>(
            &'a self,
            task_id: &'a str,
            config_id: Option<&'a str>,
        ) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send + 'a>> {
            Box::pin(async move {
                let mut map = self.regs.lock().unwrap();
                let before = map.len();
                map.retain(|_, r| !(r.task_id == task_id && r.config_id.as_deref() == config_id));
                Ok(map.len() < before)
            })
        }

        fn record_delivery<'a>(
            &'a self,
            dedup_key: &'a [u8],
            _ttl: Duration,
        ) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send + 'a>> {
            Box::pin(async move {
                let inserted = self.seen.lock().unwrap().insert(dedup_key.to_vec());
                Ok(!inserted)
            })
        }
    }

    let shared_store: Arc<dyn WebhookRegistrationStore> = Arc::new(SharedMockStore::default());
    let replica_a = WebhookReceiver::new()
        .with_signature_verification(WebhookSignaturePolicy::HmacSha384, secret_v1.clone())
        .with_store(Arc::clone(&shared_store));
    let replica_b = WebhookReceiver::new()
        .with_signature_verification(WebhookSignaturePolicy::HmacSha384, secret_v1.clone())
        .with_store(Arc::clone(&shared_store));

    // Register on Replica A, receive first attempt on Replica A, retry arrives at Replica B!
    replica_a.register_async(&config).await.unwrap();
    let dist_hdrs = make_signed_headers("deliv-dist-99", &body_variant_1);
    assert!(matches!(
        replica_a.receive_async(&dist_hdrs, &body_variant_1).await,
        WebhookOutcome::Accepted { .. }
    ));
    assert!(matches!(
        replica_b.receive_async(&dist_hdrs, &body_variant_1).await,
        WebhookOutcome::Duplicate { .. }
    ));
    assert!(
        replica_b
            .unregister_async("task-wh-1", Some("cfg-1"))
            .await
            .unwrap()
    );
    assert!(matches!(
        replica_a.receive_async(&dist_hdrs, &body_variant_1).await,
        WebhookOutcome::Rejected(WebhookRejection::UnknownToken)
    ));

    srv.abort();
}
