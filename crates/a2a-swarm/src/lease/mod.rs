// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Distributed parent-to-child lease stores (`InMemoryLeaseStore`,
//! `SqliteLeaseStore`, `PostgresLeaseStore`).

#[cfg(feature = "postgres")]
mod postgres;
#[cfg(feature = "sqlite")]
mod sqlite;
#[cfg(test)]
mod tests;

pub use a2a_protocol_server::store::lease::{
    InMemoryLeaseStore, LapsedGrants, LapsedLease, LapsedLeases, LeaseInfo, LeaseStore,
    deadline_lapsed, now_unix_ms,
};
#[cfg(feature = "postgres")]
pub use postgres::PostgresLeaseStore;
#[cfg(feature = "sqlite")]
pub use sqlite::SqliteLeaseStore;

#[cfg(any(feature = "sqlite", feature = "postgres"))]
pub(crate) use a2a_protocol_server::_internal::lease_lapsed_rows as lapsed_rows;
