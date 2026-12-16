// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Request building and execution for the REST transport.
//!
//! Handles URI construction (path parameter interpolation + query strings),
//! HTTP request assembly, and synchronous (non-streaming) request execution.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::header;

use a2a_protocol_types::JsonRpcResponse;

use crate::error::{ClientError, ClientResult};
use crate::streaming::EventStream;
use crate::transport::Transport;

use super::RestTransport;
use super::query::{build_query_string, encode_query_value};
use super::routing::{HttpMethod, Route, route_for};

impl Transport for RestTransport {
    fn propagates_trace_context(&self) -> bool {
        true
    }

    fn send_request<'a>(
        &'a self,
        method: &'a str,
        params: serde_json::Value,
        extra_headers: &'a HashMap<String, String>,
    ) -> Pin<Box<dyn Future<Output = ClientResult<serde_json::Value>> + Send + 'a>> {
        Box::pin(self.execute_request(method, params, extra_headers))
    }

    fn send_streaming_request<'a>(
        &'a self,
        method: &'a str,
        params: serde_json::Value,
        extra_headers: &'a HashMap<String, String>,
    ) -> Pin<Box<dyn Future<Output = ClientResult<EventStream>> + Send + 'a>> {
        Box::pin(self.execute_streaming_request(method, params, extra_headers))
    }

    fn send_request_with_query<'a>(
        &'a self,
        method: &'a str,
        params: serde_json::Value,
        extra_headers: &'a HashMap<String, String>,
        query: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = ClientResult<serde_json::Value>> + Send + 'a>> {
        Box::pin(async move {
            self.execute_request_with_query(method, &params, extra_headers, query)
                .await
        })
    }

    fn send_streaming_request_with_query<'a>(
        &'a self,
        method: &'a str,
        params: serde_json::Value,
        extra_headers: &'a HashMap<String, String>,
        query: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = ClientResult<EventStream>> + Send + 'a>> {
        Box::pin(async move {
            self.execute_streaming_request_with_query(method, &params, extra_headers, query)
                .await
        })
    }

    fn supports_borrowed_params(&self) -> bool {
        true
    }

    fn send_borrowed_request_with_query<'a>(
        &'a self,
        method: &'a str,
        params: &'a serde_json::Value,
        extra_headers: &'a HashMap<String, String>,
        query: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = ClientResult<serde_json::Value>> + Send + 'a>> {
        Box::pin(self.execute_request_with_query(method, params, extra_headers, query))
    }

    fn send_borrowed_streaming_request_with_query<'a>(
        &'a self,
        method: &'a str,
        params: &'a serde_json::Value,
        extra_headers: &'a HashMap<String, String>,
        query: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = ClientResult<EventStream>> + Send + 'a>> {
        Box::pin(self.execute_streaming_request_with_query(method, params, extra_headers, query))
    }

    fn supports_typed(&self) -> bool {
        !self.inner.protocol_version.is_v0()
    }

    fn send_typed_request_with_query<'a>(
        &'a self,
        request: &'a crate::transport::TypedRequest,
        extra_headers: &'a HashMap<String, String>,
        query: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = ClientResult<crate::transport::TypedResponse>> + Send + 'a>>
    {
        Box::pin(self.execute_typed_request_with_query(request, extra_headers, query))
    }

    fn send_typed_streaming_request_with_query<'a>(
        &'a self,
        request: &'a crate::transport::TypedRequest,
        extra_headers: &'a HashMap<String, String>,
        query: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = ClientResult<EventStream>> + Send + 'a>> {
        Box::pin(self.execute_typed_streaming_request_with_query(request, extra_headers, query))
    }

    fn open_live_stream<'a>(
        &'a self,
        opening: a2a_protocol_types::params::StreamRequest,
        extra_headers: &'a HashMap<String, String>,
        query: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = ClientResult<crate::streaming::LiveSession>> + Send + 'a>>
    {
        Box::pin(self.execute_live_stream(opening, extra_headers, query))
    }
}

/// The first path segments the REST binding's routes begin with (and the
/// colon routes), and the explicit `/tenants/{tenant}/` prefix, which a tenant
/// of the same name would collide with.
fn is_route_name(tenant: &str) -> bool {
    matches!(
        tenant,
        "message:send"
            | "message:stream"
            | "message:live"
            | "message"
            | "tasks"
            | "extendedAgentCard"
            | "tenants"
    )
}

