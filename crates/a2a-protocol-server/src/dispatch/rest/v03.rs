// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A2A `v0.3.0` HTTP+JSON / REST (`/v1/...`) dispatcher (`compat-v0` feature).

use std::collections::HashMap;
use std::convert::Infallible;

use bytes::Bytes;
use http_body_util::combinators::BoxBody;

use a2a_protocol_types::compat::v03;
use a2a_protocol_types::compat::v03::rest as v03_rest;

use super::RestDispatcher;
use super::error_response::{error_json_response, not_found_response, server_error_to_response};
use super::params::Unreadable;
use super::query::{
    list_push_configs_params, parse_list_tasks_query, parse_query_param, parse_query_param_u32,
    percent_decode_path,
};
use super::response::{
    build_json_response, internal_error_response, json_ok_response, read_body_limited,
};
use super::span::HttpRoute;
use crate::handler::SendMessageResult;
use crate::rpc_span::refused;
use crate::streaming::build_sse_response;

type HttpResponse = hyper::Response<BoxBody<Bytes, Infallible>>;

/// Returns `true` if `path` is an A2A `v0.3.0` REST (`/v1/...`) route.
#[must_use]
pub(super) fn is_v03_rest_path(path: &str) -> bool {
    path == "/v1/card"
        || path.starts_with("/v1/message:")
        || path == "/v1/tasks"
        || path.starts_with("/v1/tasks/")
        || path.starts_with("/v1/task/")
}

