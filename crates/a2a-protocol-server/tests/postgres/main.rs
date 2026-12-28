// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Consolidated live PostgreSQL integration test suite for `a2a-protocol-server`.
//!
//! Every test in this target is `#[ignore]`d and requires `A2A_TEST_POSTGRES_URL`.
//! Run against a live PostgreSQL instance with:
//!
//! ```bash
//! A2A_TEST_POSTGRES_URL=postgres://postgres:postgres@localhost:5432/postgres \
//!   cargo test -p a2a-protocol-server --all-features --test postgres -- --ignored --test-threads=1
//! ```

#![cfg(feature = "postgres")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

#[path = "../support/aes_gcm.rs"]
mod aes_gcm;
#[path = "../support/list_proto.rs"]
mod list_proto;

mod applied_position;
mod cross_replica_cancel;
#[cfg(feature = "encryption")]
mod encrypted_store;
mod multi_replica;
mod postgres_store_tests;
mod postgres_suites;
#[cfg(unix)]
mod replica_processes;
mod stale_write_position;
mod transient_store_errors;
mod turn_claims;
mod unclaimed_continuation_cas;
mod v1_1_generation_and_migration;
