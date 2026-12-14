// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Consolidated `handler_and_lifecycle` integration tests for `a2a-protocol-server`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

#[path = "../support/s3_agent.rs"]
mod s3_agent;

mod accepted_output_modes;
mod cancel_hook_error;
mod cancel_ordering;
mod cancel_override_terminal;
mod claim_lapse;
mod context_id_in_reply;
mod continuation_message;
mod dispatch_edge_tests;
mod dynamic_handler_tests;
mod edge_case_tests;
mod event_identity;
mod event_log_tests;
mod event_processing_tests;
mod event_queue_tests;
mod executor_event_fields;
mod executor_event_portability;
mod executor_panic_terminal;
mod final_task_snapshot;
mod graceful_shutdown_tasks;
mod handler_conformance;
mod handler_tests;
mod hardening_tests;
mod idempotency_index_cap;
mod interceptor_on_complete;
mod interceptor_tests;
mod mid_task_message;
mod rate_limit_concurrency;
mod request_context_tests;
mod send_dropped_mid_commit;
mod sharded_locks_tests;
mod shutdown_in_flight_tests;
mod spec_s3_contexts;
mod spec_s3_send_shapes;
mod state_validation_tests;
mod steering;
mod steering_tool_loop;
mod stream_closes_on_terminal;
mod stream_hold_before_append;
mod stream_lag_catch_up;
mod stream_lag_holds;
mod streaming_contract;
mod streaming_error_envelope_tests;
mod streaming_prestream_errors;
mod streaming_tests;
mod subscribe_no_idle_bound;
#[cfg(feature = "tool-loop")]
mod tool_loop;
mod validation_edge_tests;