impl RestTransport {
    pub(super) fn build_uri<'a>(
        &self,
        route: &Route,
        params: &'a serde_json::Value,
    ) -> ClientResult<(String, std::borrow::Cow<'a, serde_json::Value>)> {
        let mut path = route.path_template.to_owned();
        // Fast path: POST routes with no path parameters (e.g. `SendMessage`,
        // `SendStreamingMessage`) send `params` verbatim as the body without
        // mutating or cloning the JSON value tree.
        let mut remaining: std::borrow::Cow<'a, serde_json::Value> =
            if route.http_method == HttpMethod::Post && route.path_params.is_empty() {
                std::borrow::Cow::Borrowed(params)
            } else {
                std::borrow::Cow::Owned(params.clone())
            };

        // §8.3.2 rule 4 names the tenant on every request; on this binding
        // it travels as the leading path segment of the proto's
        // `additional_bindings` (`/{tenant}/tasks/{id}`), which is what the
        // reference SDKs' REST clients send and what a server that mounts
        // the tenant as a path variable can route. GET and DELETE carry no
        // body, so the field leaves the query string too (§11.5 would have
        // it there for the primary binding, and the path form supersedes
        // it); POST bodies keep it, harmlessly, exactly as the Python SDK
        // does — a server reading only the body still learns the tenant.
        //
        // A2A v0.3.0 REST (`/v1/...`) has no tenant path segment or query
        // parameter; strip any client-configured tenant so `/v1/...` routes
        // never turn into `/{tenant}/v1/...`.
        let mut tenant_in_query = None;
        if self.inner.protocol_version.is_v0() {
            if remaining.get("tenant").is_some()
                && let Some(obj) = remaining.to_mut().as_object_mut()
            {
                obj.remove("tenant");
            }
        } else {
            let tenant = remaining
                .get("tenant")
                .and_then(serde_json::Value::as_str)
                .filter(|t| !t.is_empty())
                .map(str::to_owned);
            // A tenant named like a route (`tasks`, `message`, ...) cannot be told
            // from the route by its place in the path (`/tasks/tasks` is `GetTask`
            // with the id `tasks`, or `ListTasks` for the tenant `tasks`), so it
            // goes where the proto's *primary* binding puts it: the query string
            // (the body, too, on POST). Every other tenant leads the path
            // (adversarial review P2, 2026-11-12).
            if let Some(tenant) = tenant {
                if is_route_name(&tenant) {
                    tenant_in_query = Some(encode_query_value(&tenant));
                } else {
                    // The query encoder is a superset of path-segment encoding (it
                    // also escapes `/`, `?`, `#`), so the segment cannot escape its
                    // slot.
                    path = format!("/{}{path}", encode_query_value(&tenant));
                    if route.http_method != HttpMethod::Post
                        && let Some(obj) = remaining.to_mut().as_object_mut()
                    {
                        obj.remove("tenant");
                    }
                }
            }
        }

        for &param in route.path_params {
            let value = remaining
                .get(param)
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| ClientError::Transport(format!("missing path parameter: {param}")))?
                .to_owned();
            // An empty id would build another route's path (`/tasks/` is
            // ListTasks), so it is refused here as every server refuses it.
            if value.trim().is_empty() {
                return Err(ClientError::Protocol(
                    a2a_protocol_types::A2aError::invalid_params(format!(
                        "{param} must not be empty"
                    )),
                ));
            }

            // Percent-encode path parameters to prevent path traversal and
            // injection (e.g., IDs containing "/" or "..").
            path = path.replace(&format!("{{{param}}}"), &encode_query_value(&value));

            if let Some(obj) = remaining.to_mut().as_object_mut() {
                obj.remove(param);
            }
        }

        let mut uri = format!("{}{path}", self.inner.base_url);

        // For GET/DELETE, append remaining params as query string (the tenant
        // among them, when it is not in the path).
        if route.http_method == HttpMethod::Get || route.http_method == HttpMethod::Delete {
            let query = build_query_string(&remaining)?;
            if !query.is_empty() {
                uri.push('?');
                uri.push_str(&query);
            }
        } else if let Some(tenant) = tenant_in_query {
            uri.push_str("?tenant=");
            uri.push_str(&tenant);
        }

        Ok((uri, remaining))
    }

    /// Builds the request, with `query` appended to the route's URL after any
    /// query the route itself builds.
    pub(super) fn build_request(
        &self,
        method: &str,
        params: &serde_json::Value,
        extra_headers: &HashMap<String, String>,
        streaming: bool,
        query: &[(String, String)],
    ) -> ClientResult<hyper::Request<Full<Bytes>>> {
        self.build_request_with_method_override(
            method,
            params,
            extra_headers,
            streaming,
            query,
            None,
        )
    }

    /// Builds the request, optionally overriding the route's HTTP verb (used
    /// for `SubscribeToTask` `GET` mode / `405` fallback).
    pub(super) fn build_request_with_method_override(
        &self,
        method: &str,
        params: &serde_json::Value,
        extra_headers: &HashMap<String, String>,
        streaming: bool,
        query: &[(String, String)],
        method_override: Option<HttpMethod>,
    ) -> ClientResult<hyper::Request<Full<Bytes>>> {
        crate::builder::selection::validate_binding_protocol_version(
            crate::config::BINDING_HTTP_JSON,
            self.inner.protocol_version,
        )?;
        #[cfg(feature = "compat-v0")]
        let is_v0 = self.inner.protocol_version.is_v0();
        #[cfg(not(feature = "compat-v0"))]
        let is_v0 = false;

        let mut route = {
            #[cfg(feature = "compat-v0")]
            let maybe = if is_v0 {
                super::routing::v03_route_for(method)
            } else {
                route_for(method)
            };
            #[cfg(not(feature = "compat-v0"))]
            let maybe = route_for(method);
            maybe.ok_or_else(|| {
                ClientError::Transport(format!("no REST route for method: {method}"))
            })?
        };
        if let Some(http_method) = method_override {
            route.http_method = http_method;
        }

        let (uri, body_params) = self.build_uri(&route, params)?;
        let uri = crate::transport::with_query(&uri, query);
        // §11.1: `application/a2a+json` "SHOULD be used for requests and
        // responses" (audit register R50); `application/json` is still
        // accepted from a server that does not label its answers the A2A way.
        // v0.3 REST uses plain `application/json`.
        let accept = if streaming {
            "text/event-stream"
        } else if is_v0 {
            "application/json"
        } else {
            "application/a2a+json, application/json"
        };

        let hyper_method = match route.http_method {
            HttpMethod::Get => hyper::Method::GET,
            HttpMethod::Post => hyper::Method::POST,
            HttpMethod::Delete => hyper::Method::DELETE,
        };

        let has_body = route.http_method == HttpMethod::Post;
        let (body, content_encoding) = if has_body {
            #[cfg(feature = "compat-v0")]
            let bytes = if is_v0 {
                let v03_body = match method {
                    "SendMessage" | "SendStreamingMessage" => {
                        let parsed: a2a_protocol_types::params::MessageSendParams =
                            serde_json::from_value(params.clone())
                                .map_err(ClientError::Serialization)?;
                        a2a_protocol_types::compat::v03::rest::send_params_to_rest_json(&parsed)
                    }
                    "CreateTaskPushNotificationConfig" => {
                        let parsed: a2a_protocol_types::push::TaskPushNotificationConfig =
                            serde_json::from_value(params.clone())
                                .map_err(ClientError::Serialization)?;
                        a2a_protocol_types::compat::v03::rest::create_push_config_to_rest_json(
                            &parsed,
                        )
                    }
                    _ => serde_json::json!({}),
                };
                serde_json::to_vec(&v03_body).map_err(ClientError::Serialization)?
            } else {
                serde_json::to_vec(&body_params).map_err(ClientError::Serialization)?
            };
            #[cfg(not(feature = "compat-v0"))]
            let bytes = serde_json::to_vec(&body_params).map_err(ClientError::Serialization)?;
            let (bytes, ce) = crate::transport::compression::maybe_compress_request(
                bytes,
                &self.inner.compression,
            )?;
            (Full::new(Bytes::from(bytes)), ce)
        } else {
            // For GET/DELETE, body is empty; params were in the path.
            (Full::new(Bytes::new()), None)
        };

        let mut builder = hyper::Request::builder().method(hyper_method).uri(uri);
        // A request with no body has no content to label.
        if has_body {
            let ct = if is_v0 {
                a2a_protocol_types::JSON_CONTENT_TYPE
            } else {
                a2a_protocol_types::A2A_CONTENT_TYPE
            };
            builder = builder.header(header::CONTENT_TYPE, ct);
        }
        if let Some(ce) = content_encoding {
            builder = builder.header(header::CONTENT_ENCODING, ce);
        }
        if let Some(ae) = crate::transport::compression::accept_encoding_header(
            &self.inner.compression,
            streaming,
        ) {
            builder = builder.header(header::ACCEPT_ENCODING, ae);
        }
        if !is_v0 {
            builder = builder.header(
                a2a_protocol_types::A2A_VERSION_HEADER,
                self.inner.protocol_version.as_str(),
            );
        }
        builder = builder.header(header::ACCEPT, accept);

        for (k, v) in extra_headers {
            #[cfg(feature = "compat-v0")]
            if is_v0 && k.eq_ignore_ascii_case(a2a_protocol_types::A2A_EXTENSIONS_HEADER) {
                builder =
                    builder.header(a2a_protocol_types::A2A_LEGACY_EXTENSIONS_HEADER, v.as_str());
                continue;
            }
            builder = builder.header(k.as_str(), v.as_str());
        }

        builder
            .body(body)
            .map_err(|e| ClientError::Transport(e.to_string()))
    }

    pub(super) async fn execute_request(
        &self,
        method: &str,
        params: serde_json::Value,
        extra_headers: &HashMap<String, String>,
    ) -> ClientResult<serde_json::Value> {
        self.execute_request_with_query(method, &params, extra_headers, &[])
            .await
    }

    pub(super) async fn execute_request_with_query(
        &self,
        method: &str,
        params: &serde_json::Value,
        extra_headers: &HashMap<String, String>,
        query: &[(String, String)],
    ) -> ClientResult<serde_json::Value> {
        trace_debug!(method, base_url = %self.inner.base_url, "sending REST request");

        let req = self.build_request(method, params, extra_headers, false, query)?;
        let waits = crate::transport::waits_for_turn(method, params);
        let budget = if waits {
            self.inner.send_timeout
        } else {
            self.inner.request_timeout
        };

        // Single deadline across header fetch AND body read (see the JSON-RPC
        // transport for the rationale): the timeout is a per-call budget, not
        // applied twice.
        let deadline = crate::deadline::tokio_from_now(budget);

        let resp = tokio::time::timeout_at(deadline, self.inner.client.request(req))
            .await
            .map_err(|_| {
                trace_error!(method, "request timed out");
                crate::transport::timed_out(waits, budget)
            })?
            .map_err(|e| {
                trace_error!(method, error = %e, "HTTP client error");
                ClientError::HttpClient(crate::error::chain(&e))
            })?;

        let status = resp.status();
        trace_debug!(method, %status, "received response");
        self.record_load(resp.headers());

        let retry_after = crate::error::parse_retry_after(resp.headers());

        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let body_bytes = match crate::transport::collect_and_decompress_response_limited(
            resp,
            self.inner.max_response_size,
            remaining,
            &self.inner.compression,
        )
        .await
        {
            Ok(bytes) => bytes,
            Err(e) => {
                trace_error!(method, error = %e, "response body read failed");
                return Err(e);
            }
        };

        if !status.is_success() {
            // §11.6: an A2A REST server reports errors in the AIP-193 shape
            // with a google.rpc.ErrorInfo detail. Decode that into the exact
            // structured A2A error (matching what the JSON-RPC and gRPC
            // transports surface) before falling back to the raw status.
            if let Some(a2a) = parse_aip193_error(&body_bytes) {
                return Err(ClientError::Protocol(a2a));
            }
            let body_str = String::from_utf8_lossy(&body_bytes);
            return Err(ClientError::UnexpectedStatus {
                status: status.as_u16(),
                body: super::super::truncate_body(&body_str),
                retry_after,
            });
        }

        let decoded = decode_success_body(method, &body_bytes)?;
        #[cfg(feature = "compat-v0")]
        if self.inner.protocol_version.is_v0() {
            let fallback_task_id = params
                .get("taskId")
                .or_else(|| params.get("id"))
                .and_then(serde_json::Value::as_str);
            return a2a_protocol_types::compat::v03::rest::decode_rest_response(
                method,
                &decoded,
                fallback_task_id,
            )
            .map_err(|e| ClientError::Transport(e.to_string()));
        }
        Ok(decoded)
    }

    /// Builds an HTTP request directly from a [`TypedRequest`](crate::transport::TypedRequest)
    /// without intermediate [`serde_json::Value`] allocations.
    #[allow(clippy::too_many_lines)]
    pub(super) fn build_typed_request_with_method_override(
        &self,
        request: &crate::transport::TypedRequest,
        extra_headers: &HashMap<String, String>,
        streaming: bool,
        query: &[(String, String)],
        method_override: Option<HttpMethod>,
    ) -> ClientResult<hyper::Request<Full<Bytes>>> {
        use crate::transport::TypedRequest;

        crate::builder::selection::validate_binding_protocol_version(
            crate::config::BINDING_HTTP_JSON,
            self.inner.protocol_version,
        )?;
        if self.inner.protocol_version.is_v0() {
            return Err(ClientError::Config(format!(
                "typed HTTP+JSON fast path is only supported for A2A >= 1.0 (got {})",
                self.inner.protocol_version
            )));
        }

        let (http_method, uri, body_bytes) = match request {
            TypedRequest::SendMessage(p) => {
                let uri = self.typed_uri(p.tenant.as_deref(), "/message:send", true, "");
                let body = serde_json::to_vec(p.as_ref()).map_err(ClientError::Serialization)?;
                (HttpMethod::Post, uri, Some(body))
            }
            TypedRequest::SendStreamingMessage(p) => {
                let uri = self.typed_uri(p.tenant.as_deref(), "/message:stream", true, "");
                let body = serde_json::to_vec(p.as_ref()).map_err(ClientError::Serialization)?;
                (HttpMethod::Post, uri, Some(body))
            }
            TypedRequest::GetTask(p) => {
                let id = require_non_empty_path_param("id", &p.id)?;
                let mut qs = String::new();
                if let Some(hl) = p.history_length {
                    push_query_pair(&mut qs, "historyLength", &hl.to_string());
                }
                if let Some(cg) = p.current_generation {
                    push_query_pair(&mut qs, "currentGeneration", &cg.to_string());
                }
                if let Some(view) = p.view {
                    push_query_pair(&mut qs, "view", &view.to_string());
                }
                let uri = self.typed_uri(p.tenant.as_deref(), &format!("/tasks/{id}"), false, &qs);
                (HttpMethod::Get, uri, None)
            }
            TypedRequest::ListTasks(p) => {
                let mut qs = String::new();
                if let Some(cid) = &p.context_id {
                    push_query_pair(&mut qs, "contextId", cid);
                }
                if let Some(status) = p.status {
                    push_query_pair(&mut qs, "status", &status.to_string());
                }
                if let Some(ps) = p.page_size {
                    push_query_pair(&mut qs, "pageSize", &ps.to_string());
                }
                if let Some(pt) = &p.page_token {
                    push_query_pair(&mut qs, "pageToken", pt);
                }
                if let Some(hl) = p.history_length {
                    push_query_pair(&mut qs, "historyLength", &hl.to_string());
                }
                if let Some(ts) = &p.status_timestamp_after {
                    push_query_pair(&mut qs, "statusTimestampAfter", ts);
                }
                if let Some(inc) = p.include_artifacts {
                    push_query_pair(
                        &mut qs,
                        "includeArtifacts",
                        if inc { "true" } else { "false" },
                    );
                }
                if let Some(view) = p.view {
                    push_query_pair(&mut qs, "view", &view.to_string());
                }
                let uri = self.typed_uri(p.tenant.as_deref(), "/tasks", false, &qs);
                (HttpMethod::Get, uri, None)
            }
            TypedRequest::CancelTask(p) => {
                #[derive(serde::Serialize)]
                #[serde(rename_all = "camelCase")]
                struct CancelBody<'a> {
                    #[serde(skip_serializing_if = "Option::is_none")]
                    tenant: Option<&'a str>,
                    #[serde(skip_serializing_if = "Option::is_none")]
                    metadata: Option<&'a serde_json::Value>,
                }

                let id = require_non_empty_path_param("id", &p.id)?;
                let uri = self.typed_uri(
                    p.tenant.as_deref(),
                    &format!("/tasks/{id}:cancel"),
                    true,
                    "",
                );
                let body = serde_json::to_vec(&CancelBody {
                    tenant: p.tenant.as_deref(),
                    metadata: p.metadata.as_ref(),
                })
                .map_err(ClientError::Serialization)?;
                (HttpMethod::Post, uri, Some(body))
            }
            TypedRequest::SubscribeToTask(p) => {
                #[derive(serde::Serialize)]
                #[serde(rename_all = "camelCase")]
                struct SubscribeBody<'a> {
                    #[serde(skip_serializing_if = "Option::is_none")]
                    tenant: Option<&'a str>,
                    #[serde(
                        skip_serializing_if = "Option::is_none",
                        serialize_with = "a2a_protocol_types::serde_helpers::serialize_opt_proto_i64"
                    )]
                    last_seen_generation: Option<i64>,
                }

                let id = require_non_empty_path_param("id", &p.id)?;
                let verb = method_override.unwrap_or(HttpMethod::Post);
                let is_post = verb == HttpMethod::Post;
                let mut qs = String::new();
                if !is_post && let Some(lsg) = p.last_seen_generation {
                    push_query_pair(&mut qs, "lastSeenGeneration", &lsg.to_string());
                }
                let uri = self.typed_uri(
                    p.tenant.as_deref(),
                    &format!("/tasks/{id}:subscribe"),
                    is_post,
                    &qs,
                );
                let body = if is_post {
                    Some(
                        serde_json::to_vec(&SubscribeBody {
                            tenant: p.tenant.as_deref(),
                            last_seen_generation: p.last_seen_generation,
                        })
                        .map_err(ClientError::Serialization)?,
                    )
                } else {
                    None
                };
                (verb, uri, body)
            }
            TypedRequest::CreateTaskPushNotificationConfig(p) => {
                #[derive(serde::Serialize)]
                #[serde(rename_all = "camelCase")]
                struct PushBody<'a> {
                    #[serde(skip_serializing_if = "Option::is_none")]
                    tenant: Option<&'a str>,
                    #[serde(skip_serializing_if = "Option::is_none")]
                    id: Option<&'a str>,
                    url: &'a str,
                    #[serde(skip_serializing_if = "Option::is_none")]
                    token: Option<&'a str>,
                    #[serde(skip_serializing_if = "Option::is_none")]
                    authentication: Option<&'a a2a_protocol_types::push::AuthenticationInfo>,
                    #[serde(skip_serializing_if = "Option::is_none")]
                    protocol_version: Option<&'a str>,
                }

                let raw_task_id = p.task_id.as_deref().ok_or_else(|| {
                    ClientError::Transport("missing path parameter: taskId".into())
                })?;
                let task_id = require_non_empty_path_param("taskId", raw_task_id)?;
                let uri = self.typed_uri(
                    p.tenant.as_deref(),
                    &format!("/tasks/{task_id}/pushNotificationConfigs"),
                    true,
                    "",
                );
                let body = serde_json::to_vec(&PushBody {
                    tenant: p.tenant.as_deref(),
                    id: p.id.as_deref(),
                    url: &p.url,
                    token: p.token.as_deref(),
                    authentication: p.authentication.as_ref(),
                    protocol_version: p.protocol_version.as_deref(),
                })
                .map_err(ClientError::Serialization)?;
                (HttpMethod::Post, uri, Some(body))
            }
            TypedRequest::GetTaskPushNotificationConfig(p) => {
                let task_id = require_non_empty_path_param("taskId", &p.task_id)?;
                let id = require_non_empty_path_param("id", &p.id)?;
                let uri = self.typed_uri(
                    p.tenant.as_deref(),
                    &format!("/tasks/{task_id}/pushNotificationConfigs/{id}"),
                    false,
                    "",
                );
                (HttpMethod::Get, uri, None)
            }
            TypedRequest::ListTaskPushNotificationConfigs(p) => {
                let task_id = require_non_empty_path_param("taskId", &p.task_id)?;
                let mut qs = String::new();
                if let Some(ps) = p.page_size {
                    push_query_pair(&mut qs, "pageSize", &ps.to_string());
                }
                if let Some(pt) = &p.page_token {
                    push_query_pair(&mut qs, "pageToken", pt);
                }
                let uri = self.typed_uri(
                    p.tenant.as_deref(),
                    &format!("/tasks/{task_id}/pushNotificationConfigs"),
                    false,
                    &qs,
                );
                (HttpMethod::Get, uri, None)
            }
            TypedRequest::DeleteTaskPushNotificationConfig(p) => {
                let task_id = require_non_empty_path_param("taskId", &p.task_id)?;
                let id = require_non_empty_path_param("id", &p.id)?;
                let uri = self.typed_uri(
                    p.tenant.as_deref(),
                    &format!("/tasks/{task_id}/pushNotificationConfigs/{id}"),
                    false,
                    "",
                );
                (HttpMethod::Delete, uri, None)
            }
            TypedRequest::GetExtendedAgentCard(p) => {
                let uri = self.typed_uri(p.tenant.as_deref(), "/extendedAgentCard", false, "");
                (HttpMethod::Get, uri, None)
            }
        };

        let uri = crate::transport::with_query(&uri, query);
        let accept = if streaming {
            "text/event-stream"
        } else {
            "application/a2a+json, application/json"
        };

        let hyper_method = match http_method {
            HttpMethod::Get => hyper::Method::GET,
            HttpMethod::Post => hyper::Method::POST,
            HttpMethod::Delete => hyper::Method::DELETE,
        };

        let has_body = body_bytes.is_some();
        let (body, content_encoding) = match body_bytes {
            Some(bytes) => {
                let (bytes, ce) = crate::transport::compression::maybe_compress_request(
                    bytes,
                    &self.inner.compression,
                )?;
                (Full::new(Bytes::from(bytes)), ce)
            }
            None => (Full::new(Bytes::new()), None),
        };

        let mut builder = hyper::Request::builder().method(hyper_method).uri(uri);
        if has_body {
            builder = builder.header(header::CONTENT_TYPE, a2a_protocol_types::A2A_CONTENT_TYPE);
        }
        if let Some(ce) = content_encoding {
            builder = builder.header(header::CONTENT_ENCODING, ce);
        }
        if let Some(ae) = crate::transport::compression::accept_encoding_header(
            &self.inner.compression,
            streaming,
        ) {
            builder = builder.header(header::ACCEPT_ENCODING, ae);
        }
        builder = builder
            .header(
                a2a_protocol_types::A2A_VERSION_HEADER,
                self.inner.protocol_version.as_str(),
            )
            .header(header::ACCEPT, accept);

        for (k, v) in extra_headers {
            builder = builder.header(k.as_str(), v.as_str());
        }

        builder
            .body(body)
            .map_err(|e| ClientError::Transport(e.to_string()))
    }

    fn typed_uri(&self, tenant: Option<&str>, path: &str, is_post: bool, extra_qs: &str) -> String {
        let tenant = tenant.filter(|t| !t.is_empty());
        let mut uri =
            String::with_capacity(self.inner.base_url.len() + path.len() + extra_qs.len() + 32);
        uri.push_str(&self.inner.base_url);
        let mut tenant_in_query = None;
        if let Some(t) = tenant {
            if is_route_name(t) {
                tenant_in_query = Some(encode_query_value(t));
            } else {
                uri.push('/');
                uri.push_str(&encode_query_value(t));
            }
        }
        uri.push_str(path);

        if is_post {
            if let Some(t) = tenant_in_query {
                uri.push_str("?tenant=");
                uri.push_str(&t);
            }
        } else {
            let mut has_q = false;
            if let Some(t) = tenant_in_query {
                uri.push_str("?tenant=");
                uri.push_str(&t);
                has_q = true;
            }
            if !extra_qs.is_empty() {
                uri.push(if has_q { '&' } else { '?' });
                uri.push_str(extra_qs);
            }
        }
        uri
    }

    pub(super) async fn execute_typed_request_with_query(
        &self,
        request: &crate::transport::TypedRequest,
        extra_headers: &HashMap<String, String>,
        query: &[(String, String)],
    ) -> ClientResult<crate::transport::TypedResponse> {
        let _method = request.method_name();
        trace_debug!(method = _method, base_url = %self.inner.base_url, "sending typed REST request");

        let req = self.build_typed_request_with_method_override(
            request,
            extra_headers,
            false,
            query,
            None,
        )?;
        let waits = request.waits_for_turn();
        let budget = if waits {
            self.inner.send_timeout
        } else {
            self.inner.request_timeout
        };
        let deadline = crate::deadline::tokio_from_now(budget);

        let resp = tokio::time::timeout_at(deadline, self.inner.client.request(req))
            .await
            .map_err(|_| {
                trace_error!(method = _method, "request timed out");
                crate::transport::timed_out(waits, budget)
            })?
            .map_err(|e| {
                trace_error!(method = _method, error = %e, "HTTP client error");
                ClientError::HttpClient(crate::error::chain(&e))
            })?;

        let status = resp.status();
        trace_debug!(method = _method, %status, "received response");
        self.record_load(resp.headers());

        let retry_after = crate::error::parse_retry_after(resp.headers());
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let body_bytes = match crate::transport::collect_and_decompress_response_limited(
            resp,
            self.inner.max_response_size,
            remaining,
            &self.inner.compression,
        )
        .await
        {
            Ok(bytes) => bytes,
            Err(e) => {
                trace_error!(method = _method, error = %e, "response body read failed");
                return Err(e);
            }
        };

        if !status.is_success() {
            if let Some(a2a) = parse_aip193_error(&body_bytes) {
                return Err(ClientError::Protocol(a2a));
            }
            let body_str = String::from_utf8_lossy(&body_bytes);
            return Err(ClientError::UnexpectedStatus {
                status: status.as_u16(),
                body: super::super::truncate_body(&body_str),
                retry_after,
            });
        }

        decode_typed_success_body(request, &body_bytes)
    }
}

