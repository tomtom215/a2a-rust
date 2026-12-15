// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! This SDK's client, refused by this SDK's server, discards the refused
//! token and recovers on the next call — over every binding (audit N36).
//!
//! The client's `BearerAuthInterceptor` tells its `TokenProvider` to drop a
//! token when the agent answers `401` (gRPC `UNAUTHENTICATED` maps to it).
//! The server answered every refused credential `400` / `INVALID_ARGUMENT`,
//! so a revoked or rotated token was sent again on every call until the
//! provider's own cache expired, each call failing as a malformed request.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use a2a_protocol_client::error::{ClientError, ClientResult};
use a2a_protocol_client::token_provider::{BearerAuthInterceptor, TokenProvider};
use a2a_protocol_client::{A2aClient, ClientBuilder};
use a2a_protocol_server::dispatch::{JsonRpcDispatcher, RestDispatcher};
use a2a_protocol_server::serve::Server;
use a2a_protocol_server::{BearerTokenAuthInterceptor, RequestHandler, RequestHandlerBuilder};
use a2a_protocol_types::error::ErrorCode;
use a2a_protocol_types::params::TaskQueryParams;

struct Exec;
a2a_protocol_server::agent_executor!(Exec, |_ctx, _q| async { Ok(()) });

/// Serves `stale` until told to drop it, then `fresh`.
#[derive(Default)]
struct RotatingProvider {
    invalidated: Mutex<Vec<String>>,
}

impl TokenProvider for RotatingProvider {
    fn access_token<'a>(
        &'a self,
        _ctx: &'a a2a_protocol_client::AuthContext,
    ) -> Pin<Box<dyn Future<Output = ClientResult<String>> + Send + 'a>> {
        let stale = self.invalidated.lock().unwrap().is_empty();
        Box::pin(async move { Ok(if stale { "stale" } else { "fresh" }.to_owned()) })
    }

    fn invalidate(&self, token: &str) {
        self.invalidated.lock().unwrap().push(token.to_owned());
    }
}

fn handler() -> Arc<RequestHandler> {
    Arc::new(
        RequestHandlerBuilder::new(Exec)
            .without_agent_card()
            .with_interceptor(BearerTokenAuthInterceptor::new(["fresh"]))
            .build()
            .expect("handler"),
    )
}

/// The first call is refused and drops the stale token; the second reaches
/// the handler, which answers the task it does not have as not found.
async fn recovers(client: &A2aClient, provider: &RotatingProvider) {
    let first = client.get_task(TaskQueryParams::new("nope")).await;
    assert!(
        matches!(
            first,
            Err(ClientError::UnexpectedStatus { status: 401, .. })
        ),
        "the refusal is a 401: {first:?}"
    );
    assert_eq!(*provider.invalidated.lock().unwrap(), ["stale"]);

    let second = client.get_task(TaskQueryParams::new("nope")).await;
    match second {
        Err(ClientError::Protocol(e)) => assert_eq!(e.code, ErrorCode::TaskNotFound),
        other => panic!("the fresh token reaches the handler: {other:?}"),
    }
}

fn client(url: &str, binding: &str, provider: &Arc<RotatingProvider>) -> A2aClient {
    ClientBuilder::new(url)
        .with_protocol_binding(binding)
        .with_interceptor(BearerAuthInterceptor::new(
            Arc::clone(provider) as Arc<dyn TokenProvider>
        ))
        .build()
        .expect("client")
}

#[tokio::test]
async fn a_refused_token_is_dropped_over_json_rpc() {
    let addr = {
        let bound = Server::bind("127.0.0.1:0").await.unwrap();
        let addr = bound.local_addr().unwrap();
        tokio::spawn(
            bound.serve_with_shutdown(JsonRpcDispatcher::new(handler()), std::future::pending()),
        );
        addr
    };
    let provider = Arc::new(RotatingProvider::default());
    recovers(
        &client(&format!("http://{addr}"), "JSONRPC", &provider),
        &provider,
    )
    .await;
}

#[tokio::test]
async fn a_refused_token_is_dropped_over_http_json() {
    let addr = {
        let bound = Server::bind("127.0.0.1:0").await.unwrap();
        let addr = bound.local_addr().unwrap();
        tokio::spawn(
            bound.serve_with_shutdown(RestDispatcher::new(handler()), std::future::pending()),
        );
        addr
    };
    let provider = Arc::new(RotatingProvider::default());
    recovers(
        &client(&format!("http://{addr}"), "HTTP+JSON", &provider),
        &provider,
    )
    .await;
}

#[cfg(feature = "grpc")]
#[tokio::test]
async fn a_refused_token_is_dropped_over_grpc() {
    use a2a_protocol_client::transport::grpc::GrpcTransport;
    use a2a_protocol_server::dispatch::grpc::{GrpcConfig, GrpcDispatcher};

    let addr = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(
            GrpcDispatcher::new(handler(), GrpcConfig::default())
                .serve_with_shutdown(listener, std::future::pending()),
        );
        addr
    };
    let url = format!("http://{addr}");
    let provider = Arc::new(RotatingProvider::default());
    let client = ClientBuilder::new(&url)
        .with_custom_transport(GrpcTransport::connect(&url).await.expect("connect"))
        .with_interceptor(BearerAuthInterceptor::new(
            Arc::clone(&provider) as Arc<dyn TokenProvider>
        ))
        .build()
        .expect("client");
    recovers(&client, &provider).await;
}

