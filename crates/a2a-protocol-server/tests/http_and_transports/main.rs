// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Consolidated `http_and_transports` integration tests for `a2a-protocol-server`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

#[cfg(feature = "tls-rustls")]
#[path = "../support/tls_server.rs"]
mod tls_server;

mod admin_grpc;
mod agent_card_caching;
mod agent_card_methods;
mod agent_card_on_every_listener;
mod axum_adapter_tests;
mod axum_load_signal;
mod axum_tenant_path_header;
mod bad_request_details;
mod base_path;
mod card_etag_determinism;
mod card_head;
mod cert_reload;
mod content_type_essence;
mod dispatch_tests;
mod dynamic_card_validation;
mod extended_card_caching;
#[cfg(any(feature = "grpc", feature = "websocket"))]
mod graceful_shutdown_bindings;
mod grpc_dispatch_tests;
mod grpc_keepalive;
mod http_json_error_parity;
mod http_json_path_ids;
mod http_query_validation;
mod jsonrpc_2_0_rules;
mod jsonrpc_edge_tests;
mod jsonrpc_error_details;
mod jsonrpc_extended_card_tenant;
mod jsonrpc_header_refusal_ids;
mod jsonrpc_notifications;
mod jsonrpc_probes;
mod method_routing_completeness;
mod peer_addr;
mod production_listener;
mod repeated_header_lines;
mod rest_body_read_errors;
mod rest_dot_segments;
mod rest_edge_tests;
mod rest_path_ids;
mod rest_readiness;
mod rest_tenant_binding_tests;
mod rest_vary;
#[cfg(any(feature = "axum", feature = "grpc", feature = "websocket"))]
mod serve_config_everywhere;
mod serve_tests;
mod serve_tls;
#[cfg(unix)]
mod shutdown_signal;
mod sse_format_tests;
mod sse_resumption_e2e;
mod tls_protocol_versions;
mod uri_contract_websocket;
mod utf8_bodies;
mod websocket_binding_spec;
#[cfg(feature = "websocket")]
mod websocket_on_http_port;
mod websocket_slow_reader;
mod websocket_tests;
mod websocket_tls_origin;