fn require_non_empty_path_param(name: &str, value: &str) -> ClientResult<String> {
    if value.trim().is_empty() {
        return Err(ClientError::Protocol(
            a2a_protocol_types::A2aError::invalid_params(format!("{name} must not be empty")),
        ));
    }
    Ok(encode_query_value(value))
}

fn push_query_pair(qs: &mut String, key: &str, raw_value: &str) {
    if !qs.is_empty() {
        qs.push('&');
    }
    qs.push_str(&encode_query_value(key));
    qs.push('=');
    qs.push_str(&encode_query_value(raw_value));
}

fn decode_rest_direct_or_jsonrpc<T: serde::de::DeserializeOwned>(
    body_bytes: &[u8],
) -> ClientResult<T> {
    match serde_json::from_slice::<T>(body_bytes) {
        Ok(val) => Ok(val),
        Err(direct_err) => {
            if let Ok(envelope) = serde_json::from_slice::<JsonRpcResponse<T>>(body_bytes) {
                return match envelope {
                    JsonRpcResponse::Success(ok) => Ok(ok.result),
                    JsonRpcResponse::Error(err) => {
                        let a2a = crate::transport::map_jsonrpc_error(
                            err.error.code,
                            err.error.message,
                            err.error.data,
                        );
                        Err(ClientError::Protocol(a2a))
                    }
                };
            }
            Err(ClientError::Serialization(direct_err))
        }
    }
}