impl RestDispatcher {
    /// Reads and parses a `v0.3.0` REST JSON request body (bounded &
    /// decompressed), admitting unreadable payloads through the interceptor
    /// chain before answering `400`.
    #[allow(clippy::result_large_err)]
    async fn read_v03_json_body<B>(
        &self,
        req: http::Request<B>,
        method: &str,
        headers: &HashMap<String, String>,
    ) -> Result<serde_json::Value, HttpResponse>
    where
        B: hyper::body::Body + Send + 'static,
        B::Data: bytes::Buf + Send,
        B::Error: Into<Box<dyn std::error::Error + Send + Sync>> + std::fmt::Display,
    {
        let encoding =
            crate::dispatch::compression::check_request_encoding(req.headers(), &self.config)
                .map_err(|(status, msg)| error_json_response(status, &msg))?;
        let raw_bytes = read_body_limited(
            req.into_body(),
            self.config.max_request_body_size,
            self.config.body_read_timeout,
        )
        .await
        .map_err(|(status, msg)| error_json_response(status, &msg))?;
        let body_bytes = crate::dispatch::compression::decompress_request_body(
            raw_bytes,
            encoding,
            self.config.max_request_body_size,
        )
        .map_err(|(status, msg)| error_json_response(status, &msg))?;

        if body_bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(serde_json::Value::Object(serde_json::Map::new()));
        }
        match serde_json::from_slice(&body_bytes) {
            Ok(val) => Ok(val),
            Err(err) => Err(Unreadable::not_json(&err)
                .answer(&self.handler, method, headers)
                .await),
        }
    }

    /// Dispatches an A2A `v0.3.0` REST request rooted at `/v1/...`.
    #[allow(clippy::too_many_lines, clippy::literal_string_with_formatting_args)]
    pub(super) async fn dispatch_v03_rest<B>(
        &self,
        req: http::Request<B>,
        method: &str,
        path: &str,
        query: &str,
        headers: &HashMap<String, String>,
    ) -> HttpResponse
    where
        B: hyper::body::Body + Send + 'static,
        B::Data: bytes::Buf + Send,
        B::Error: Into<Box<dyn std::error::Error + Send + Sync>> + std::fmt::Display,
    {
        let http = HttpRoute {
            method,
            tenant_in_path: false,
        };
        let subpath = path.strip_prefix("/v1").unwrap_or(path);

        match (method, subpath) {
            ("POST", "/message:send") => {
                return self
                    .call(
                        &http,
                        "SendMessage",
                        "/v1/message:send",
                        headers,
                        self.handle_v03_send(req, false, headers),
                    )
                    .await;
            }
            ("POST", "/message:stream") => {
                return self
                    .call(
                        &http,
                        "SendStreamingMessage",
                        "/v1/message:stream",
                        headers,
                        self.handle_v03_send(req, true, headers),
                    )
                    .await;
            }
            ("GET", "/card") => {
                return self
                    .call(
                        &http,
                        "GetExtendedAgentCard",
                        "/v1/card",
                        headers,
                        self.handle_v03_card(headers),
                    )
                    .await;
            }
            _ => {}
        }

        // Colon-action routes on tasks: /v1/tasks/{id}:cancel, /v1/tasks/{id}:subscribe.
        if let Some(rest) = subpath.strip_prefix("/tasks/")
            && let Some((id, action)) = rest.split_once(':')
            && !id.is_empty()
        {
            match (method, action) {
                ("POST", "cancel") => {
                    return self
                        .call(
                            &http,
                            "CancelTask",
                            "/v1/tasks/{id}:cancel",
                            headers,
                            self.handle_v03_cancel_task(id, headers),
                        )
                        .await;
                }
                ("POST" | "GET", "subscribe") => {
                    return self
                        .call(
                            &http,
                            "SubscribeToTask",
                            "/v1/tasks/{id}:subscribe",
                            headers,
                            self.handle_v03_subscribe(id, headers),
                        )
                        .await;
                }
                _ => {}
            }
        }

        let segments = super::path_segments(subpath);
        match (method, segments.as_slice()) {
            ("GET", ["tasks"]) => {
                self.call(
                    &http,
                    "ListTasks",
                    "/v1/tasks",
                    headers,
                    self.handle_v03_list_tasks(query, headers),
                )
                .await
            }
            ("GET", ["tasks", id]) => {
                self.call(
                    &http,
                    "GetTask",
                    "/v1/tasks/{id}",
                    headers,
                    self.handle_v03_get_task(id, query, headers),
                )
                .await
            }
            ("POST", ["tasks" | "task", task_id, "pushNotificationConfigs"]) => {
                self.call(
                    &http,
                    "CreateTaskPushNotificationConfig",
                    "/v1/tasks/{task_id}/pushNotificationConfigs",
                    headers,
                    self.handle_v03_create_push_config(req, task_id, query, headers),
                )
                .await
            }
            ("GET", ["tasks" | "task", task_id, "pushNotificationConfigs"]) => {
                self.call(
                    &http,
                    "ListTaskPushNotificationConfigs",
                    "/v1/tasks/{task_id}/pushNotificationConfigs",
                    headers,
                    self.handle_v03_list_push_configs(task_id, query, headers),
                )
                .await
            }
            (
                "GET",
                [
                    "tasks" | "task",
                    task_id,
                    "pushNotificationConfigs",
                    config_id,
                ],
            ) => {
                self.call(
                    &http,
                    "GetTaskPushNotificationConfig",
                    "/v1/tasks/{task_id}/pushNotificationConfigs/{config_id}",
                    headers,
                    self.handle_v03_get_push_config(task_id, config_id, headers),
                )
                .await
            }
            (
                "DELETE",
                [
                    "tasks" | "task",
                    task_id,
                    "pushNotificationConfigs",
                    config_id,
                ],
            ) => {
                self.call(
                    &http,
                    "DeleteTaskPushNotificationConfig",
                    "/v1/tasks/{task_id}/pushNotificationConfigs/{config_id}",
                    headers,
                    self.handle_v03_delete_push_config(task_id, config_id, headers),
                )
                .await
            }
            _ => refused(not_found_response()),
        }
    }

    async fn handle_v03_send<B>(
        &self,
        req: http::Request<B>,
        streaming: bool,
        headers: &HashMap<String, String>,
    ) -> HttpResponse
    where
        B: hyper::body::Body + Send + 'static,
        B::Data: bytes::Buf + Send,
        B::Error: Into<Box<dyn std::error::Error + Send + Sync>> + std::fmt::Display,
    {
        let method = if streaming {
            "SendStreamingMessage"
        } else {
            "SendMessage"
        };
        let raw = match self.read_v03_json_body(req, method, headers).await {
            Ok(v) => v,
            Err(resp) => return resp,
        };
        let params = match v03_rest::send_params_from_rest_json(&raw) {
            Ok(p) => p,
            Err(err) => {
                return Unreadable::violation(err.field, &err.reason)
                    .answer(&self.handler, method, headers)
                    .await;
            }
        };
        match self
            .handler
            .on_send_message(params, streaming, Some(headers))
            .await
        {
            Ok(SendMessageResult::Response(resp)) => {
                json_ok_response(&v03_rest::send_response_to_rest_json(&resp))
            }
            Ok(SendMessageResult::Stream(reader)) => build_sse_response(
                reader,
                Some(self.config.sse_keep_alive_interval),
                Some(self.config.sse_channel_capacity),
                None,
            ),
            Err(e) => server_error_to_response(&e),
        }
    }

    async fn handle_v03_get_task(
        &self,
        id: &str,
        query: &str,
        headers: &HashMap<String, String>,
    ) -> HttpResponse {
        let id = percent_decode_path(id);
        let history_length = match parse_query_param_u32(query, "historyLength") {
            Ok(Some(v)) => Some(v),
            Ok(None) => match parse_query_param_u32(query, "history_length") {
                Ok(v) => v,
                Err(e) => return self.refuse_unreadable("GetTask", headers, e).await,
            },
            Err(e) => return self.refuse_unreadable("GetTask", headers, e).await,
        };
        let mut params = a2a_protocol_types::params::TaskQueryParams::new(id);
        params.history_length = history_length;
        match self.handler.on_get_task(params, Some(headers)).await {
            Ok(task) => json_ok_response(&v03_rest::task_to_rest_json(&task)),
            Err(e) => server_error_to_response(&e),
        }
    }

    async fn handle_v03_list_tasks(
        &self,
        query: &str,
        headers: &HashMap<String, String>,
    ) -> HttpResponse {
        let params = match parse_list_tasks_query(query, None) {
            Ok(params) => params,
            Err(e) => return self.refuse_unreadable("ListTasks", headers, e).await,
        };
        match self.handler.on_list_tasks(params, Some(headers)).await {
            Ok(result) => json_ok_response(&v03_rest::task_list_to_rest_json(&result)),
            Err(e) => server_error_to_response(&e),
        }
    }

    async fn handle_v03_cancel_task(
        &self,
        id: &str,
        headers: &HashMap<String, String>,
    ) -> HttpResponse {
        let id = percent_decode_path(id);
        let params = a2a_protocol_types::params::CancelTaskParams::new(id);
        match self.handler.on_cancel_task(params, Some(headers)).await {
            Ok(task) => json_ok_response(&v03_rest::task_to_rest_json(&task)),
            Err(e) => server_error_to_response(&e),
        }
    }

    async fn handle_v03_subscribe(
        &self,
        id: &str,
        headers: &HashMap<String, String>,
    ) -> HttpResponse {
        let id = percent_decode_path(id);
        let params = a2a_protocol_types::params::TaskIdParams::new(id);
        match self
            .handler
            .on_subscribe_to_task(params, Some(headers))
            .await
        {
            Ok(reader) => build_sse_response(
                reader,
                Some(self.config.sse_keep_alive_interval),
                Some(self.config.sse_channel_capacity),
                None,
            ),
            Err(e) => server_error_to_response(&e),
        }
    }

    async fn handle_v03_create_push_config<B>(
        &self,
        req: http::Request<B>,
        task_id: &str,
        query: &str,
        headers: &HashMap<String, String>,
    ) -> HttpResponse
    where
        B: hyper::body::Body + Send + 'static,
        B::Data: bytes::Buf + Send,
        B::Error: Into<Box<dyn std::error::Error + Send + Sync>> + std::fmt::Display,
    {
        let task_id = percent_decode_path(task_id);
        let method = "CreateTaskPushNotificationConfig";
        let raw = match self.read_v03_json_body(req, method, headers).await {
            Ok(v) => v,
            Err(resp) => return resp,
        };
        let mut cfg = match v03_rest::create_push_config_from_rest_json(&raw, &task_id) {
            Ok(c) => c,
            Err(err) => {
                return Unreadable::violation(err.field, &err.reason)
                    .answer(&self.handler, method, headers)
                    .await;
            }
        };
        if cfg.id.as_deref().is_none_or(str::is_empty) {
            cfg.id = parse_query_param(query, "configId")
                .or_else(|| parse_query_param(query, "config_id"))
                .filter(|s| !s.is_empty());
        }
        match self.handler.on_create_push_config(cfg, Some(headers)).await {
            Ok(saved) => json_ok_response(&v03_rest::push_config_to_rest_json(&saved)),
            Err(e) => server_error_to_response(&e),
        }
    }

    async fn handle_v03_get_push_config(
        &self,
        task_id: &str,
        config_id: &str,
        headers: &HashMap<String, String>,
    ) -> HttpResponse {
        let task_id = percent_decode_path(task_id);
        let config_id = percent_decode_path(config_id);
        let params = a2a_protocol_types::params::GetPushConfigParams::new(task_id, config_id);
        match self
            .handler
            .on_get_push_config(params.clone(), Some(headers))
            .await
        {
            Ok(cfg) => json_ok_response(&v03_rest::push_config_to_rest_json(&cfg)),
            Err(err)
                if err.to_a2a_error().code
                    == a2a_protocol_types::error::ErrorCode::TaskNotFound
                    && params.id == "default" =>
            {
                match self
                    .handler
                    .on_list_push_configs(&params.task_id, params.tenant.as_deref(), Some(headers))
                    .await
                {
                    Ok(configs) if !configs.is_empty() => {
                        json_ok_response(&v03_rest::push_config_to_rest_json(&configs[0]))
                    }
                    Ok(_) => server_error_to_response(&err),
                    Err(list_err) => server_error_to_response(&list_err),
                }
            }
            Err(e) => server_error_to_response(&e),
        }
    }

    async fn handle_v03_list_push_configs(
        &self,
        task_id: &str,
        query: &str,
        headers: &HashMap<String, String>,
    ) -> HttpResponse {
        let mut params = match list_push_configs_params(task_id, query, None) {
            Ok(p) => p,
            Err(e) => {
                return self
                    .refuse_unreadable("ListTaskPushNotificationConfigs", headers, e)
                    .await;
            }
        };
        if params.page_size.is_none() {
            match parse_query_param_u32(query, "page_size") {
                Ok(ps) => params.page_size = ps,
                Err(e) => {
                    return self
                        .refuse_unreadable("ListTaskPushNotificationConfigs", headers, e)
                        .await;
                }
            }
        }
        if params.page_token.is_none() {
            params.page_token = parse_query_param(query, "page_token").filter(|t| !t.is_empty());
        }
        match self
            .handler
            .on_list_push_configs_page(&params, Some(headers))
            .await
        {
            Ok(resp) => json_ok_response(&v03_rest::list_push_response_to_rest_json(&resp)),
            Err(e) => server_error_to_response(&e),
        }
    }

    async fn handle_v03_delete_push_config(
        &self,
        task_id: &str,
        config_id: &str,
        headers: &HashMap<String, String>,
    ) -> HttpResponse {
        let task_id = percent_decode_path(task_id);
        let config_id = percent_decode_path(config_id);
        let params = a2a_protocol_types::params::DeletePushConfigParams::new(task_id, config_id);
        match self
            .handler
            .on_delete_push_config(params, Some(headers))
            .await
        {
            Ok(()) => json_ok_response(&serde_json::json!({})),
            Err(e) => server_error_to_response(&e),
        }
    }

    async fn handle_v03_card(&self, headers: &HashMap<String, String>) -> HttpResponse {
        match self
            .handler
            .on_get_extended_agent_card_for_tenant(None, Some(headers))
            .await
        {
            Ok(card) => v03_extended_card_response(&card, headers),
            Err(e) => server_error_to_response(&e),
        }
    }
}

