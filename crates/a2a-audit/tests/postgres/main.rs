// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Consolidated live PostgreSQL 18 integration tests for `a2a-audit`.

#![cfg(all(
    feature = "postgres",
    any(feature = "crypto-aws-lc-rs", feature = "crypto-ring")
))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

mod audit_interceptor_wal_durability;
mod audit_sharded_postgres;
mod postgres_audit_append;
mod postgres_audit_lifecycle;