fn decode_rest_jsonrpc_first_or_direct<T: serde::de::DeserializeOwned>(
    body_bytes: &[u8],
) -> ClientResult<T> {
    if body_bytes.windows(9).any(|w| w == b"\"jsonrpc\"")
        && let Ok(envelope) = serde_json::from_slice::<JsonRpcResponse<T>>(body_bytes)
    {
        return match envelope {
            JsonRpcResponse::Success(ok) => Ok(ok.result),
            JsonRpcResponse::Error(err) => {
                let a2a = crate::transport::map_jsonrpc_error(
                    err.error.code,
                    err.error.message,
                    err.error.data,
                );
                Err(ClientError::Protocol(a2a))
            }
        };
    }
    serde_json::from_slice::<T>(body_bytes).map_err(ClientError::Serialization)
}

fn decode_typed_success_body(
    request: &crate::transport::TypedRequest,
    body_bytes: &[u8],
) -> ClientResult<crate::transport::TypedResponse> {
    use crate::transport::{TypedRequest, TypedResponse};

    let method = request.method_name();
    match request {
        TypedRequest::SendMessage(_) => decode_rest_direct_or_jsonrpc(body_bytes)
            .map(|r| TypedResponse::SendMessage(Box::new(r))),
        TypedRequest::GetTask(_) | TypedRequest::CancelTask(_) => {
            decode_rest_direct_or_jsonrpc(body_bytes).map(|t| TypedResponse::Task(Box::new(t)))
        }
        TypedRequest::ListTasks(_) => decode_rest_jsonrpc_first_or_direct(body_bytes)
            .map(|l| TypedResponse::TaskList(Box::new(l))),
        TypedRequest::CreateTaskPushNotificationConfig(_)
        | TypedRequest::GetTaskPushNotificationConfig(_) => {
            decode_rest_direct_or_jsonrpc(body_bytes)
                .map(|c| TypedResponse::PushConfig(Box::new(c)))
        }
        TypedRequest::ListTaskPushNotificationConfigs(_) => {
            decode_rest_jsonrpc_first_or_direct(body_bytes)
                .map(|l| TypedResponse::PushConfigList(Box::new(l)))
        }
        TypedRequest::DeleteTaskPushNotificationConfig(_) => {
            if crate::transport::empty_result::rest_empty_success(method, body_bytes) {
                return Ok(TypedResponse::Empty);
            }
            let _: serde::de::IgnoredAny = decode_rest_jsonrpc_first_or_direct(body_bytes)?;
            Ok(TypedResponse::Empty)
        }
        TypedRequest::GetExtendedAgentCard(_) => {
            let mut value = decode_success_body(method, body_bytes)?;
            crate::legacy_card::read_as_current(&mut value);
            serde_json::from_value(value)
                .map(|c| TypedResponse::ExtendedAgentCard(Box::new(c)))
                .map_err(ClientError::Serialization)
        }
        TypedRequest::SendStreamingMessage(_) | TypedRequest::SubscribeToTask(_) => Err(
            ClientError::Transport(format!("{method} is a streaming method")),
        ),
    }
}