/// Serializes an extended Agent Card in strict `v0.3.0` JSON with `ETag` and
/// conditional `304 Not Modified` handling.
fn v03_extended_card_response(
    card: &a2a_protocol_types::AgentCard,
    headers: &HashMap<String, String>,
) -> HttpResponse {
    let val = v03::card::agent_card_to_v03_json(card);
    let Ok((body, etag)) = crate::agent_card::caching::value_body_and_etag(&val) else {
        return internal_error_response();
    };
    let not_modified = headers
        .get("if-none-match")
        .is_some_and(|inm| crate::agent_card::caching::etag_matches(inm, &etag));
    let mut resp = if not_modified {
        let mut resp = build_json_response(304, Vec::new());
        resp.headers_mut().remove(hyper::header::CONTENT_TYPE);
        resp
    } else {
        build_json_response(200, body)
    };
    let h = resp.headers_mut();
    h.insert(
        hyper::header::CACHE_CONTROL,
        hyper::header::HeaderValue::from_static("private, no-cache"),
    );
    h.insert(
        hyper::header::VARY,
        hyper::header::HeaderValue::from_static("Authorization"),
    );
    if let Ok(v) = hyper::header::HeaderValue::from_str(&etag) {
        h.insert(hyper::header::ETAG, v);
    }
    resp
}
