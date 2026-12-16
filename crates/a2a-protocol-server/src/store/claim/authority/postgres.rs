// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The claim authority in PostgreSQL. Its statements run on a task store's
//! pool, which pings a connection only when it has been idle
//! (`pg_retry::pool_options`), so each runs in [`pg_retry::checked`]: on a
//! connection pinged first.

use std::sync::Arc;

use super::SELECT;
use crate::store::pg_retry;

/// The PostgreSQL table, in the schema the claims table is made in.
const PG_CREATE: &str = "CREATE TABLE IF NOT EXISTS a2a_claim_authority (
    singleton SMALLINT PRIMARY KEY CHECK (singleton = 1),
    id        TEXT NOT NULL
)";

const PG_INSERT: &str = "INSERT INTO a2a_claim_authority (singleton, id) VALUES (1, $1) ON CONFLICT (singleton) DO NOTHING";

/// Resolved as the grant's statement resolves `a2a_task_claims`: by the
/// connection's `search_path`.
const PG_BOTH_HERE: &str = "SELECT to_regclass('a2a_task_claims') IS NOT NULL \
     AND to_regclass('a2a_claim_authority') IS NOT NULL";

/// [`super::sqlite_establish`] for PostgreSQL. The table is made under the
/// crate's schema lock; the row by whichever replica's insert commits first.
///
/// # Errors
///
/// Returns any `sqlx::Error` while creating or querying `a2a_claim_authority`.
pub async fn pg_establish(pool: &sqlx::PgPool) -> Result<Arc<str>, sqlx::Error> {
    crate::store::pg_schema::apply(pool, &[PG_CREATE]).await?;
    pg_retry::checked(
        sqlx::query(PG_INSERT)
            .bind(uuid::Uuid::new_v4().to_string())
            .execute(pool),
    )
    .await?;
    let id: String = pg_retry::checked(sqlx::query_scalar(SELECT).fetch_one(pool)).await?;
    Ok(id.into())
}

/// [`super::sqlite_read`] for PostgreSQL.
///
/// # Errors
///
/// Returns any `sqlx::Error` while checking table presence or reading `a2a_claim_authority`.
pub async fn pg_read(pool: &sqlx::PgPool) -> Result<Option<Arc<str>>, sqlx::Error> {
    if !pg_retry::checked(sqlx::query_scalar::<_, bool>(PG_BOTH_HERE).fetch_one(pool)).await? {
        return Ok(None);
    }
    let id: Option<String> =
        pg_retry::checked(sqlx::query_scalar(SELECT).fetch_optional(pool)).await?;
    Ok(id.map(Into::into))
}
