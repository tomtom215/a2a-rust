// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Consolidated `transports_and_delegation` integration tests for `a2a-protocol-client`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

#[path = "../common/mod.rs"]
mod common;

#[cfg(feature = "tls-rustls")]
#[path = "../support_tls/mod.rs"]
mod support_tls;

mod card_signature_verification;
mod content_end_to_end;
mod content_verification;
mod delegation_budget_tests;
mod delegation_idempotency_tests;
mod delegation_journal;
mod delegation_lease_tests;
mod delegation_lineage_tests;
mod delegation_options_tests;
mod delegation_outcome_tests;
mod delegation_resume;
mod delegation_steering_tests;
mod delegation_tests;
mod extended_card_signature;
mod follow_task_e2e;
mod follow_task_resume;
mod grpc_auth_status_tests;
mod grpc_keep_alive_tests;
mod grpc_pem_config_tests;
mod grpc_tls_apply_tests;
mod grpc_unary_success_tests;
mod private_ca;
mod tls_integration_tests;
mod tls_versions;
mod token_provider_tls;
mod trace_propagation_e2e;
mod ws_extensions_tests;
mod ws_timeouts;
mod ws_tls_tests;
mod ws_trace_propagation_e2e;
mod ws_transport_tests;
