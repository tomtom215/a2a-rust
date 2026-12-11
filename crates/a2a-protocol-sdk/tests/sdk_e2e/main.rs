// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Consolidated end-to-end integration tests for `a2a-protocol-sdk`.
//!
//! Process-isolated tests (environment mutation, load experiments) remain in
//! standalone binaries alongside the existing multi-file harnesses.

mod api_key_placement_e2e;
mod auth_failure_throttle_grpc;
mod auth_rejection_e2e;
mod book_defaults;
mod combined_listener_e2e;
mod extensions_e2e;
mod graceful_shutdown_bindings;
mod grpc_address_e2e;
mod grpc_blocking_send;
mod grpc_card_selection;
mod grpc_e2e;
mod grpc_mtls_caller_e2e;
mod grpc_pem_config;
mod grpc_server_tls_e2e;
mod reexport_tests;
mod send_refused_while_shutting_down;
mod tenant_path_resolver_isolation;
mod webhook_receiver_e2e;
mod websocket_on_http_port;
