// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Lightweight multi-agent HTTP router seam (`/agents/{id}/...`).
//!
//! [`AgentRouter`] resolves an `{agent_id}` path segment to a
//! [`RequestHandler`] so a single listener, TLS terminator, database pool, and
//! outbound HTTP client pool can host many A2A agents concurrently without
//! duplicating sockets or connection pools.
//!
//! [`MultiAgentDispatcher`] mounts any [`AgentRouter`] under a configurable
//! prefix (default `"/agents"`), rewrites the matched subpath to the target
//! agent's [`CombinedDispatcher`], and implements both [`Dispatcher`] and
//! [`tower_service::Service`].

use std::collections::HashMap;
use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock, Weak};
use std::task::{Context, Poll};

use bytes::Bytes;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt as _, Full};
use hyper::body::Incoming;

use super::{CombinedDispatcher, CorsConfig, DispatchConfig};
use crate::call_context::CallContext;
use crate::error::{ServerError, ServerResult};
use crate::handler::RequestHandler;
use crate::serve::{DispatchResponse, Dispatcher};

/// Default URL prefix mounted by [`MultiAgentDispatcher`].
pub const DEFAULT_AGENTS_PREFIX: &str = "/agents";

/// Maximum length of a single `{agent_id}` path segment.
pub const MAX_AGENT_ID_LEN: usize = 128;

/// Boxed future returned by [`AgentRouter`] methods.
pub type RouterFuture<'a, T> = Pin<Box<dyn Future<Output = ServerResult<T>> + Send + 'a>>;

/// Validates an `{agent_id}` segment before routing or registration.
///
/// Permits ASCII alphanumerics, `-`, `_`, and `.`, rejecting empty strings,
/// dot-segments (`.` / `..`), slashes, percent-escapes, whitespace, control
/// characters, and identifiers longer than [`MAX_AGENT_ID_LEN`].
#[must_use]
pub fn is_valid_agent_id(id: &str) -> bool {
    if id.is_empty() || id.len() > MAX_AGENT_ID_LEN || id == "." || id == ".." {
        return false;
    }
    id.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Pluggable multi-agent router resolving `/agents/{id}/...` onto a
/// [`RequestHandler`] sharing the host process's listener, pools, and locks.
pub trait AgentRouter: Send + Sync + 'static {
    /// Resolves `agent_id` for the incoming request.
    ///
    /// Returns `Ok(None)` when no agent is registered under `agent_id` (mapped
    /// to HTTP `404 Not Found`).
    fn resolve<'a>(
        &'a self,
        agent_id: &'a str,
        ctx: &'a CallContext,
    ) -> RouterFuture<'a, Option<Arc<RequestHandler>>>;

    /// Returns registered agent identifiers for optional discovery listing.
    ///
    /// Defaults to an empty list.
    fn agent_ids(&self) -> RouterFuture<'_, Vec<String>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

/// In-memory [`AgentRouter`] backed by a thread-safe map of validated
/// `{agent_id} -> Arc<RequestHandler>` routes.
#[derive(Clone, Default)]
pub struct StaticAgentRouter {
    routes: Arc<RwLock<HashMap<String, Arc<RequestHandler>>>>,
}

impl std::fmt::Debug for StaticAgentRouter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self
            .routes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        f.debug_struct("StaticAgentRouter")
            .field("agent_count", &count)
            .finish()
    }
}

impl StaticAgentRouter {
    /// Creates an empty [`StaticAgentRouter`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `handler` under `agent_id`.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::InvalidParams`] if `agent_id` fails
    /// [`is_valid_agent_id`].
    pub fn register(
        &self,
        agent_id: impl Into<String>,
        handler: Arc<RequestHandler>,
    ) -> ServerResult<Option<Arc<RequestHandler>>> {
        let id = agent_id.into();
        if !is_valid_agent_id(&id) {
            return Err(ServerError::InvalidParams(format!(
                "invalid agent_id {id:?}: must be 1..={MAX_AGENT_ID_LEN} ASCII [A-Za-z0-9._-] characters and not '.' or '..'"
            )));
        }
        Ok(self
            .routes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id, handler))
    }

    /// Builder-style helper registering `handler` under `agent_id`.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::InvalidParams`] if `agent_id` fails
    /// [`is_valid_agent_id`].
    pub fn with_agent(
        self,
        agent_id: impl Into<String>,
        handler: Arc<RequestHandler>,
    ) -> ServerResult<Self> {
        let _ = self.register(agent_id, handler)?;
        Ok(self)
    }

    /// Removes `agent_id` from the router, returning its previous handler if any.
    #[must_use]
    pub fn unregister(&self, agent_id: &str) -> Option<Arc<RequestHandler>> {
        self.routes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(agent_id)
    }
}

