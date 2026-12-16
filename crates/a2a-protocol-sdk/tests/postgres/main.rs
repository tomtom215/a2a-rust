// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Consolidated live PostgreSQL cross-crate integration tests spanning
//! `a2a-protocol-server`, `a2a-audit`, `a2a-swarm`, and `a2a-tool-loop`.
//!
//! Every test in this target is `#[ignore]`d and requires `A2A_TEST_POSTGRES_URL`.

#![cfg(feature = "postgres")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    dead_code
)]

#[cfg(feature = "audit")]
mod admin_control_plane;
#[cfg(all(feature = "audit", feature = "encryption"))]
mod erase_caller;
#[cfg(all(feature = "audit", feature = "encryption", feature = "tool-loop"))]
mod gdpr_fail_closed_and_non_oom;
#[cfg(all(feature = "audit", feature = "encryption", feature = "signing"))]
mod post_quantum_server;
#[cfg(all(feature = "audit", feature = "encryption"))]
mod rolling_upgrade_10_to_14;
#[cfg(all(feature = "audit", feature = "encryption"))]
mod sql_tx_indexes_reaper_audit;
mod tenant_caller_isolation;
#[cfg(feature = "encryption")]
mod v1_1_part2;
