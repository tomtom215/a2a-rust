// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Multi-agent swarm orchestration and fleet control plane for A2A agents.
//!
//! Combines:
//! - **Client-side delegation orchestration** ([`delegation`]): cascade
//!   cancellation, hop-shrinking budgets, hierarchical lease groups, renewal
//!   wheels, fan-out groups, and supervisor recovery.
//! - **Control-plane wire schemas** ([`lineage`], [`budget`], [`cancel_cause`],
//!   [`approval`], [`steering`], [`provenance`], [`admin`]).
//! - **Durable fleet persistence** (`lease`, `halt`, `delegation_journal`):
//!   in-memory, SQLite (`sqlite` feature), and PostgreSQL (`postgres` feature)
//!   lease stores, halt stores, and fenced delegation journals.
//! - **Kill-switch conformance harness** (`conformance`, `conformance`
//!   feature).

#![deny(missing_docs)]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(clippy::all, clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
#![cfg_attr(test, allow(clippy::too_many_lines, clippy::unreachable))]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

#[macro_use]
mod trace;

#[cfg(feature = "conformance")]
pub mod conformance;
#[cfg(any(feature = "sqlite", feature = "postgres"))]
pub mod delegation_journal;
pub mod halt;
pub mod lease;

pub use a2a_protocol_client::delegation;
pub use a2a_protocol_extensions::{
    admin, approval, budget, cancel_cause, delegation_journal as delegation_journal_types,
    halt as halt_types, lease as lease_types, lineage, provenance, steering,
};
pub use a2a_protocol_server::{
    AdminControlPlane, AdminDispatcher, HaltReport, HaltScope,
    store::{
        HaltSignal, HaltStore, InMemoryHaltStore, InMemoryLeaseStore, LeaseStore, StoredHalt,
        lease::{LapsedGrants, LapsedLease, LapsedLeases, LeaseInfo, deadline_lapsed, now_unix_ms},
    },
};

#[cfg(feature = "postgres")]
pub use delegation_journal::PostgresDelegationJournal;
#[cfg(feature = "sqlite")]
pub use delegation_journal::SqliteDelegationJournal;
#[cfg(feature = "postgres")]
pub use halt::PostgresHaltStore;
#[cfg(feature = "sqlite")]
pub use halt::SqliteHaltStore;
#[cfg(feature = "postgres")]
pub use lease::PostgresLeaseStore;
#[cfg(feature = "sqlite")]
pub use lease::SqliteLeaseStore;