/// Over WebSocket the credential rides the upgrade: a stale token is rejected
/// with `401` before `101` (`AUD-P1-36`), and if a previously-valid token
/// expires mid-connection, the refusal arrives in the body (binding spec §6)
/// as `401` on unary calls and streams alike and drops the refused token.
#[cfg(feature = "websocket")]
#[tokio::test]
async fn a_refused_token_is_a_401_over_websocket() {
    use std::sync::atomic::{AtomicBool, Ordering};

    use a2a_protocol_client::transport::websocket::{WebSocketTransport, WebSocketTransportConfig};
    use a2a_protocol_server::dispatch::websocket::WebSocketDispatcher;
    use a2a_protocol_server::{CallContext, RequestHandlerBuilder, ServerInterceptor};
    use a2a_protocol_types::error::{A2aError, A2aResult};
    use a2a_protocol_types::message::Message;
    use a2a_protocol_types::params::MessageSendParams;

    // Part 1: stale token rejected before 101 with 401 (AUD-P1-36).
    let strict_addr = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(
            Arc::new(WebSocketDispatcher::new(handler()))
                .serve_with_shutdown(listener, std::future::pending()),
        );
        addr
    };
    let stale_err = WebSocketTransport::connect_with_config(
        format!("ws://{strict_addr}"),
        WebSocketTransportConfig::default()
            .with_extra_headers([("authorization".to_owned(), "Bearer stale".to_owned())].into()),
    )
    .await
    .expect_err("stale token must be refused before 101");
    assert!(
        matches!(stale_err, ClientError::UnexpectedStatus { status: 401, .. }),
        "expected 401 at upgrade, got {stale_err:?}"
    );

    // Part 2: token valid at upgrade then revoked mid-connection -> in-band
    // 401 on unary and streaming calls drops the stale token in TokenProvider.
    struct RevocableAuth(Arc<AtomicBool>);
    impl ServerInterceptor for RevocableAuth {
        fn before<'a>(
            &'a self,
            ctx: &'a CallContext,
        ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
            let auth = ctx.http_headers().get("authorization").cloned();
            let active = self.0.load(Ordering::SeqCst);
            Box::pin(async move {
                if auth.as_deref() == Some("Bearer fresh")
                    || (active && auth.as_deref() == Some("Bearer stale"))
                {
                    Ok(())
                } else {
                    Err(A2aError::unauthenticated(
                        "authentication required",
                        "Bearer realm=\"a2a\"",
                    ))
                }
            })
        }
        fn after<'a>(
            &'a self,
            _ctx: &'a CallContext,
        ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
            Box::pin(async { Ok(()) })
        }
    }

    let stale_active = Arc::new(AtomicBool::new(true));
    let revocable_handler = Arc::new(
        RequestHandlerBuilder::new(Exec)
            .without_agent_card()
            .with_interceptor(RevocableAuth(Arc::clone(&stale_active)))
            .build()
            .expect("handler"),
    );
    let addr = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(
            Arc::new(WebSocketDispatcher::new(revocable_handler))
                .serve_with_shutdown(listener, std::future::pending()),
        );
        addr
    };
    let url = format!("ws://{addr}");
    let provider = Arc::new(RotatingProvider::default());
    let connect = |token: &str| {
        let headers = [("authorization".to_owned(), format!("Bearer {token}"))].into();
        let (url, provider) = (url.clone(), Arc::clone(&provider));
        async move {
            let transport = WebSocketTransport::connect_with_config(
                &url,
                WebSocketTransportConfig::default().with_extra_headers(headers),
            )
            .await
            .expect("connect");
            ClientBuilder::new(&url)
                .with_custom_transport(transport)
                .with_interceptor(BearerAuthInterceptor::new(
                    provider as Arc<dyn TokenProvider>,
                ))
                .build()
                .expect("client")
        }
    };

    let stale = connect("stale").await;
    stale_active.store(false, Ordering::SeqCst);
    let first = stale.get_task(TaskQueryParams::new("nope")).await;
    assert!(
        matches!(
            first,
            Err(ClientError::UnexpectedStatus { status: 401, .. })
        ),
        "the refusal is a 401: {first:?}"
    );
    assert_eq!(*provider.invalidated.lock().unwrap(), ["stale"]);
    let mut stream = stale
        .stream_message(MessageSendParams::new(Message::user_text("m-1", "hi")))
        .await
        .expect("the stream opens; its first frame is the refusal");
    let refused = stream.next().await;
    assert!(
        matches!(
            refused,
            Some(Err(ClientError::UnexpectedStatus { status: 401, .. }))
        ),
        "a stream's refusal is a 401 too: {refused:?}"
    );

    let fresh = connect("fresh").await;
    match fresh.get_task(TaskQueryParams::new("nope")).await {
        Err(ClientError::Protocol(e)) => assert_eq!(e.code, ErrorCode::TaskNotFound),
        other => panic!("the fresh token reaches the handler: {other:?}"),
    }
}