impl AgentRouter for StaticAgentRouter {
    fn resolve<'a>(
        &'a self,
        agent_id: &'a str,
        _ctx: &'a CallContext,
    ) -> RouterFuture<'a, Option<Arc<RequestHandler>>> {
        let found = self
            .routes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(agent_id)
            .cloned();
        Box::pin(async move { Ok(found) })
    }

    fn agent_ids(&self) -> RouterFuture<'_, Vec<String>> {
        let mut ids: Vec<String> = self
            .routes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .cloned()
            .collect();
        ids.sort();
        Box::pin(async move { Ok(ids) })
    }
}

/// Maximum number of per-handler [`CombinedDispatcher`] instances retained in
/// [`MultiAgentDispatcher`]'s cache before dead/excess entries are pruned.
const MAX_CACHED_DISPATCHERS: usize = 1024;

type DispatcherCache = Arc<RwLock<HashMap<usize, (Weak<RequestHandler>, CombinedDispatcher)>>>;

/// HTTP dispatcher mounting an [`AgentRouter`] at `{prefix}/{agent_id}/...`.
///
/// Each matched request is dispatched to a cached [`CombinedDispatcher`]
/// (JSON-RPC + HTTP+JSON REST + `/.well-known/agent-card.json`) for the
/// resolved [`RequestHandler`]. Both [`Dispatcher`] and
/// [`tower_service::Service`] are implemented so the router works directly with
/// [`Server`](crate::serve::Server) or inside a Tower/Axum stack.
#[derive(Clone)]
pub struct MultiAgentDispatcher {
    router: Arc<dyn AgentRouter>,
    prefix: String,
    config: DispatchConfig,
    cors: Option<CorsConfig>,
    directory_listing: bool,
    dispatchers: DispatcherCache,
}

impl std::fmt::Debug for MultiAgentDispatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MultiAgentDispatcher")
            .field("prefix", &self.prefix)
            .field("directory_listing", &self.directory_listing)
            .finish_non_exhaustive()
    }
}

impl MultiAgentDispatcher {
    /// Creates a multi-agent dispatcher mounted at [`DEFAULT_AGENTS_PREFIX`]
    /// (`"/agents"`), with directory listing disabled (fail closed).
    #[must_use]
    pub fn new(router: impl AgentRouter) -> Self {
        Self::from_arc(Arc::new(router))
    }

    /// Creates a multi-agent dispatcher from an existing `Arc<dyn AgentRouter>`.
    #[must_use]
    pub fn from_arc(router: Arc<dyn AgentRouter>) -> Self {
        Self {
            router,
            prefix: DEFAULT_AGENTS_PREFIX.to_owned(),
            config: DispatchConfig::default(),
            cors: None,
            directory_listing: false,
            dispatchers: Arc::default(),
        }
    }

    /// Overrides the mount prefix (default `"/agents"`).
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::InvalidParams`] if `prefix` does not start with
    /// `'/'`, equals `"/"`, contains empty or dot segments (`//`, `.`, `..`),
    /// percent-escapes, backslashes, query/fragment delimiters, whitespace, or
    /// ASCII control characters.
    pub fn with_prefix(mut self, prefix: impl Into<String>) -> ServerResult<Self> {
        let raw = prefix.into();
        let normalized = raw.trim_end_matches('/').to_owned();
        let has_bad_segment = normalized
            .strip_prefix('/')
            .is_none_or(|rest| rest.split('/').any(|seg| matches!(seg, "" | "." | "..")));
        if normalized.is_empty()
            || !normalized.starts_with('/')
            || has_bad_segment
            || normalized.contains(['?', '#', '%', '\\', ' ', '\t', '\r', '\n'])
            || normalized.bytes().any(|b| b.is_ascii_control())
        {
            return Err(ServerError::InvalidParams(format!(
                "multi-agent prefix {raw:?} must be a non-root absolute path such as \"/agents\""
            )));
        }
        self.prefix = normalized;
        Ok(self)
    }

    /// Sets the [`DispatchConfig`] applied to every routed agent dispatcher.
    #[must_use]
    pub fn with_config(mut self, config: DispatchConfig) -> Self {
        self.config = config;
        self.dispatchers = Arc::default();
        self
    }

    /// Applies `cors` to every routed agent dispatcher and to router-level
    /// responses (including directory listing and preflight requests).
    #[must_use]
    pub fn with_cors(mut self, cors: CorsConfig) -> Self {
        self.cors = Some(cors);
        self.dispatchers = Arc::default();
        self
    }

    /// Opts into serving `GET {prefix}` as a JSON list of registered agent IDs.
    ///
    /// Disabled (`false`) by default so agent identifiers are not enumerated
    /// without explicit operator intent.
    #[must_use]
    pub const fn with_directory_listing(mut self, enabled: bool) -> Self {
        self.directory_listing = enabled;
        self
    }

