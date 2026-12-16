// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What the JSON-RPC dispatcher answers before it reads a body as JSON-RPC:
//! a CORS preflight, the agent card and the probes.

use std::convert::Infallible;

use bytes::Bytes;
use http_body_util::{BodyExt as _, Full, combinators::BoxBody};

use super::JsonRpcDispatcher;
use super::response::json_response;

/// Synchronous classification of non-RPC requests so `&http::Request<B>` is
/// never held across an `.await` point (allowing `!Sync` request bodies such
/// as `axum::body::Body` and `hyper::body::Incoming` to produce `Send` futures).
pub(super) enum BeforeRpcAction {
    /// Proceed to JSON-RPC dispatch.
    Proceed,
    /// Answer immediately with no further async work.
    Immediate(http::Response<BoxBody<Bytes, Infallible>>),
    /// Compress and finish a well-known Agent Card response.
    Card {
        call: crate::rpc_span::CardCall,
        resp: http::Response<BoxBody<Bytes, Infallible>>,
        negotiated: super::super::compression::NegotiatedEncoding,
        is_head: bool,
    },
    /// Probe `/health`, `/ready`, or `/load` (may await `handler.readiness()`).
    Probe {
        method: hyper::Method,
        path: String,
        origin: Option<String>,
    },
}

impl JsonRpcDispatcher {
    /// Synchronously inspects `req` before JSON-RPC body parsing without
    /// holding a borrow of `req` across any `.await` point.
    pub(super) fn classify_before_rpc<B: hyper::body::Body>(
        &self,
        req: &http::Request<B>,
    ) -> BeforeRpcAction {
        let request_origin = req
            .headers()
            .get(hyper::header::ORIGIN)
            .and_then(|v| v.to_str().ok());

        // Handle CORS preflight requests.
        if req.method() == "OPTIONS" {
            let resp = if let Some(ref cors) = self.cors {
                cors.preflight_response_for(request_origin)
            } else {
                json_response(204, Vec::new())
            };
            return BeforeRpcAction::Immediate(resp);
        }

        // Serve the agent card at the well-known discovery paths AND root
        // `GET|HEAD /` (while `POST /` continues to JSON-RPC dispatch).
        if super::super::well_known::is_card_path(req.uri().path(), &self.config.supported_versions)
            || super::super::well_known::is_root_card_request(req.method(), req.uri().path())
        {
            let call = crate::rpc_span::CardCall::start(
                self.handler.inbound_trace_policy,
                req,
                super::super::card_connection(req.extensions()),
            );
            let is_head = *req.method() == hyper::Method::HEAD;
            let negotiated =
                super::super::compression::negotiate_response_encoding(req.headers(), &self.config);
            let mut resp = self.card_handler.as_ref().map_or_else(
                || {
                    const MISSING_CARD_BODY: &[u8] = br#"{"error":"agent card not configured"}"#;
                    let mut resp = json_response(404, MISSING_CARD_BODY.to_vec());
                    resp.headers_mut().insert(
                        hyper::header::CONTENT_LENGTH,
                        hyper::header::HeaderValue::from(MISSING_CARD_BODY.len()),
                    );
                    resp
                },
                |h| {
                    h.select(req)
                        .handle_with_body(req)
                        .map(http_body_util::BodyExt::boxed)
                },
            );
            if let Some(ref cors) = self.cors {
                cors.apply_headers_for(&mut resp, request_origin);
            }
            return BeforeRpcAction::Card {
                call,
                resp,
                negotiated,
                is_head,
            };
        }

        // Serve the AI Catalog at `/.well-known/ai-catalog.json`.
        if req.uri().path() == super::super::well_known::AI_CATALOG_PATH {
            let is_head = *req.method() == hyper::Method::HEAD;
            let mut resp = self.catalog_handler.as_ref().map_or_else(
                || {
                    const MISSING_BODY: &[u8] = br#"{"error":"ai catalog not configured"}"#;
                    json_response(404, MISSING_BODY.to_vec())
                },
                |h| {
                    let out = if is_head {
                        h.handle(req)
                    } else {
                        h.handle_with_body(req)
                    };
                    out.map(http_body_util::BodyExt::boxed)
                },
            );
            if let Some(ref cors) = self.cors {
                cors.apply_headers_for(&mut resp, request_origin);
            }
            return BeforeRpcAction::Immediate(resp);
        }

        // The probes, as the HTTP+JSON dispatcher answers them (DEC-11).
        // Until 2026-11-29 this dispatcher answered a `GET` with a JSON-RPC
        // error, and the book told the reader to route the paths in front.
        if matches!(*req.method(), hyper::Method::GET | hyper::Method::HEAD)
            && matches!(req.uri().path(), "/health" | "/ready" | "/load")
        {
            return BeforeRpcAction::Probe {
                method: req.method().clone(),
                path: req.uri().path().to_owned(),
                origin: request_origin.map(ToOwned::to_owned),
            };
        }

        BeforeRpcAction::Proceed
    }

    /// Completes any async work required by [`classify_before_rpc`](Self::classify_before_rpc).
    pub(super) async fn finish_before_rpc(
        &self,
        action: BeforeRpcAction,
    ) -> Option<http::Response<BoxBody<Bytes, Infallible>>> {
        match action {
            BeforeRpcAction::Proceed => None,
            BeforeRpcAction::Immediate(resp) => Some(resp),
            BeforeRpcAction::Card {
                call,
                mut resp,
                negotiated,
                is_head,
            } => {
                resp = super::super::compression::compress_response(resp, negotiated, &self.config)
                    .await;
                if is_head {
                    let (parts, _body) = resp.into_parts();
                    resp = hyper::Response::from_parts(parts, Full::new(Bytes::new()).boxed());
                }
                call.finish(&resp);
                Some(resp)
            }
            BeforeRpcAction::Probe {
                method,
                path,
                origin,
            } => {
                let mut resp = super::super::rest::probe(&self.handler, &method, &path).await?;
                if let Some(ref cors) = self.cors {
                    cors.apply_headers_for(&mut resp, origin.as_deref());
                }
                Some(resp)
            }
        }
    }
}
