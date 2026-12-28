// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A2A `v0.3.0` JSON-RPC 2.0 request dispatch and response translation
//! (`compat-v0` feature).

use std::collections::HashMap;
use std::convert::Infallible;

use bytes::Bytes;
use http_body_util::combinators::BoxBody;

use a2a_protocol_types::compat::v03;
use a2a_protocol_types::error::{A2aError, ErrorCode};
use a2a_protocol_types::jsonrpc::JsonRpcId;
use http_body_util::{BodyExt, Full};

use super::JsonRpcDispatcher;
use super::response::{
    RawJsonRpcRequest, error_response, error_response_bytes, json_response, success_response,
    success_response_bytes,
};
use crate::error::ServerError;
use crate::handler::SendMessageResult;
use crate::streaming::build_sse_response;

impl JsonRpcDispatcher {
    /// Parses raw JSON-RPC `params` as a `serde_json::Value` and runs a `v0.3.0`
    /// translator, admitting unreadable payloads through the interceptor chain
    /// before returning `-32602 InvalidParams`.
    async fn parse_v03<T>(
        &self,
        rpc_req: &RawJsonRpcRequest<'_>,
        headers: Option<&HashMap<String, String>>,
        allow_empty: bool,
        translate: impl FnOnce(&serde_json::Value) -> a2a_protocol_types::compat::CompatResult<T>,
    ) -> Result<T, ServerError> {
        let value = match rpc_req.params {
            Some(raw) => match serde_json::from_str::<serde_json::Value>(raw.get()) {
                Ok(serde_json::Value::Null) if allow_empty => {
                    serde_json::Value::Object(serde_json::Map::new())
                }
                Ok(v) => v,
                Err(err) => {
                    return Err(self
                        .handler
                        .refuse_unreadable(
                            &rpc_req.method,
                            headers,
                            ServerError::InvalidParams(format!("invalid params: {err}")),
                        )
                        .await);
                }
            },
            None if allow_empty => serde_json::Value::Object(serde_json::Map::new()),
            None => {
                return Err(self
                    .handler
                    .refuse_unreadable(
                        &rpc_req.method,
                        headers,
                        ServerError::InvalidParams("missing required params".into()),
                    )
                    .await);
            }
        };

        match translate(&value) {
            Ok(parsed) => Ok(parsed),
            Err(err) => Err(self
                .handler
                .refuse_unreadable(
                    &rpc_req.method,
                    headers,
                    ServerError::InvalidField {
                        field: err.field.to_owned(),
                        message: err.to_string(),
                    },
                )
                .await),
        }
    }

    /// Dispatches a single HTTP JSON-RPC request using A2A `v0.3.0` method
    /// names and payload shapes.
    pub(super) async fn dispatch_v03_http(
        &self,
        id: JsonRpcId,
        rpc_req: &RawJsonRpcRequest<'_>,
        headers: &HashMap<String, String>,
    ) -> hyper::Response<BoxBody<Bytes, Infallible>> {
        match rpc_req.method.as_ref() {
            "message/stream" => {
                let call = async {
                    let params = self
                        .parse_v03(
                            rpc_req,
                            Some(headers),
                            false,
                            v03::send_params_from_v03_json,
                        )
                        .await?;
                    self.handler
                        .on_send_message(params, true, Some(headers))
                        .await
                };
                self.rpc_span(rpc_req, headers)
                    .run_with(call, |out| match out {
                        Ok(SendMessageResult::Response(resp)) => {
                            let body = v03::send_response_to_v03_json(&resp);
                            success_response(id, &body)
                        }
                        Ok(SendMessageResult::Stream(reader)) => build_sse_response(
                            reader,
                            Some(self.config.sse_keep_alive_interval),
                            Some(self.config.sse_channel_capacity),
                            Some(id),
                        ),
                        Err(e) => v03_streaming_error_response(id, &e, headers),
                    })
                    .await
            }
            "tasks/resubscribe" => {
                let call = async {
                    let params = self
                        .parse_v03(
                            rpc_req,
                            Some(headers),
                            false,
                            v03::resubscribe_params_from_v03_json,
                        )
                        .await?;
                    self.handler
                        .on_subscribe_to_task(params, Some(headers))
                        .await
                };
                self.rpc_span(rpc_req, headers)
                    .run_with(call, |out| match out {
                        Ok(reader) => build_sse_response(
                            reader,
                            Some(self.config.sse_keep_alive_interval),
                            Some(self.config.sse_channel_capacity),
                            Some(id),
                        ),
                        Err(e) => v03_streaming_error_response(id, &e, headers),
                    })
                    .await
            }
            _ => match self
                .rpc_span(rpc_req, headers)
                .run(self.call_v03(id.clone(), rpc_req, headers))
                .await
            {
                Ok(body) => json_response(200, body),
                Err(e) => error_response(id, &e),
            },
        }
    }

