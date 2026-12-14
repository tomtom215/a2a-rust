// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Consolidated `postgres_suites` integration tests for `a2a-protocol-server`.

mod admin_control_plane;
mod artifact_append_metadata;
mod artifact_compare_and_append;
mod audit_sharded_postgres;
mod cancel_keeps_concurrent_writes;
mod continuation_save_vs_cancel;
mod encrypted_seal_cost;
mod erase_caller;
mod erase_caller_races;
mod idempotency_fingerprint;
mod kill_switch_conformance;
mod log_wake_e2e;
mod postgres_audit_append;
mod postgres_audit_lifecycle;
mod retried_statements;
mod statement_count;
mod terminal_state_store;
