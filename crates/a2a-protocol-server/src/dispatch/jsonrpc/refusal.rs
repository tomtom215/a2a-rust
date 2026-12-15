// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Answering a JSON-RPC request refused before it named a method: a body
//! that is not JSON (-32700), JSON that is not a Request object (-32600),
//! or an error found before routing, such as an unsupported `Content-Type`
//! or `A2A-Version` — each recorded as a failed call.

use std::convert::Infallible;

use bytes::Bytes;
use http_body_util::combinators::BoxBody;

use a2a_protocol_types::error::ErrorCode;
use a2a_protocol_types::jsonrpc::JsonRpcErrorResponse;

use super::JsonRpcDispatcher;
use super::notification::{is_notification, no_content};
use super::response::{
    error_response, invalid_request_response, json_response, parse_error_response,
};
use crate::error::ServerError;

impl JsonRpcDispatcher {
    /// Answers a request already refused on its headers (`Content-Type` or
    /// `A2A-Version`) without buffering up to `max_request_body_size` (4 MiB).
    ///
    /// If `Content-Length` already exceeds the 64 KiB ID-extraction cap, no
    /// body bytes are read; otherwise at most `min(max_request_body_size, 64 KiB)`
    /// bytes are read within 5 s so ordinary JSON-RPC requests and batches still
    /// echo their `id`s per JSON-RPC 2.0 §5.
    pub(super) async fn refuse_headers<B>(
        &self,
        started: std::time::Instant,
        req: http::Request<B>,
        err: &ServerError,
    ) -> http::Response<BoxBody<Bytes, Infallible>>
    where
        B: hyper::body::Body + Send + 'static,
        B::Data: bytes::Buf + Send,
        B::Error: Into<Box<dyn std::error::Error + Send + Sync>> + std::fmt::Display,
    {
        const MAX_REFUSED_BODY_ID_BYTES: usize = 64 * 1024;
        const MAX_REFUSED_BODY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
        let cap = self
            .config
            .max_request_body_size
            .min(MAX_REFUSED_BODY_ID_BYTES);
        let declared_too_big = req
            .headers()
            .get(hyper::header::CONTENT_LENGTH)
            .is_some_and(|v| {
                v.to_str()
                    .ok()
                    .and_then(|s| s.trim().parse::<usize>().ok())
                    .is_none_or(|len| len > cap)
            });
        if declared_too_big {
            return self.refuse(started, err);
        }
        let Ok(body_bytes) = super::response::read_body_limited(
            req.into_body(),
            cap,
            self.config.body_read_timeout.min(MAX_REFUSED_BODY_TIMEOUT),
        )
        .await
        else {
            return self.refuse(started, err);
        };
        self.refuse_with_ids(started, &body_bytes, err)
    }

    /// Answers a request refused before it named a method, and records it
    /// as a failed call (audit O11).
    pub(super) fn refuse(
        &self,
        started: std::time::Instant,
        err: &ServerError,
    ) -> hyper::Response<BoxBody<Bytes, Infallible>> {
        self.record_unrouted(started, err.to_a2a_error().code);
        error_response(None, err)
    }

    /// [`refuse`](Self::refuse) for a request refused on its headers (its
    /// `Content-Type` or `A2A-Version`), answered with the id of each
    /// request `body` holds: JSON-RPC 2.0 §5 has the response id be the
    /// request's, null only when it cannot be read, and a batch gets one
    /// error per request. Until 2026-10-13 both were refused before the
    /// body was read, so every such refusal answered null and a batch one
    /// object. A batch beyond `max_batch_size` still gets one, as it would
    /// with a supported version: one answer per item would let a body of
    /// `{}`s buy a response 94 times its size. A notification is refused
    /// without an answer (JSON-RPC 2.0 §4.1, audit register R21).
    pub(super) fn refuse_with_ids(
        &self,
        started: std::time::Instant,
        body: &[u8],
        err: &ServerError,
    ) -> hyper::Response<BoxBody<Bytes, Infallible>> {
        // An id that is not a string or number cannot be echoed (JSON-RPC
        // 2.0 §4), as the dispatcher refuses it.
        let id_of = |request: &serde_json::Value| {
            request
                .get("id")
                .filter(|id| id.is_string() || id.is_number())
                .cloned()
        };
        match serde_json::from_slice::<serde_json::Value>(body) {
            Ok(serde_json::Value::Array(batch))
                if !batch.is_empty() && batch.len() <= self.config.max_batch_size =>
            {
                let error = err.to_a2a_error();
                let answers: Vec<_> = batch
                    .iter()
                    .filter_map(|request| {
                        self.record_unrouted(started, error.code);
                        (!is_notification(request)).then(|| {
                            JsonRpcErrorResponse::new(
                                id_of(request),
                                crate::streaming::sse::jsonrpc_error_from(&error),
                            )
                        })
                    })
                    .collect();
                if answers.is_empty() {
                    return no_content();
                }
                json_response(200, serde_json::to_vec(&answers).unwrap_or_default())
            }
            Ok(request) => {
                self.record_unrouted(started, err.to_a2a_error().code);
                if is_notification(&request) {
                    return no_content();
                }
                error_response(id_of(&request), err)
            }
            Err(_) => self.refuse(started, err),
        }
    }

    /// [`refuse`](Self::refuse) for a body that is not a JSON-RPC request.
    pub(super) fn refuse_unparsed(
        &self,
        started: std::time::Instant,
        message: &str,
    ) -> hyper::Response<BoxBody<Bytes, Infallible>> {
        self.record_unrouted(started, ErrorCode::ParseError);
        parse_error_response(None, message)
    }

    /// [`refuse`](Self::refuse) for a body that is JSON but not a valid
    /// Request object: JSON-RPC 2.0's Invalid Request (-32600), where
    /// [`refuse_unparsed`](Self::refuse_unparsed) is for a body that is not
    /// JSON at all. Until 2026-09-25 every such body was answered -32700.
    pub(super) fn refuse_invalid(
        &self,
        started: std::time::Instant,
        message: &str,
    ) -> hyper::Response<BoxBody<Bytes, Infallible>> {
        self.refuse_invalid_with_id(started, None, message)
    }

    /// [`refuse_invalid`](Self::refuse_invalid) echoing a valid string/number
    /// `id` detected on the malformed Request object per JSON-RPC 2.0 §5.
    pub(super) fn refuse_invalid_with_id(
        &self,
        started: std::time::Instant,
        id: a2a_protocol_types::jsonrpc::JsonRpcId,
        message: &str,
    ) -> hyper::Response<BoxBody<Bytes, Infallible>> {
        self.record_unrouted(started, ErrorCode::InvalidRequest);
        invalid_request_response(id, message)
    }

    pub(super) fn record_unrouted(&self, started: std::time::Instant, code: ErrorCode) {
        crate::rpc_span::record_unrouted(
            &*self.handler,
            crate::rpc_span::RpcSystem::JsonRpc,
            started,
            &code.as_i32().to_string(),
        );
    }
}
