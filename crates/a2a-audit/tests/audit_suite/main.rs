// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Consolidated integration tests for `a2a-audit`.

#![cfg(any(feature = "crypto-aws-lc-rs", feature = "crypto-ring"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

mod audit_interceptor_wal_durability;
mod audit_outcome_durability;
mod audit_privacy;
mod audit_privacy_approvals;
mod audit_security_events;
mod audit_trail;
mod profile_auditable;
mod server_audit_hooks;
mod steering_audit;