/// Reads a `2xx` body: `Empty` for an Empty-result method that sent none,
/// a JSON-RPC envelope if the server wrapped one, otherwise the raw JSON.
fn decode_success_body(method: &str, body_bytes: &[u8]) -> ClientResult<serde_json::Value> {
    // An Empty-result method may come back with no body at all (a2a-go does
    // this); see `empty_result`.
    if crate::transport::empty_result::rest_empty_success(method, body_bytes) {
        return Ok(serde_json::Value::Null);
    }

    // REST responses may or may not wrap in JSON-RPC; try JSON-RPC first.
    if let Ok(envelope) = serde_json::from_slice::<JsonRpcResponse<serde_json::Value>>(body_bytes) {
        return match envelope {
            JsonRpcResponse::Success(ok) => Ok(ok.result),
            JsonRpcResponse::Error(err) => {
                let a2a = crate::transport::map_jsonrpc_error(
                    err.error.code,
                    err.error.message,
                    err.error.data,
                );
                Err(ClientError::Protocol(a2a))
            }
        };
    }

    // Fall back to raw JSON value.
    serde_json::from_slice(body_bytes).map_err(ClientError::Serialization)
}

/// Decodes an AIP-193 error body (`{"error": {"code", "status", "message",
/// "details": [ErrorInfo, ...]}}`, spec §11.6) into a structured [`A2aError`].
///
/// The exact A2A code is recovered from the `google.rpc.ErrorInfo` detail's
/// `reason`; bodies without a recognizable A2A reason return `None` so the
/// caller can fall back to the raw HTTP status. A halt (this SDK's `HALTED`
/// beside the standard reason, which names no A2A code) is an internal error
/// with its details, so a caller reads it as a halt.
pub fn parse_aip193_error(body: &[u8]) -> Option<a2a_protocol_types::A2aError> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let error = value.get("error")?;
    let message = error.get("message")?.as_str()?.to_owned();
    let details = error.get("details")?.as_array()?;
    let data = serde_json::Value::Array(details.clone());
    let reason = details.iter().find_map(|d| {
        (d.get("@type")?.as_str()? == "type.googleapis.com/google.rpc.ErrorInfo")
            .then(|| d.get("reason")?.as_str())
            .flatten()
    })?;
    let code = a2a_protocol_types::ErrorCode::from_a2a_reason(reason).or_else(|| {
        let probe = a2a_protocol_types::A2aError::with_data(
            a2a_protocol_types::ErrorCode::InternalError,
            "",
            data.clone(),
        );
        a2a_protocol_extensions::halt::is_halted(&probe)
            .then_some(a2a_protocol_types::ErrorCode::InternalError)
    })?;
    // The details stay with the error, as the JSON-RPC and gRPC transports
    // keep them.
    Some(a2a_protocol_types::A2aError::with_data(code, message, data))
}