    fn apply_cors(
        &self,
        resp: &mut http::Response<BoxBody<Bytes, Infallible>>,
        request_origin: Option<&str>,
        is_preflight: bool,
    ) {
        if let Some(cors) = &self.cors {
            if is_preflight && resp.status() == hyper::StatusCode::NO_CONTENT {
                cors.apply_preflight_headers_for(resp, request_origin);
            } else {
                cors.apply_headers_for(resp, request_origin);
            }
        }
    }

    fn error_response(
        &self,
        status: hyper::StatusCode,
        message: &str,
        request_origin: Option<&str>,
    ) -> http::Response<BoxBody<Bytes, Infallible>> {
        let mut resp = json_error(status, message);
        self.apply_cors(&mut resp, request_origin, false);
        resp
    }

    fn dispatcher_for(&self, handler: &Arc<RequestHandler>) -> CombinedDispatcher {
        let key = Arc::as_ptr(handler) as usize;
        if let Some(cached) = self
            .dispatchers
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&key)
            .and_then(|(weak, dispatcher)| {
                weak.upgrade()
                    .filter(|existing| Arc::ptr_eq(existing, handler))
                    .map(|_| dispatcher.clone())
            })
        {
            return cached;
        }

        let mut cfg = self.config.clone();
        cfg.base_path = None;
        let mut dispatcher = CombinedDispatcher::with_config(Arc::clone(handler), cfg);
        if let Some(cors) = &self.cors {
            dispatcher = dispatcher.with_cors(cors.clone());
        }

