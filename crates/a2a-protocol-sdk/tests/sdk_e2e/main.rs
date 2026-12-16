// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Consolidated end-to-end integration tests for `a2a-protocol-sdk`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

mod api_key_placement_e2e;
mod auth_failure_throttle_grpc;
mod auth_rejection_e2e;
mod book_defaults;
mod combined_listener_e2e;
mod extensions_e2e;
mod grpc_address_e2e;
mod grpc_blocking_send;
mod grpc_card_selection;
mod grpc_e2e;
mod grpc_mtls_caller_e2e;
mod grpc_server_tls_e2e;
#[cfg(all(feature = "tool-loop", feature = "signing"))]
mod injection_containment;
#[cfg(all(
    feature = "grpc",
    feature = "signing",
    feature = "auth-jwt",
    feature = "crypto-aws-lc-rs"
))]
mod post_quantum_e2e;
mod quickstart_and_configs_e2e;
mod send_refused_while_shutting_down;
#[cfg(feature = "grpc")]
mod swarm_binding_grpc;
mod tenant_path_resolver_isolation;
mod webhook_receiver_e2e;
mod websocket_on_http_port;
