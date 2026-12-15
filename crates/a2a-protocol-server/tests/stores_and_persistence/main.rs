// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Consolidated `stores_and_persistence` integration tests for `a2a-protocol-server`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

#[path = "../support/list_proto.rs"]
mod list_proto;

mod applied_position;
mod artifact_append_metadata;
mod artifact_compare_and_append;
mod artifact_parts;
mod cancel_keeps_concurrent_writes;
mod cross_replica_cancel;
mod decomposed_storage_and_seams;
mod empty_task_ids;
mod idempotency_fingerprint;
mod in_memory_page_tokens;
mod inline_push_config_continuation;
mod inline_push_config_guard;
mod inline_push_config_tests;
#[cfg(feature = "conformance")]
mod kill_switch_conformance;
mod list_tasks_artifacts;
mod observability_and_ops;
mod optional_features;
mod portable_content;
mod postgres_tls;
mod pre_epoch_timestamps;
mod proto3_defaults;
mod proto3_empty_ids;
mod push_config_credentials;
mod push_config_header_values;
mod push_config_pagination;
mod push_config_tests;
mod push_hang_live_subscriber;
mod push_outbox;
mod push_sender_https_e2e;
mod push_sender_tests;
mod referenced_tasks;
#[cfg(all(unix, feature = "sqlite"))]
mod replica_processes;
mod retried_statements;
mod shared_store_push_configs;
mod sql_transient_errors;
#[cfg(feature = "sqlite")]
mod sql_tx_indexes_reaper_audit;
mod sqlite_begin_immediate_tests;
mod sqlite_store_tests;
mod stale_write_position;
mod store_tests;
mod tenant_sqlite_push_config_tests;
mod tenant_sqlite_store_tests;
mod tenant_store_tests;
mod terminal_state_store;
#[cfg(feature = "sqlite")]
mod turn_claims;
mod unclaimed_continuation_cas;
