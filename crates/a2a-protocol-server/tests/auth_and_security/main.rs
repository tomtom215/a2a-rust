// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Consolidated `auth_and_security` integration tests for `a2a-protocol-server`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

#[cfg(feature = "sqlite")]
#[path = "../support/aes_gcm.rs"]
mod aes_gcm;

mod a2a_json_security_considerations;
mod admin_control_plane;
#[cfg(feature = "audit")]
mod audit_interceptor_wal_durability;
mod audit_outcome_durability;
mod audit_privacy;
mod audit_privacy_approvals;
mod audit_security_events;
mod audit_tests;
mod audit_trail;
mod auth_before_params;
mod auth_every_method;
mod auth_failure_throttle;
#[cfg(feature = "auth-jwt")]
mod auth_jwt_e2e;
mod auth_rejection_status;
mod auth_required_in_task;
mod auth_required_state_tests;
mod authorization_per_task;
mod browser_reachable_loopback;
mod caller_isolation;
mod caller_isolation_default;
mod caller_key_migration;
mod content_provenance_e2e;
mod control_chars_in_ids;
mod credential_rotation;
#[cfg(all(feature = "encryption", feature = "audit", feature = "sqlite"))]
mod crypto_interop;
mod crypto_nist_gcm;
#[cfg(feature = "encryption")]
mod encrypted_seal_cost;
#[cfg(feature = "encryption")]
mod encrypted_store;
mod erase_caller;
mod extended_card_per_caller;
mod file_url_ssrf;
mod forwarded_header_hardening;
mod gdpr_fail_closed_and_non_oom;
mod hsts_wire;
mod jsonrpc_auth_before_params;
mod jwks_cold_cache_failures;
mod jwks_fetch_budget;
mod jwks_https_e2e;
mod jwt_caller_identity;
mod jwt_required_scope;
mod mtls_caller_identity;
#[cfg(all(
    feature = "auth-jwt",
    feature = "signing",
    feature = "audit",
    feature = "encryption",
    feature = "sqlite",
    feature = "crypto-aws-lc-rs"
))]
mod post_quantum_server;
mod provenance_portable;
mod provenance_signing;
mod provenance_verify;
mod push_config_sealing;
mod rate_limit_wire;
mod raw_value_depth_dos;
mod tenant_caller_isolation;
