// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What the JSON-RPC dispatcher answers before it reads a body as JSON-RPC:
//! a CORS preflight, the agent card and the probes.

use std::convert::Infallible;

use bytes::Bytes;
use http_body_util::combinators::BoxBody;
use hyper::body::Incoming;

use super::JsonRpcDispatcher;
use super::response::json_response;

impl JsonRpcDispatcher {
    /// The answer to `req` if it is not a JSON-RPC call, else `None`.
    pub(super) async fn before_rpc(
        &self,
        req: &hyper::Request<Incoming>,
    ) -> Option<hyper::Response<BoxBody<Bytes, Infallible>>> {
        // Handle CORS preflight requests.
        if req.method() == "OPTIONS" {
            if let Some(ref cors) = self.cors {
                return Some(cors.preflight_response());
            }
            return Some(json_response(204, Vec::new()));
        }

        // Serve the agent card at the well-known discovery path (spec §8.2).
        // This must be handled before JSON-RPC body parsing: every method on
        // this path is the card's to answer (`405` for all but GET and HEAD).
        if req.uri().path() == "/.well-known/agent-card.json" {
            let call = crate::rpc_span::CardCall::start(
                self.handler.inbound_trace_policy,
                req,
                super::super::card_connection(req.extensions()),
            );
            let mut resp = self.card_handler.as_ref().map_or_else(
                || json_response(404, br#"{"error":"agent card not configured"}"#.to_vec()),
                |h| h.handle(req).map(http_body_util::BodyExt::boxed),
            );
            if let Some(ref cors) = self.cors {
                cors.apply_headers(&mut resp);
            }
            call.finish(&resp);
            return Some(resp);
        }

        // The probes, as the HTTP+JSON dispatcher answers them (DEC-11).
        // Until 2026-11-29 this dispatcher answered a `GET` with a JSON-RPC
        // error, and the book told the reader to route the paths in front.
        if let Some(mut resp) =
            super::super::rest::probe(&self.handler, req.method(), req.uri().path()).await
        {
            if let Some(ref cors) = self.cors {
                cors.apply_headers(&mut resp);
            }
            return Some(resp);
        }
        None
    }
}