        let mut cache = self
            .dispatchers
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if cache.len() >= MAX_CACHED_DISPATCHERS {
            cache.retain(|_, (weak, _)| weak.strong_count() > 0);
            if cache.len() >= MAX_CACHED_DISPATCHERS {
                cache.clear();
            }
        }
        cache.insert(key, (Arc::downgrade(handler), dispatcher.clone()));
        dispatcher
    }

    fn rewrite_uri<B>(
        &self,
        req: &mut http::Request<B>,
        remainder: &str,
        request_origin: Option<&str>,
    ) -> Result<(), http::Response<BoxBody<Bytes, Infallible>>> {
        let new_path_and_query = match req.uri().query() {
            Some(q) => format!("{remainder}?{q}"),
            None => remainder.to_owned(),
        };
        let mut parts = req.uri().clone().into_parts();
        let Ok(pq) = new_path_and_query.parse::<http::uri::PathAndQuery>() else {
            return Err(self.error_response(
                hyper::StatusCode::BAD_REQUEST,
                "invalid rewritten request path",
                request_origin,
            ));
        };
        parts.path_and_query = Some(pq);
        let Ok(uri) = http::Uri::from_parts(parts) else {
            return Err(self.error_response(
                hyper::StatusCode::BAD_REQUEST,
                "invalid rewritten request URI",
                request_origin,
            ));
        };
        *req.uri_mut() = uri;
        Ok(())
    }

    /// Dispatches an HTTP request to the matched agent handler.
    pub async fn dispatch<B>(
        &self,
        mut req: http::Request<B>,
    ) -> http::Response<BoxBody<Bytes, Infallible>>
    where
        B: hyper::body::Body + Send + 'static,
        B::Data: bytes::Buf + Send,
        B::Error: Into<Box<dyn std::error::Error + Send + Sync>> + std::fmt::Display,
    {
        let request_origin = req
            .headers()
            .get(hyper::header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            .map(ToOwned::to_owned);
        let origin_ref = request_origin.as_deref();

        if let Some(query) = req.uri().query()
            && query.len() > self.config.max_query_string_length
        {
            return self.error_response(
                hyper::StatusCode::URI_TOO_LONG,
                &format!(
                    "query string too long: {} bytes exceeds {} byte limit",
                    query.len(),
                    self.config.max_query_string_length
                ),
                origin_ref,
            );
        }

        let path = req.uri().path().to_owned();
        if path == self.prefix || path == format!("{}/", self.prefix) {
            return self
                .dispatch_directory_route(req.method(), origin_ref)
                .await;
        }

        let Some(after_prefix) = path
            .strip_prefix(&self.prefix)
            .and_then(|s| s.strip_prefix('/'))
        else {
            return self.error_response(
                hyper::StatusCode::NOT_FOUND,
                "agent route not found",
                origin_ref,
            );
        };

        let (agent_id, remainder) = match after_prefix.find('/') {
            Some(idx) => (&after_prefix[..idx], &after_prefix[idx..]),
            None => (after_prefix, "/"),
        };

        if !is_valid_agent_id(agent_id) {
            return self.error_response(
                hyper::StatusCode::BAD_REQUEST,
                "invalid agent identifier",
                origin_ref,
            );
        }

        if remainder.starts_with("//") {
            return self.error_response(
                hyper::StatusCode::BAD_REQUEST,
                "invalid rewritten request path",
                origin_ref,
            );
        }

        if let Err(err) = super::check_forwarded_headers(req.headers()) {
            return self.error_response(hyper::StatusCode::BAD_REQUEST, &err.message, origin_ref);
        }

        let mut headers = super::header_fields(req.headers());
        super::record_peer_addr(&mut headers, super::peer_of(req.extensions()));
        super::record_peer_certificate(&mut headers, super::certificate_of(req.extensions()));
        let ctx = CallContext::new("RouteAgent").with_http_headers(headers);

        let handler = match self.router.resolve(agent_id, &ctx).await {
            Ok(Some(h)) => h,
            Ok(None) => {
                return self.error_response(
                    hyper::StatusCode::NOT_FOUND,
                    "agent not found",
                    origin_ref,
                );
            }
            Err(err) => {
                let status = hyper::StatusCode::from_u16(err.http_status())
                    .unwrap_or(hyper::StatusCode::INTERNAL_SERVER_ERROR);
                let msg = if status.is_server_error() {
                    "internal routing error".to_owned()
                } else {
                    err.to_a2a_error().message
                };
                return self.error_response(status, &msg, origin_ref);
            }
        };

        if let Err(resp) = self.rewrite_uri(&mut req, remainder, origin_ref) {
            return resp;
        }

        self.dispatcher_for(&handler).dispatch(req).await
    }

    async fn dispatch_directory_route(
        &self,
        method: &hyper::Method,
        request_origin: Option<&str>,
    ) -> http::Response<BoxBody<Bytes, Infallible>> {
        if self.directory_listing {
            if *method == hyper::Method::OPTIONS {
                let mut resp = http::Response::builder()
                    .status(hyper::StatusCode::NO_CONTENT)
                    .body(
                        Full::new(Bytes::new())
                            .map_err(|never| match never {})
                            .boxed(),
                    )
                    .unwrap_or_else(|_| {
                        json_error(
                            hyper::StatusCode::INTERNAL_SERVER_ERROR,
                            "response build error",
                        )
                    });
                self.apply_cors(&mut resp, request_origin, true);
                return resp;
            }
            if *method == hyper::Method::GET {
                let mut resp = self.serve_directory().await;
                self.apply_cors(&mut resp, request_origin, false);
                return resp;
            }
        }
        self.error_response(
            hyper::StatusCode::NOT_FOUND,
            "agent route not found",
            request_origin,
        )
    }

    async fn serve_directory(&self) -> http::Response<BoxBody<Bytes, Infallible>> {
        match self.router.agent_ids().await {
            Ok(ids) => {
                let body = serde_json::json!({ "agents": ids }).to_string();
                http::Response::builder()
                    .status(hyper::StatusCode::OK)
                    .header(hyper::header::CONTENT_TYPE, "application/json")
                    .body(
                        Full::new(Bytes::from(body))
                            .map_err(|never| match never {})
                            .boxed(),
                    )
                    .unwrap_or_else(|_| {
                        json_error(
                            hyper::StatusCode::INTERNAL_SERVER_ERROR,
                            "response build error",
                        )
                    })
            }
            Err(err) => {
                let status = hyper::StatusCode::from_u16(err.http_status())
                    .unwrap_or(hyper::StatusCode::INTERNAL_SERVER_ERROR);
                let msg = if status.is_server_error() {
                    "internal routing error".to_owned()
                } else {
                    err.to_a2a_error().message
                };
                json_error(status, &msg)
            }
        }
    }
}

fn json_error(
    status: hyper::StatusCode,
    message: &str,
) -> http::Response<BoxBody<Bytes, Infallible>> {
    let body = serde_json::json!({ "error": message }).to_string();
    let mut resp = http::Response::new(
        Full::new(Bytes::from(body))
            .map_err(|never| match never {})
            .boxed(),
    );
    *resp.status_mut() = status;
    resp.headers_mut().insert(
        hyper::header::CONTENT_TYPE,
        hyper::header::HeaderValue::from_static("application/json"),
    );
    resp
}

impl<B> tower_service::Service<http::Request<B>> for MultiAgentDispatcher
where
    B: hyper::body::Body + Send + 'static,
    B::Data: bytes::Buf + Send,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>> + std::fmt::Display,
{
    type Response = http::Response<BoxBody<Bytes, Infallible>>;
    type Error = Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, req: http::Request<B>) -> Self::Future {
        let this = self.clone();
        Box::pin(async move { Ok(this.dispatch(req).await) })
    }
}

impl Dispatcher for MultiAgentDispatcher {
    fn dispatch(
        &self,
        req: hyper::Request<Incoming>,
    ) -> Pin<Box<dyn Future<Output = DispatchResponse> + Send + '_>> {
        Box::pin(self.dispatch(req))
    }
}
