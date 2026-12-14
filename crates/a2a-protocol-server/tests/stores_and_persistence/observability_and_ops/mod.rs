// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Consolidated `observability_and_ops` integration tests for `a2a-protocol-server`.

mod actionable_errors;
mod approval_review_grants;
mod failure_class_tests;
mod halt_e2e;
mod inbound_trace_policy;
mod load_signal;
mod m1_2_resilience_tests;
mod m1_3_conformance_tests;
mod m1_4_hardening_tests;
mod metrics_handle_tests;
mod protocol_version_plumbing;
mod send_sync_tests;
mod stress_tests;
mod supplied_store_metrics;
mod tool_loop_approval_journal;
mod trace_ws_batch_propagation;