#[cfg(test)]
mod aip193_tests {
    use super::parse_aip193_error;

    #[test]
    fn parses_aip193_error_with_error_info() {
        let body = br#"{
            "error": {
                "code": 404,
                "status": "NOT_FOUND",
                "message": "The specified task ID does not exist",
                "details": [
                    {
                        "@type": "type.googleapis.com/google.rpc.ErrorInfo",
                        "reason": "TASK_NOT_FOUND",
                        "domain": "a2a-protocol.org"
                    }
                ]
            }
        }"#;
        let err = parse_aip193_error(body).expect("must parse");
        assert_eq!(err.code, a2a_protocol_types::ErrorCode::TaskNotFound);
        assert_eq!(err.message, "The specified task ID does not exist");
    }

    #[test]
    fn ignores_bodies_without_a2a_reason() {
        for body in [
            &b"not json"[..],
            br#"{"error":{"code":500,"message":"boom"}}"#,
            br#"{"error":{"code":400,"message":"x","details":[{"@type":"other","reason":"TASK_NOT_FOUND"}]}}"#,
            br#"{"error":{"code":400,"message":"x","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"NOT_A_REAL_REASON"}]}}"#,
        ] {
            assert!(
                parse_aip193_error(body).is_none(),
                "must not parse: {}",
                String::from_utf8_lossy(body)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use http_body_util::Full;
    use hyper::body::Bytes;

    use super::super::routing::{HttpMethod, route_for};
    use super::super::*;

    #[test]
    fn build_uri_extracts_path_param_and_appends_query() {
        let transport = RestTransport::new("http://localhost:8080").unwrap();
        let route = route_for("GetTask").unwrap();
        let params = serde_json::json!({"id": "task-123", "historyLength": 5});
        let (uri, _remaining) = transport.build_uri(&route, &params).unwrap();
        assert!(
            uri.starts_with("http://localhost:8080/tasks/task-123"),
            "should have task ID in path"
        );
        assert!(
            uri.contains("historyLength=5"),
            "should have historyLength in query"
        );
    }

    #[test]
    fn build_uri_appends_query_for_get() {
        let transport = RestTransport::new("http://localhost:8080").unwrap();
        let route = route_for("ListTasks").unwrap();
        let params = serde_json::json!({"pageSize": 10});
        let (uri, _remaining) = transport.build_uri(&route, &params).unwrap();
        assert!(uri.contains("pageSize=10"), "should have pageSize in query");
    }

    // ── Tenant as a path prefix (§8.3.2 rule 4; proto additional_bindings) ──

    #[test]
    fn build_uri_get_puts_tenant_in_path_and_drops_it_from_query() {
        let transport = RestTransport::new("http://localhost:8080").unwrap();
        let route = route_for("GetTask").unwrap();
        let params = serde_json::json!({"tenant": "acme", "id": "task-1", "historyLength": 3});
        let (uri, remaining) = transport.build_uri(&route, &params).unwrap();
        assert!(
            uri.starts_with("http://localhost:8080/acme/tasks/task-1"),
            "tenant must lead the path, got: {uri}"
        );
        assert!(
            uri.contains("historyLength=3"),
            "other fields stay in the query: {uri}"
        );
        assert!(
            !uri.contains("tenant="),
            "tenant must not also be a query param: {uri}"
        );
        assert!(
            remaining.get("tenant").is_none(),
            "GET strips tenant from the remainder"
        );
    }

    #[test]
    fn build_uri_delete_puts_tenant_in_path_and_drops_it_from_query() {
        let transport = RestTransport::new("http://localhost:8080").unwrap();
        let route = route_for("DeleteTaskPushNotificationConfig").unwrap();
        let params = serde_json::json!({"tenant": "acme", "taskId": "t1", "id": "c1"});
        let (uri, _) = transport.build_uri(&route, &params).unwrap();
        assert_eq!(
            uri,
            "http://localhost:8080/acme/tasks/t1/pushNotificationConfigs/c1"
        );
    }

    /// POST keeps the field in the body as well — the Python SDK does the
    /// same, and a server that reads only the body still learns the tenant.
    #[test]
    fn build_uri_post_puts_tenant_in_path_and_keeps_it_in_body() {
        let transport = RestTransport::new("http://localhost:8080").unwrap();
        let route = route_for("CancelTask").unwrap();
        let params = serde_json::json!({"tenant": "acme", "id": "task-1"});
        let (uri, body) = transport.build_uri(&route, &params).unwrap();
        assert_eq!(uri, "http://localhost:8080/acme/tasks/task-1:cancel");
        assert_eq!(*body, serde_json::json!({"tenant": "acme"}));
    }

    /// A base URL with its own path keeps it: the tenant segment follows the
    /// base, exactly where the reference SDK's `_get_path` puts it.
    #[test]
    fn build_uri_tenant_follows_base_path_prefix() {
        let transport = RestTransport::new("http://localhost:8080/api/v1").unwrap();
        let route = route_for("ListTasks").unwrap();
        let params = serde_json::json!({"tenant": "acme"});
        let (uri, _) = transport.build_uri(&route, &params).unwrap();
        assert_eq!(uri, "http://localhost:8080/api/v1/acme/tasks");
    }

    /// The segment is a path variable, so a reserved character in the tenant
    /// is percent-encoded rather than splitting the path.
    #[test]
    fn build_uri_percent_encodes_reserved_chars_in_tenant() {
        let transport = RestTransport::new("http://localhost:8080").unwrap();
        let route = route_for("GetTask").unwrap();
        let params = serde_json::json!({"tenant": "acme/eu?x", "id": "task-1"});
        let (uri, _) = transport.build_uri(&route, &params).unwrap();
        assert_eq!(uri, "http://localhost:8080/acme%2Feu%3Fx/tasks/task-1");
    }

    /// "Omit the field if `tenant` is not set": an absent or empty tenant
    /// leaves the primary path form untouched.
    #[test]
    fn build_uri_without_tenant_keeps_primary_path() {
        let transport = RestTransport::new("http://localhost:8080").unwrap();
        let route = route_for("GetTask").unwrap();
        for params in [
            serde_json::json!({"id": "task-1"}),
            serde_json::json!({"tenant": "", "id": "task-1"}),
            serde_json::json!({"tenant": null, "id": "task-1"}),
        ] {
            let (uri, _) = transport.build_uri(&route, &params).unwrap();
            assert!(
                uri.starts_with("http://localhost:8080/tasks/task-1"),
                "no tenant prefix expected, got: {uri}"
            );
        }
    }

    // ── Mutation-killing tests for build_uri / build_request query param logic ──

    #[test]
    fn build_uri_post_does_not_append_query_params() {
        let transport = RestTransport::new("http://localhost:8080").unwrap();
        let route = route_for("SendMessage").unwrap();
        assert_eq!(route.http_method, HttpMethod::Post);
        let params = serde_json::json!({"key": "value", "extra": 42});
        let (uri, _remaining) = transport.build_uri(&route, &params).unwrap();
        assert!(
            !uri.contains('?'),
            "POST request should not have query params in URI, got: {uri}"
        );
    }

    #[test]
    fn build_uri_delete_appends_query_params() {
        let transport = RestTransport::new("http://localhost:8080").unwrap();
        let route = route_for("DeleteTaskPushNotificationConfig").unwrap();
        assert_eq!(route.http_method, HttpMethod::Delete);
        let params = serde_json::json!({"taskId": "t1", "id": "c1", "extra": "val"});
        let (uri, _remaining) = transport.build_uri(&route, &params).unwrap();
        assert!(
            uri.contains("extra=val"),
            "DELETE request should have remaining params in query string, got: {uri}"
        );
    }

    /// An empty id would build `/tasks/`, which a server routes as
    /// `ListTasks`, so `get_task` with `""` failed to parse the list as a
    /// task. It is refused here, before anything is sent, as every binding's
    /// server refuses it.
    #[test]
    fn an_empty_path_id_is_refused_before_the_request_is_built() {
        let transport = RestTransport::new("http://localhost:8080").unwrap();
        for (method, params) in [
            ("GetTask", serde_json::json!({"id": ""})),
            ("GetTask", serde_json::json!({"id": "  "})),
            ("CancelTask", serde_json::json!({"id": ""})),
            ("SubscribeToTask", serde_json::json!({"id": ""})),
            (
                "ListTaskPushNotificationConfigs",
                serde_json::json!({"taskId": ""}),
            ),
            (
                "GetTaskPushNotificationConfig",
                serde_json::json!({"taskId": "t", "id": ""}),
            ),
        ] {
            let route = route_for(method).unwrap();
            let err = transport.build_uri(&route, &params).expect_err(method);
            assert!(
                matches!(
                    err,
                    ClientError::Protocol(ref e)
                        if e.code == a2a_protocol_types::ErrorCode::InvalidParams
                ),
                "{method}: {err:?}"
            );
        }
    }

    #[test]
    fn build_request_post_has_json_body() {
        use hyper::body::Body;
        let transport = RestTransport::new("http://localhost:8080").unwrap();
        let params = serde_json::json!({"message": {"role": "user", "parts": []}});
        let req = transport
            .build_request("SendMessage", &params, &HashMap::new(), false, &[])
            .unwrap();
        assert_eq!(req.method(), hyper::Method::POST);
        // POST should have a non-empty body
        let size = req.body().size_hint().exact().unwrap_or(0);
        assert!(size > 0, "POST body should not be empty");
    }

    #[test]
    fn build_request_get_has_empty_body() {
        use hyper::body::Body;
        let transport = RestTransport::new("http://localhost:8080").unwrap();
        let params = serde_json::json!({"id": "task-1"});
        let req = transport
            .build_request("GetTask", &params, &HashMap::new(), false, &[])
            .unwrap();
        assert_eq!(req.method(), hyper::Method::GET);
        let size = req.body().size_hint().exact().unwrap_or(1);
        assert_eq!(size, 0, "GET body should be empty");
    }

    #[test]
    fn build_request_delete_has_empty_body() {
        use hyper::body::Body;
        let transport = RestTransport::new("http://localhost:8080").unwrap();
        let params = serde_json::json!({"taskId": "t1", "id": "c1"});
        let req = transport
            .build_request(
                "DeleteTaskPushNotificationConfig",
                &params,
                &HashMap::new(),
                false,
                &[],
            )
            .unwrap();
        assert_eq!(req.method(), hyper::Method::DELETE);
        let size = req.body().size_hint().exact().unwrap_or(1);
        assert_eq!(size, 0, "DELETE body should be empty");
    }

    // ── HTTP server tests for execute_request ──

    async fn start_rest_server(
        status: u16,
        content_type: &'static str,
        body: impl Into<String>,
    ) -> std::net::SocketAddr {
        let body: String = body.into();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let io = hyper_util::rt::TokioIo::new(stream);
                let body = body.clone();
                tokio::spawn(async move {
                    let service = hyper::service::service_fn(move |_req| {
                        let body = body.clone();
                        async move {
                            Ok::<_, hyper::Error>(
                                hyper::Response::builder()
                                    .status(status)
                                    .header("content-type", content_type)
                                    .body(Full::new(Bytes::from(body)))
                                    .unwrap(),
                            )
                        }
                    });
                    let _ = hyper_util::server::conn::auto::Builder::new(
                        hyper_util::rt::TokioExecutor::new(),
                    )
                    .serve_connection(io, service)
                    .await;
                });
            }
        });

        addr
    }

    #[tokio::test]
    async fn execute_request_non_success_returns_error() {
        let addr = start_rest_server(500, "text/plain", "Internal Server Error").await;
        let url = format!("http://127.0.0.1:{}", addr.port());
        let transport = RestTransport::new(&url).unwrap();
        let result = transport
            .execute_request("GetTask", serde_json::json!({"id": "t1"}), &HashMap::new())
            .await;
        match result {
            Err(ClientError::UnexpectedStatus { status, .. }) => {
                assert_eq!(status, 500);
            }
            other => panic!("expected UnexpectedStatus, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn execute_request_success_parses_json() {
        let response_body = r#"{"jsonrpc":"2.0","id":"1","result":{"hello":"world"}}"#;
        let addr = start_rest_server(200, "application/json", response_body).await;
        let url = format!("http://127.0.0.1:{}", addr.port());
        let transport = RestTransport::new(&url).unwrap();
        let result = transport
            .execute_request("GetTask", serde_json::json!({"id": "t1"}), &HashMap::new())
            .await;
        let value = result.unwrap();
        assert_eq!(value["hello"], "world");
    }

    #[test]
    fn build_request_streaming_sets_event_stream_accept() {
        let transport = RestTransport::new("http://localhost:8080").unwrap();
        let params = serde_json::json!({});
        let req = transport
            .build_request("SendStreamingMessage", &params, &HashMap::new(), true, &[])
            .unwrap();
        let accept = req.headers().get("accept").unwrap().to_str().unwrap();
        assert_eq!(accept, "text/event-stream");
    }

    /// §11.1: `application/a2a+json` first, and `application/json` from a
    /// server that does not label the A2A way.
    #[test]
    fn build_request_non_streaming_accepts_a2a_json_first() {
        let transport = RestTransport::new("http://localhost:8080").unwrap();
        let params = serde_json::json!({});
        let req = transport
            .build_request("SendMessage", &params, &HashMap::new(), false, &[])
            .unwrap();
        let accept = req.headers().get("accept").unwrap().to_str().unwrap();
        assert_eq!(accept, "application/a2a+json, application/json");
    }

    /// §11.1: a body is labelled `application/a2a+json`; a GET or DELETE has
    /// no body and no `Content-Type`. Every request was labelled
    /// `application/json`, bodiless ones included.
    #[test]
    fn build_request_labels_a_body_and_only_a_body() {
        let transport = RestTransport::new("http://localhost:8080").unwrap();
        let content_type = |method: &str, params: serde_json::Value| {
            transport
                .build_request(method, &params, &HashMap::new(), false, &[])
                .unwrap()
                .headers()
                .get("content-type")
                .map(|v| v.to_str().unwrap().to_owned())
        };
        assert_eq!(
            content_type("SendMessage", serde_json::json!({})).as_deref(),
            Some("application/a2a+json")
        );
        assert_eq!(
            content_type("GetTask", serde_json::json!({"id": "t1"})),
            None
        );
        assert_eq!(
            content_type(
                "DeleteTaskPushNotificationConfig",
                serde_json::json!({"taskId": "t1", "id": "c1"})
            ),
            None
        );
    }

    #[test]
    fn build_request_includes_extra_headers() {
        let transport = RestTransport::new("http://localhost:8080").unwrap();
        let params = serde_json::json!({});
        let mut extra = HashMap::new();
        extra.insert("x-custom-header".to_string(), "custom-value".to_string());
        extra.insert("authorization".to_string(), "Bearer tok".to_string());
        let req = transport
            .build_request("SendMessage", &params, &extra, false, &[])
            .unwrap();
        assert_eq!(
            req.headers()
                .get("x-custom-header")
                .unwrap()
                .to_str()
                .unwrap(),
            "custom-value"
        );
        assert_eq!(
            req.headers()
                .get("authorization")
                .unwrap()
                .to_str()
                .unwrap(),
            "Bearer tok"
        );
    }

    #[test]
    fn build_request_unknown_method_returns_error() {
        let transport = RestTransport::new("http://localhost:8080").unwrap();
        let params = serde_json::json!({});
        let result =
            transport.build_request("NonExistentMethod", &params, &HashMap::new(), false, &[]);
        assert!(result.is_err());
        let err = result.unwrap_err();
        match err {
            ClientError::Transport(msg) => {
                assert!(msg.contains("no REST route"), "got: {msg}");
            }
            other => panic!("expected Transport error, got {other:?}"),
        }
    }

    #[test]
    fn build_uri_missing_path_param_returns_error() {
        let transport = RestTransport::new("http://localhost:8080").unwrap();
        let route = route_for("GetTask").unwrap();
        // GetTask requires "id" path param, but we don't provide it
        let params = serde_json::json!({"historyLength": 5});
        let result = transport.build_uri(&route, &params);
        assert!(result.is_err());
        let err = result.unwrap_err();
        match err {
            ClientError::Transport(msg) => {
                assert!(msg.contains("missing path parameter"), "got: {msg}");
            }
            other => panic!("expected Transport error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn execute_request_jsonrpc_error_response() {
        let response_body =
            r#"{"jsonrpc":"2.0","id":"1","error":{"code":-32603,"message":"internal error"}}"#;
        let addr = start_rest_server(200, "application/json", response_body).await;
        let url = format!("http://127.0.0.1:{}", addr.port());
        let transport = RestTransport::new(&url).unwrap();
        let result = transport
            .execute_request("GetTask", serde_json::json!({"id": "t1"}), &HashMap::new())
            .await;
        match result {
            Err(ClientError::Protocol(a2a_err)) => {
                assert!(
                    a2a_err.message.contains("internal error"),
                    "got: {}",
                    a2a_err.message
                );
            }
            other => panic!("expected Protocol error, got {other:?}"),
        }
    }

    /// Regression: REST unary responses are capped like JSON-RPC ones —
    /// previously `resp.collect()` buffered without bound.
    #[tokio::test]
    async fn execute_request_oversized_response_rejected() {
        let big = format!(r#"{{"pad":"{}"}}"#, "x".repeat(64 * 1024));
        let addr = start_rest_server(200, "application/json", big).await;
        let url = format!("http://127.0.0.1:{}", addr.port());
        let transport = RestTransport::new(&url)
            .unwrap()
            .with_max_response_size(1024);
        let result = transport
            .execute_request("GetTask", serde_json::json!({"id": "t1"}), &HashMap::new())
            .await;
        match result {
            Err(ClientError::Transport(msg)) => {
                assert!(msg.contains("too large"), "got: {msg}");
            }
            other => panic!("expected Transport 'too large' error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn execute_request_raw_json_fallback() {
        // A 200 response with plain JSON (not wrapped in JSON-RPC envelope)
        let response_body = r#"{"status":"ok","data":42}"#;
        let addr = start_rest_server(200, "application/json", response_body).await;
        let url = format!("http://127.0.0.1:{}", addr.port());
        let transport = RestTransport::new(&url).unwrap();
        let result = transport
            .execute_request("GetTask", serde_json::json!({"id": "t1"}), &HashMap::new())
            .await;
        let value = result.unwrap();
        assert_eq!(value["status"], "ok");
        assert_eq!(value["data"], 42);
    }

    #[tokio::test]
    async fn subscribe_post_body_serializes_last_seen_generation_as_protojson_string() {
        use a2a_protocol_types::params::TaskIdParams;
        use http_body_util::BodyExt as _;

        let transport = RestTransport::new("http://localhost:8080").unwrap();
        for gen_val in [0_i64, -1, i64::MIN, i64::MAX] {
            let req = transport
                .build_typed_request_with_method_override(
                    &crate::transport::TypedRequest::SubscribeToTask(
                        TaskIdParams::new("t1").with_last_seen_generation(gen_val),
                    ),
                    &HashMap::new(),
                    true,
                    &[],
                    Some(HttpMethod::Post),
                )
                .expect("build subscribe request");
            let bytes = req.into_body().collect().await.unwrap().to_bytes();
            let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                json["lastSeenGeneration"],
                serde_json::Value::String(gen_val.to_string()),
                "REST POST SubscribeToTask must emit ProtoJSON decimal string for {gen_val}, got: {json}"
            );
        }
    }
}
