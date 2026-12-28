// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Distributed halt stores (`InMemoryHaltStore`, `SqliteHaltStore`,
//! `PostgresHaltStore`).

#[cfg(feature = "postgres")]
mod postgres;
#[cfg(feature = "sqlite")]
mod sqlite;
#[cfg(test)]
mod tests;

pub use a2a_protocol_server::store::halt::{
    HaltScope, HaltSignal, HaltStore, InMemoryHaltStore, StoredHalt,
};
#[cfg(feature = "postgres")]
pub use postgres::PostgresHaltStore;
#[cfg(feature = "sqlite")]
pub use sqlite::SqliteHaltStore;

#[allow(unused_imports)]
pub(crate) use a2a_protocol_server::_internal::HALT_SIGNAL_CAPACITY as SIGNAL_CAPACITY;
#[cfg(any(feature = "sqlite", feature = "postgres"))]
#[allow(unused_imports)]
pub(crate) use a2a_protocol_server::_internal::{
    halt_from_row as from_row, halt_scope_from_key as scope_from_key, halt_scope_key as scope_key,
};