    /// Executes a single non-streaming A2A `v0.3.0` JSON-RPC call (used for
    /// both standalone requests and batch items).
    #[allow(clippy::too_many_lines)]
    pub(super) async fn call_v03(
        &self,
        id: JsonRpcId,
        rpc_req: &RawJsonRpcRequest<'_>,
        headers: &HashMap<String, String>,
    ) -> Result<Vec<u8>, ServerError> {
        let headers = Some(headers);
        match rpc_req.method.as_ref() {
            "message/send" => {
                let params = self
                    .parse_v03(rpc_req, headers, false, v03::send_params_from_v03_json)
                    .await?;
                match self.handler.on_send_message(params, false, headers).await? {
                    SendMessageResult::Response(resp) => {
                        let body = v03::send_response_to_v03_json(&resp);
                        Ok(success_response_bytes(id, &body))
                    }
                    SendMessageResult::Stream(_) => {
                        Err(ServerError::Internal("unexpected stream response".into()))
                    }
                }
            }
            "message/stream" => Err(ServerError::UnsupportedOperation(
                "message/stream not supported in batch requests".into(),
            )),
            "tasks/resubscribe" => Err(ServerError::UnsupportedOperation(
                "tasks/resubscribe not supported in batch requests".into(),
            )),
            "tasks/get" => {
                let params = self
                    .parse_v03(
                        rpc_req,
                        headers,
                        false,
                        v03::task_query_params_from_v03_json,
                    )
                    .await?;
                let task = self.handler.on_get_task(params, headers).await?;
                let body = v03::task_to_v03_json(&task);
                Ok(success_response_bytes(id, &body))
            }
            "tasks/cancel" => {
                let params = self
                    .parse_v03(rpc_req, headers, false, v03::cancel_params_from_v03_json)
                    .await?;
                let task = self.handler.on_cancel_task(params, headers).await?;
                let body = v03::task_to_v03_json(&task);
                Ok(success_response_bytes(id, &body))
            }
            "tasks/pushNotificationConfig/set" => {
                let config = self
                    .parse_v03(rpc_req, headers, false, v03::push_config_from_v03_json)
                    .await?;
                let saved = self.handler.on_create_push_config(config, headers).await?;
                let body = v03::push_config_to_v03_json(&saved);
                Ok(success_response_bytes(id, &body))
            }
            "tasks/pushNotificationConfig/get" => {
                let params = self
                    .parse_v03(rpc_req, headers, false, v03::get_push_params_from_v03_json)
                    .await?;
                let cfg = if params.id.is_empty() {
                    // A2A v0.3.0 allows omitting `pushNotificationConfigId` on
                    // `tasks/pushNotificationConfig/get` (resolving the task's
                    // single/first configured webhook).
                    let configs = self
                        .handler
                        .on_list_push_configs(&params.task_id, params.tenant.as_deref(), headers)
                        .await?;
                    configs.into_iter().next().ok_or_else(|| {
                        ServerError::Protocol(A2aError::task_not_found(format!(
                            "no push notification config found for task {}",
                            params.task_id
                        )))
                    })?
                } else {
                    match self
                        .handler
                        .on_get_push_config(params.clone(), headers)
                        .await
                    {
                        Ok(cfg) => cfg,
                        Err(err)
                            if err.to_a2a_error().code == ErrorCode::TaskNotFound
                                && params.id == "default" =>
                        {
                            // A2A v0.3.0 clients (including a2a-tck@0.3.0.beta6)
                            // may query `pushNotificationConfigId: "default"`
                            // after creating a config without an explicit id.
                            let configs = self
                                .handler
                                .on_list_push_configs(
                                    &params.task_id,
                                    params.tenant.as_deref(),
                                    headers,
                                )
                                .await?;
                            configs.into_iter().next().ok_or(err)?
                        }
                        Err(err) => return Err(err),
                    }
                };
                let body = v03::push_config_to_v03_json(&cfg);
                Ok(success_response_bytes(id, &body))
            }
            "tasks/pushNotificationConfig/list" => {
                let params = self
                    .parse_v03(rpc_req, headers, false, v03::list_push_params_from_v03_json)
                    .await?;
                let resp = self
                    .handler
                    .on_list_push_configs_page(&params, headers)
                    .await?;
                let items: Vec<serde_json::Value> = resp
                    .configs
                    .iter()
                    .map(v03::push_config_to_v03_json)
                    .collect();
                Ok(success_response_bytes(id, &serde_json::Value::Array(items)))
            }
            "tasks/pushNotificationConfig/delete" => {
                let params = self
                    .parse_v03(
                        rpc_req,
                        headers,
                        false,
                        v03::delete_push_params_from_v03_json,
                    )
                    .await?;
                self.handler.on_delete_push_config(params, headers).await?;
                Ok(success_response_bytes(id, &serde_json::Value::Null))
            }
            "agent/getAuthenticatedExtendedCard" => {
                // `agent/getAuthenticatedExtendedCard` takes no required params.
                self.parse_v03(rpc_req, headers, true, |val| {
                    if val.is_object() {
                        Ok(())
                    } else {
                        Err(a2a_protocol_types::compat::CompatError::new(
                            a2a_protocol_types::ProtocolVersion::V0_3,
                            "params",
                            "expected JSON object or omitted params",
                        ))
                    }
                })
                .await?;
                let card = self
                    .handler
                    .on_get_extended_agent_card_for_tenant(None, headers)
                    .await?;
                let body = v03::card::agent_card_to_v03_json(&card);
                Ok(success_response_bytes(id, &body))
            }
            other => Err(ServerError::MethodNotFound(other.to_owned())),
        }
    }
}

