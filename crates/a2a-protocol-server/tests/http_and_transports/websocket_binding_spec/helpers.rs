// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Shared test helpers for `websocket_binding_spec.rs`.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use a2a_protocol_server::builder::RequestHandlerBuilder;
use a2a_protocol_server::dispatch::WebSocketDispatcher;
use a2a_protocol_server::interceptor::ServerInterceptor;
use a2a_protocol_server::{CallContext, EventEmitter, agent_executor};
use a2a_protocol_types::TaskState;
use a2a_protocol_types::error::{A2aError, A2aResult};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;

pub(super) struct Done;
agent_executor!(Done, |ctx, queue| async {
    EventEmitter::new(ctx, queue)
        .status(TaskState::Completed)
        .await
});

pub(super) type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

pub(super) async fn server() -> std::net::SocketAddr {
    serve(RequestHandlerBuilder::new(Done).without_agent_card()).await
}

pub(super) async fn serve(builder: RequestHandlerBuilder) -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(
        Arc::new(WebSocketDispatcher::new(Arc::new(builder.build().unwrap())))
            .serve_with_shutdown(listener, std::future::pending()),
    );
    addr
}

pub(super) async fn connect(
    url: &str,
    version_header: bool,
) -> Result<Ws, tokio_tungstenite::tungstenite::Error> {
    let mut req = url.into_client_request().unwrap();
    if version_header {
        req.headers_mut()
            .insert("a2a-version", "1.0".parse().unwrap());
    }
    tokio_tungstenite::connect_async(req)
        .await
        .map(|(ws, _)| ws)
}

pub(super) async fn next_json(ws: &mut Ws) -> Value {
    loop {
        if let WsMessage::Text(t) = ws.next().await.unwrap().unwrap() {
            return serde_json::from_str(&t).unwrap();
        }
    }
}

pub(super) async fn call(ws: &mut Ws, frame: Value) -> Value {
    ws.send(WsMessage::Text(frame.to_string().into()))
        .await
        .unwrap();
    next_json(ws).await
}

/// Refuses every RPC call (after the upgrade is admitted) as a known caller
/// without the permission.
pub(super) struct Forbid;
impl ServerInterceptor for Forbid {
    fn before<'a>(
        &'a self,
        ctx: &'a CallContext,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        let is_upgrade = ctx.method() == "WebSocketUpgrade";
        Box::pin(async move {
            if is_upgrade {
                return Ok(());
            }
            let mut refused = A2aError::permission_denied("not allowed");
            refused.data = Some(json!({
                "@type": "type.googleapis.com/google.rpc.Help",
                "links": [{"description": "request access", "url": "https://example.com/access"}]
            }));
            Err(refused)
        })
    }
    fn after<'a>(
        &'a self,
        _ctx: &'a CallContext,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }
}

/// Admits `"Bearer expiring"` while `active` is true, and `"Bearer good"`
/// unconditionally — modeling mid-connection token expiry/revocation.
pub(super) struct RevocableBearer {
    pub(super) active: Arc<AtomicBool>,
}

impl ServerInterceptor for RevocableBearer {
    fn before<'a>(
        &'a self,
        ctx: &'a CallContext,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        let auth = ctx.http_headers().get("authorization").cloned();
        let active = self.active.load(Ordering::SeqCst);
        Box::pin(async move {
            if auth.as_deref() == Some("Bearer good")
                || (active && auth.as_deref() == Some("Bearer expiring"))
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

/// The refusal detail of an error frame, if it has one.
pub(super) fn refusal(frame: &Value) -> Option<&Value> {
    frame["error"]["data"].as_array()?.iter().find(|d| {
        d["@type"] == "type.googleapis.com/google.rpc.ErrorInfo" && d["domain"] == "a2a-rust.com"
    })
}

/// Records the service parameters each call carried.
pub(super) struct SeenHeaders(
    pub(super) Arc<std::sync::Mutex<Vec<std::collections::HashMap<String, String>>>>,
);

impl ServerInterceptor for SeenHeaders {
    fn before<'a>(
        &'a self,
        ctx: &'a CallContext,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        self.0.lock().unwrap().push(ctx.http_headers().clone());
        Box::pin(async { Ok(()) })
    }

    fn after<'a>(
        &'a self,
        _ctx: &'a CallContext,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }
}
