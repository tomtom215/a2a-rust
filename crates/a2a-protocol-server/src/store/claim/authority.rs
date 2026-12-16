// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Which turn claims a lease grant's fence checks (X4-32).
//!
//! A SQL lease store checks a turn's claim in the statement that grants its
//! lease, against the `a2a_task_claims` table of its own database. That such
//! a table exists does not show it is the table the handler takes its claims
//! in: two databases set up apart each keep one. So each database that keeps
//! claims also keeps one identity, a random id written once by the first
//! claim or task store that opens it (`a2a_claim_authority`, one row), and
//! read back by every later one, whichever wins a race to write it. A claim
//! store reports it ([`TurnClaimStore::authority`](super::TurnClaimStore::authority)),
//! and a lease store reports the one beside the claims its grants check
//! ([`LeaseStore::claim_authority`](crate::store::LeaseStore::claim_authority)),
//! reading it only, never writing one. Under the production profiles `build`
//! refuses a shared lease store whose identity is not the handler's claims'.
//!
//! A copy of a database (a backup restored beside its original) keeps the
//! original's identity, so the two are told apart only at a grant, which the
//! fence then refuses as a lost claim: it fails closed, never unfenced.

#[cfg(feature = "sqlite")]
use std::sync::Arc;

/// One row, written once; the id is a random UUID.
#[cfg(feature = "sqlite")]
const SQLITE_CREATE: &str = "CREATE TABLE IF NOT EXISTS a2a_claim_authority (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    id        TEXT NOT NULL
)";

/// The row is kept by whichever store wrote it first.
#[cfg(feature = "sqlite")]
const SQLITE_INSERT: &str =
    "INSERT OR IGNORE INTO a2a_claim_authority (singleton, id) VALUES (1, ?1)";

/// Both tables, so a lease store reads an identity only beside claims.
#[cfg(feature = "sqlite")]
const SQLITE_BOTH_HERE: &str = "SELECT COUNT(*) = 2 FROM sqlite_master WHERE type = 'table' \
     AND name IN ('a2a_task_claims', 'a2a_claim_authority')";

const SELECT: &str = "SELECT id FROM a2a_claim_authority WHERE singleton = 1";

/// Makes the database's identity if it has none, and reads it. For a store
/// that keeps claims, after it made the claims table.
///
/// # Errors
///
/// Returns any `sqlx::Error` while creating or querying `a2a_claim_authority`.
#[cfg(feature = "sqlite")]
pub async fn sqlite_establish(pool: &sqlx::SqlitePool) -> Result<Arc<str>, sqlx::Error> {
    sqlx::query(SQLITE_CREATE).execute(pool).await?;
    sqlx::query(SQLITE_INSERT)
        .bind(uuid::Uuid::new_v4().to_string())
        .execute(pool)
        .await?;
    let id: String = sqlx::query_scalar(SELECT).fetch_one(pool).await?;
    Ok(id.into())
}

/// The identity beside the claims in this database, if it keeps both.
///
/// # Errors
///
/// Returns any `sqlx::Error` while querying `sqlite_master` or `a2a_claim_authority`.
#[cfg(feature = "sqlite")]
pub async fn sqlite_read(pool: &sqlx::SqlitePool) -> Result<Option<Arc<str>>, sqlx::Error> {
    if !sqlx::query_scalar::<_, bool>(SQLITE_BOTH_HERE)
        .fetch_one(pool)
        .await?
    {
        return Ok(None);
    }
    let id: Option<String> = sqlx::query_scalar(SELECT).fetch_optional(pool).await?;
    Ok(id.map(Into::into))
}

#[cfg(feature = "postgres")]
mod postgres;
#[cfg(feature = "postgres")]
pub use postgres::{pg_establish, pg_read};