/// Formats an error raised before a `v0.3.0` JSON-RPC stream starts.
///
/// Official A2A `v0.3.0` servers (`a2a-python`, `a2a-go`) and clients
/// (`a2a-tck@0.3.0.beta6`) expect `Content-Type: text/event-stream` carrying a
/// single JSON-RPC error `data:` frame when the caller negotiated SSE via
/// `Accept: text/event-stream`. Auth rejections (`401`/`403`), unsupported
/// streaming (`-32004`), and plain `application/json` callers keep the
/// standard JSON-RPC HTTP response.
fn v03_streaming_error_response(
    id: JsonRpcId,
    err: &ServerError,
    headers: &HashMap<String, String>,
) -> hyper::Response<BoxBody<Bytes, Infallible>> {
    let wants_sse = headers
        .get("accept")
        .is_some_and(|v| v.to_ascii_lowercase().contains("text/event-stream"));
    if !wants_sse
        || err.auth_rejection().is_some()
        || err.to_a2a_error().code == a2a_protocol_types::error::ErrorCode::UnsupportedOperation
    {
        return error_response(id, err);
    }

    let json_bytes = error_response_bytes(id, err);
    let mut sse_body = Vec::with_capacity(json_bytes.len() + 8);
    sse_body.extend_from_slice(b"data: ");
    sse_body.extend_from_slice(&json_bytes);
    sse_body.extend_from_slice(b"\n\n");
    let len = sse_body.len();
    let mut resp = hyper::Response::builder()
        .status(200)
        .header("content-type", "text/event-stream")
        .header("cache-control", "no-cache")
        .header("content-length", len.to_string())
        .header(
            a2a_protocol_types::A2A_VERSION_HEADER,
            a2a_protocol_types::ProtocolVersion::V0_3.as_str(),
        )
        .body(Full::new(Bytes::from(sse_body)).boxed())
        .unwrap_or_else(|_| hyper::Response::new(Full::new(Bytes::new()).boxed()));
    if let Some(delay) = err.retry_after() {
        resp.headers_mut().insert(
            hyper::header::RETRY_AFTER,
            hyper::header::HeaderValue::from(delay.as_secs()),
        );
    }
    resp
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::Duration;

    use a2a_protocol_types::error::A2aError;

    use super::*;

    #[test]
    fn streaming_error_handles_protocol_unsupported_operation_and_retry_after() {
        let mut headers = HashMap::new();
        headers.insert("accept".to_owned(), "text/event-stream".to_owned());

        let proto_unsup = ServerError::Protocol(A2aError::unsupported_operation("no stream"));
        let resp = v03_streaming_error_response(Some(serde_json::json!(1)), &proto_unsup, &headers);
        assert_eq!(
            resp.headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some("application/json"),
            "Protocol(UnsupportedOperation) must stay plain JSON, not text/event-stream"
        );

        let rate_limited =
            ServerError::Protocol(A2aError::rate_limited("slow down", Duration::from_secs(7)));
        let resp =
            v03_streaming_error_response(Some(serde_json::json!(2)), &rate_limited, &headers);
        assert_eq!(
            resp.headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some("text/event-stream")
        );
        assert_eq!(
            resp.headers()
                .get(hyper::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()),
            Some("7"),
            "Retry-After must be preserved on v0.3 SSE pre-stream error responses"
        );
    }
}
