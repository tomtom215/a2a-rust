// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Core wire-format, serde, state-machine, schema, and property integration tests.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

mod common_traits;
mod corpus_json;
mod debug_redaction;
mod interop_a2a_go_security;
mod oneof_unknown_fields;
mod optional_wire_forms;
mod proptest_types;
mod proto_field_alias;
mod proto_schema_sync;
mod required_fields;
mod serde_edge_cases;
mod state_transition_tests;
mod tck_wire_format;
mod tracestate_truncation;
