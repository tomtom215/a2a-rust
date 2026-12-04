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

/// The PostgreSQL table, in the schema the claims table is made in.
#[cfg(feature = "postgres")]
const PG_CREATE: &str = "CREATE TABLE IF NOT EXISTS a2a_claim_authority (
    singleton SMALLINT PRIMARY KEY CHECK (singleton = 1),
    id        TEXT NOT NULL
)";

#[cfg(feature = "postgres")]
const PG_INSERT: &str = "INSERT INTO a2a_claim_authority (singleton, id) VALUES (1, $1) ON CONFLICT (singleton) DO NOTHING";

/// Resolved as the grant's statement resolves `a2a_task_claims`: by the
/// connection's `search_path`.
#[cfg(feature = "postgres")]
const PG_BOTH_HERE: &str = "SELECT to_regclass('a2a_task_claims') IS NOT NULL \
     AND to_regclass('a2a_claim_authority') IS NOT NULL";

const SELECT: &str = "SELECT id FROM a2a_claim_authority WHERE singleton = 1";

/// Makes the database's identity if it has none, and reads it. For a store
/// that keeps claims, after it made the claims table.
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

/// [`sqlite_establish`] for PostgreSQL. The table is made under the crate's
/// schema lock; the row by whichever replica's insert commits first.
#[cfg(feature = "postgres")]
pub async fn pg_establish(pool: &sqlx::PgPool) -> Result<Arc<str>, sqlx::Error> {
    crate::store::pg_schema::apply(pool, &[PG_CREATE]).await?;
    sqlx::query(PG_INSERT)
        .bind(uuid::Uuid::new_v4().to_string())
        .execute(pool)
        .await?;
    let id: String = sqlx::query_scalar(SELECT).fetch_one(pool).await?;
    Ok(id.into())
}

/// [`sqlite_read`] for PostgreSQL.
#[cfg(feature = "postgres")]
pub async fn pg_read(pool: &sqlx::PgPool) -> Result<Option<Arc<str>>, sqlx::Error> {
    if !sqlx::query_scalar::<_, bool>(PG_BOTH_HERE)
        .fetch_one(pool)
        .await?
    {
        return Ok(None);
    }
    let id: Option<String> = sqlx::query_scalar(SELECT).fetch_optional(pool).await?;
    Ok(id.map(Into::into))
}

#[cfg(test)]
#[path = "authority_tests.rs"]
mod tests;
