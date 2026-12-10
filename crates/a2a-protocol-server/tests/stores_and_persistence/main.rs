// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Consolidated `stores_and_persistence` integration tests for `a2a-protocol-server`.

#[path = "../support/list_proto.rs"]
mod list_proto;

mod artifact_parts;
mod empty_task_ids;
mod in_memory_page_tokens;
mod inline_push_config_continuation;
mod inline_push_config_guard;
mod inline_push_config_tests;
mod list_tasks_artifacts;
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
mod shared_store_push_configs;
mod sql_transient_errors;
mod sqlite_begin_immediate_tests;
mod sqlite_store_tests;
mod store_tests;
mod tenant_sqlite_push_config_tests;
mod tenant_sqlite_store_tests;
mod tenant_store_tests;
