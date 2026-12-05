// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What a store says about itself, and how sure that is (ENG-02).
//!
//! A store trait's defaults keep a store written for an older release
//! compiling, and a default is no evidence: a store that does not say whether
//! its state outlives the process is not taken to be durable because it did
//! not say otherwise. Each store trait has a `durability()` whose default is
//! [`Durability::Unknown`] (or [`Durability::Volatile`] when the store's
//! `is_process_local()` says so); the stores this crate ships answer
//! [`Durability::Volatile`] or [`Durability::Persistent`], and a wrapper answers
//! its inner store's. [`Profile::Production`](crate::profile::Profile::Production)
//! and [`Profile::DurableProduction`](crate::profile::Profile::DurableProduction)
//! accept only `Persistent` for a store whose state they require to outlive the
//! process.
//!
//! A store of your own that keeps its state outside the process says so by
//! answering `Persistent`. That is a declaration the SDK cannot check, not a
//! certification: answer it only for a store whose writes are durable when
//! they return.

/// Whether a store's state outlives the process that writes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Durability {
    /// Kept in this process alone: gone when it stops, and no other process
    /// reads it (the in-memory stores, a SQLite database in memory).
    Volatile,
    /// Kept outside the process, where a restart, and every process that
    /// opens the same backend, finds it (a SQLite file, PostgreSQL).
    ///
    /// Not a claim about the host. The pools this crate opens over a SQLite
    /// file use `journal_mode=WAL` with `synchronous=NORMAL`: a committed
    /// transaction survives the process stopping, and the last ones before a
    /// power loss or an operating-system crash may be rolled back (SQLite's
    /// `PRAGMA synchronous` documentation). WAL needs every process on one
    /// host, so a SQLite file on a network filesystem is not supported. A
    /// pool handed to a `from_pool` constructor is classified by the options
    /// it opens connections with (in memory or not), and keeps whatever
    /// journal and synchronous settings its owner chose.
    Persistent,
    /// The store has not said. Not treated as either: a strict profile
    /// refuses it, and nothing else assumes it is durable.
    Unknown,
}

impl Durability {
    /// What a store's `is_process_local()` alone shows: `Volatile` when it
    /// answers `true`, and otherwise nothing, since `false` was the trait's
    /// default and so may be no answer at all.
    #[must_use]
    pub const fn from_process_local(process_local: bool) -> Self {
        if process_local {
            Self::Volatile
        } else {
            Self::Unknown
        }
    }

    /// Whether the store says its state outlives the process.
    #[must_use]
    pub const fn is_persistent(self) -> bool {
        matches!(self, Self::Persistent)
    }
}

#[cfg(test)]
mod tests {
    use super::Durability;

    #[test]
    fn only_a_volatile_answer_is_read_from_is_process_local() {
        assert_eq!(Durability::from_process_local(true), Durability::Volatile);
        assert_eq!(Durability::from_process_local(false), Durability::Unknown);
        assert!(Durability::Persistent.is_persistent());
        assert!(!Durability::Unknown.is_persistent());
        assert!(!Durability::Volatile.is_persistent());
    }
}
