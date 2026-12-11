// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The `SQLite` stores' idempotency-key claim: [`super`]'s transaction on a
//! `SQLite` pool.

use sqlx::Row as _;
use sqlx::sqlite::{SqlitePool, SqliteRow};

use super::{A2aError, A2aResult, Claim, IdempotencyClaim, IdempotencyHolder, KeySql};
use crate::sql_error::{Db, sql_error};

fn err(e: &sqlx::Error) -> A2aError {
    sql_error(Db::Sqlite, "sqlite error", e)
}

/// The holder a row of a key table names.
pub fn holder(row: &SqliteRow) -> Result<IdempotencyHolder, sqlx::Error> {
    let pending: i64 = row.try_get("is_pending")?;
    super::holder(
        row.try_get("message_id")?,
        row.try_get("task_id")?,
        row.try_get("fingerprint")?,
        pending != 0,
    )
}

/// Claims `claim.key`, or answers who holds it.
pub async fn claim(
    pool: &SqlitePool,
    sql: &KeySql,
    claim: Claim<'_>,
) -> A2aResult<IdempotencyClaim> {
    let lease_ms = i64::try_from(claim.pending_lease.as_millis()).unwrap_or(i64::MAX);
    let mut tx = crate::sqlite_pool::begin_immediate(pool)
        .await
        .map_err(|e| err(&e))?;
    let mut insert = sqlx::query(sql.claim);
    if let Some(scope) = claim.scope {
        insert = insert.bind(scope);
    }
    let inserted = insert
        .bind(claim.key)
        .bind(claim.message_id.0.as_str())
        .bind(claim.task_id.0.as_str())
        .bind(claim.fingerprint.map(|f| f.as_bytes().to_vec()))
        .bind(lease_ms)
        .execute(&mut *tx)
        .await
        .map_err(|e| err(&e))?
        .rows_affected();
    if inserted == 1 {
        tx.commit().await.map_err(|e| err(&e))?;
        return Ok(IdempotencyClaim::Claimed);
    }
    let mut read = sqlx::query(sql.holder);
    if let Some(scope) = claim.scope {
        read = read.bind(scope);
    }
    let row = read
        .bind(claim.key)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| err(&e))?;
    tx.commit().await.map_err(|e| err(&e))?;
    let row = row.ok_or_else(|| A2aError::internal(super::VANISHED))?;
    Ok(holder(&row)
        .map_err(|e| err(&e))?
        .answer(claim.message_id, claim.fingerprint))
}

/// Adds `column` of type `sql_type` to `table` unless it already exists.
async fn add_column(
    pool: &SqlitePool,
    table: &'static str,
    column: &'static str,
    sql_type: &'static str,
) -> Result<(), sqlx::Error> {
    let has = || async {
        let found: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2")
                .bind(table)
                .bind(column)
                .fetch_one(pool)
                .await?;
        Ok::<_, sqlx::Error>(found > 0)
    };
    if has().await? {
        return Ok(());
    }
    // `table`, `column`, and `sql_type` are `&'static str` literals from this crate.
    let alter = format!("ALTER TABLE {table} ADD COLUMN {column} {sql_type}");
    match sqlx::query(sqlx::AssertSqlSafe(alter)).execute(pool).await {
        Ok(_) => Ok(()),
        Err(_) if has().await? => Ok(()),
        Err(e) => Err(e),
    }
}

/// Adds the `fingerprint` column to the key table `table` unless it has
/// it. `SQLite` has no `ADD COLUMN IF NOT EXISTS`: the column list is
/// read first, and an `ALTER` that lost a race to another process adding
/// the column is success, as `sqlite_store::add_applied_seq`'s is.
pub async fn add_fingerprint(pool: &SqlitePool, table: &'static str) -> Result<(), sqlx::Error> {
    add_column(pool, table, "fingerprint", "BLOB").await
}

/// Adds the `pending_until` column (epoch millis; `NULL` = committed) to
/// `table` unless it already has it (F-015).
pub async fn add_pending_until(pool: &SqlitePool, table: &'static str) -> Result<(), sqlx::Error> {
    add_column(pool, table, "pending_until", "INTEGER").await
}
