// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Consolidated `http_and_streams` integration tests for `a2a-protocol-client`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

#[path = "../common/mod.rs"]
mod common;

mod api_key_query;
mod balancing;
mod bearer_token_invalidation;
mod blocking_over_stream_e2e;
mod blocking_send_timeout;
mod boundary_matrix;
mod capability_check_tests;
mod card_freshness;
mod card_revalidation;
mod client_error_into_a2a_error;
mod client_method_tests;
mod client_tests;
mod connection_timeout;
mod credentials_plaintext;
mod debug_redaction;
mod discovery_tests;
mod empty_result_tests;
mod extended_card_tests;
mod hostile_server_tests;
#[cfg(feature = "tls-rustls")]
mod http_pool;
mod jsonrpc_rate_limit_tests;
mod jsonrpc_stream_lag_tests;
mod jsonrpc_stream_refusal_tests;
mod jwks_fetch_tests;
mod legacy_card;
mod max_in_flight_tests;
mod plaintext_credential_bypasses;
#[cfg(all(feature = "webhook", feature = "signing", feature = "crypto-aws-lc-rs"))]
mod post_quantum_client;
mod rest_stream_error_tests;
mod rest_streaming_tests;
mod resume_cursor_e2e;
mod resume_e2e_tests;
mod scripted_peer_tests;
mod send_refused_while_shutting_down;
mod sse_edge_case_tests;
mod stream_event_size_tests;
mod stream_forward_compat;
mod stream_liveness_tests;
mod stream_termination_tests;
mod tenant_round_trip_tests;
mod token_endpoint_errors;
mod version_query;
mod webhook_receiver;
