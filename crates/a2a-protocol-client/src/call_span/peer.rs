// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What a client knows about the agent it calls: its system, address and
//! identity, for the call's span and `rpc.client.call.duration`.

use std::sync::Arc;

/// What a client knows about the agent it calls, for its spans.
#[derive(Clone, Debug, Default)]
#[cfg_attr(not(feature = "tracing"), allow(dead_code))]
pub struct Peer {
    /// `rpc.system.name`, when the client chose the transport.
    pub(crate) system: Option<&'static str>,
    pub(crate) address: Option<String>,
    pub(crate) port: Option<u16>,
    /// Name, description and version, from the card.
    pub(crate) agent: Option<Arc<(String, String, String)>>,
    /// Whether the transport carries per-request HTTP/gRPC headers (such as
    /// W3C `baggage`) to the agent with each call.
    #[cfg_attr(not(feature = "otel"), allow(dead_code))]
    pub(crate) carries_headers: bool,
    /// Whether the transport propagates per-request W3C Trace Context
    /// (`traceparent` / `tracestate`), either via per-request headers or
    /// in-band JSON-RPC metadata (such as WebSocket `params._meta`).
    #[cfg_attr(not(feature = "otel"), allow(dead_code))]
    pub(crate) carries_trace_context: bool,
    /// Pre-computed, cardinality-bounded `(server.address, server.port)` metric
    /// labels populated at client build time to avoid per-RPC locking and
    /// allocation in `CallMetric::record`.
    #[cfg(feature = "otel")]
    pub(crate) metric_endpoint: Option<crate::call_metric::BoundedEndpoint>,
}

impl Peer {
    /// The peer of a client given a transport of its own: the system and the
    /// URL the transport names, and the agent from the card, if any.
    pub(crate) fn custom(
        system: Option<&'static str>,
        url: Option<&str>,
        agent: Option<Arc<(String, String, String)>>,
    ) -> Self {
        let (address, port) = url.map(target).unwrap_or_default();
        Self {
            system,
            address,
            port,
            agent,
            carries_headers: false,
            carries_trace_context: false,
            #[cfg(feature = "otel")]
            metric_endpoint: None,
        }
    }

    /// Marks whether this peer's transport propagates per-request W3C Trace
    /// Context (`traceparent` / `tracestate`).
    #[must_use]
    pub(crate) const fn with_trace_propagation(mut self, propagates: bool) -> Self {
        self.carries_trace_context = propagates;
        self
    }

    /// The peer of a client this crate built a transport for.
    pub(crate) fn new(
        binding: &str,
        endpoint: &str,
        agent: Option<Arc<(String, String, String)>>,
    ) -> Self {
        #[allow(deprecated)]
        let is_ws = binding.eq_ignore_ascii_case(a2a_protocol_types::WEBSOCKET_BINDING_URI)
            || binding.eq_ignore_ascii_case("WEBSOCKET");
        let (system, carries_headers, carries_trace_context) = if is_ws {
            (Some("jsonrpc"), false, true)
        } else {
            let sys = match binding.to_ascii_uppercase().as_str() {
                "JSONRPC" => Some("jsonrpc"),
                "HTTP+JSON" | "REST" => Some("a2a_http_json"),
                "GRPC" => Some("grpc"),
                _ => None,
            };
            (sys, sys.is_some(), sys.is_some())
        };
        let (address, port) = target(endpoint);
        Self {
            system,
            address,
            port,
            agent,
            carries_headers,
            carries_trace_context,
            #[cfg(feature = "otel")]
            metric_endpoint: None,
        }
    }
}

/// `server.address` and `server.port` for a URL: the host without an IPv6
/// literal's brackets, and the port, or the scheme's default.
fn target(url: &str) -> (Option<String>, Option<u16>) {
    let uri = url.parse::<hyper::Uri>().ok();
    let address = uri
        .as_ref()
        .and_then(|u| u.host())
        .map(|h| h.trim_matches(['[', ']']).to_owned());
    let port = uri.as_ref().and_then(|u| {
        u.port_u16().or_else(|| match u.scheme_str() {
            Some(s) if s.eq_ignore_ascii_case("https") || s.eq_ignore_ascii_case("wss") => {
                Some(443)
            }
            Some(s) if s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("ws") => Some(80),
            _ => None,
        })
    });
    (address, port)
}
