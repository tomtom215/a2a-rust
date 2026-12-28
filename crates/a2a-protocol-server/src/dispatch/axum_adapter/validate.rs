// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Pre-routing protocol validation checks for the Axum router, and metrics
//! recording for refused requests.

use std::time::Instant;

use axum::extract::State;

use super::{A2aState, handler_error_to_response};
use crate::rpc_span::{RpcSystem, record_if_refused, refused};

/// The protocol checks `RestDispatcher` makes before routing, made here too.
///
/// Enforces `A2A-Version` (SPEC §3.6.2) and request media-type validation on
/// A2A routes. Discovery and probe endpoints stay versionless, matching
/// `RestDispatcher`, so clients can fetch the Agent Card before negotiating a
/// version.
///
/// A request refused here, or by a route that matches no A2A method, is
/// recorded in `rpc.server.call.duration` with the status it was answered, as
/// `RestDispatcher` records its own (`rpc_span::refusal`).
pub(super) async fn validate_a2a_request(
    State(state): State<A2aState>,
    mut req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let started = Instant::now();
    let mut resp = match check_request(&req, &state.config) {
        Err(resp) => refused(*resp),
        Ok(version) => {
            #[cfg(feature = "compat-v0")]
            if version == Some(a2a_protocol_types::ProtocolVersion::V0_3) {
                // `A2aRouter`'s v0.3 REST routes live on `/v1/*` and bypass
                // this middleware; any non-`/v1/*` path negotiated as `0.3`
                // must not fall through to v1.0 Axum handlers.
                let mut resp = refused(super::plain_error(404, "not found"));
                super::super::stamp_response_version(
                    resp.headers_mut(),
                    a2a_protocol_types::ProtocolVersion::V0_3,
                );
                record_if_refused(&*state.handler, RpcSystem::HttpJson, started, &mut resp);
                return resp;
            }
            if let Some(v) = version {
                req.extensions_mut().insert(v);
            }
            let requested_ext = if super::super::well_known::is_card_path(
                req.uri().path(),
                &state.config.supported_versions,
            ) || super::super::well_known::is_root_card_request(
                req.method(),
                req.uri().path(),
            ) || req.uri().path()
                == super::super::well_known::AI_CATALOG_PATH
                || matches!(req.uri().path(), "/health" | "/ready" | "/load")
                || super::super::AdminControlPlane::matches_path(req.uri().path())
            {
                None
            } else {
                super::super::field_value(req.headers(), a2a_protocol_types::A2A_EXTENSIONS_HEADER)
            };
            let mut resp = next.run(req).await;
            if let Some(v) = version {
                super::super::stamp_response_version(resp.headers_mut(), v);
            }
            if let Some(hval) = state
                .handler
                .activated_extensions_header_value(requested_ext.as_deref())
                && let Ok(v) = axum::http::HeaderValue::from_str(&hval)
            {
                resp.headers_mut()
                    .insert(a2a_protocol_types::A2A_EXTENSIONS_HEADER, v);
            }
            resp
        }
    };
    record_if_refused(&*state.handler, RpcSystem::HttpJson, started, &mut resp);
    resp
}

/// Validates `req` before routing, returning the negotiated `ProtocolVersion`
/// (`None` for versionless discovery/probe/admin routes) or the refusal response.
fn check_request(
    req: &axum::extract::Request,
    config: &super::super::DispatchConfig,
) -> Result<Option<a2a_protocol_types::ProtocolVersion>, Box<axum::response::Response>> {
    let query_len = req.uri().query().map_or(0, str::len);
    if query_len > config.max_query_string_length {
        return Err(Box::new(super::plain_error(
            414,
            &format!(
                "query string too long: {query_len} bytes exceeds {} byte limit",
                config.max_query_string_length
            ),
        )));
    }
    let path = req.uri().path();
    if super::super::rest::query::contains_path_traversal(path) {
        return Err(Box::new(super::plain_error(
            400,
            "invalid path: path traversal not allowed",
        )));
    }
    if let Err(err) = super::super::check_forwarded_headers(req.headers()) {
        return Err(Box::new(handler_error_to_response(
            &crate::error::ServerError::Protocol(err),
        )));
    }
    // Admin routes run their own authentication and body bounds and do not
    // require A2A data-plane version headers.
    if super::super::AdminControlPlane::matches_path(path) {
        return Ok(None);
    }
    // The card's path is versionless for every method, so a method it does
    // not perform is its `405` with `Allow`, as on the other listeners, not a
    // version or media-type error.
    let versionless = super::super::well_known::is_card_path(path, &config.supported_versions)
        || path == super::super::well_known::AI_CATALOG_PATH
        || super::super::well_known::is_root_card_request(req.method(), path)
        || matches!(
            *req.method(),
            axum::http::Method::GET | axum::http::Method::HEAD
        ) && matches!(path, "/health" | "/ready" | "/load");
    if versionless {
        return Ok(None);
    }
    if let Err(err) = super::super::check_request_content_type(req.method(), req.headers()) {
        return Err(Box::new(handler_error_to_response(
            &crate::error::ServerError::Protocol(err),
        )));
    }
    let version = super::super::requested_version(req.headers(), req.uri());
    super::super::negotiate_version_header(
        version.as_deref(),
        config.require_version_header,
        &config.supported_versions,
    )
    .map(Some)
    .map_err(|err| {
        Box::new(handler_error_to_response(
            &crate::error::ServerError::Protocol(err),
        ))
    })
}
