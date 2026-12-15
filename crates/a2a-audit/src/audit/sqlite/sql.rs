// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The tables and conversions of [`SqliteAuditStore`](super::SqliteAuditStore).

use a2a_protocol_extensions::audit::{Checkpoint, MERKLE_CHECKPOINT_KIND};
use a2a_protocol_types::error::{A2aError, A2aResult};
use sqlx::sqlite::SqlitePool;

pub(super) const SCHEMA: [&str; 5] = [
    "CREATE TABLE IF NOT EXISTS a2a_audit_records (
        chain         TEXT    NOT NULL,
        seq           INTEGER NOT NULL CHECK (seq > 0),
        time_ms       INTEGER NOT NULL,
        hash          TEXT    NOT NULL,
        record        TEXT    NOT NULL,
        wal_record_id TEXT,
        PRIMARY KEY (chain, seq)
    )",
    "CREATE TABLE IF NOT EXISTS a2a_audit_checkpoints (
        chain      TEXT    NOT NULL,
        seq        INTEGER NOT NULL,
        kind       TEXT    NOT NULL,
        checkpoint TEXT    NOT NULL,
        PRIMARY KEY (chain, seq, kind)
    )",
    "CREATE TABLE IF NOT EXISTS a2a_audit_holds (
        chain     TEXT PRIMARY KEY,
        reason    TEXT NOT NULL,
        placed_at TEXT NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_a2a_audit_records_time ON a2a_audit_records(chain, time_ms)",
    // One row per person per chain, for AuditPrivacy; deleting a row is
    // what erases that person from the records sealed under its key.
    "CREATE TABLE IF NOT EXISTS a2a_audit_subject_keys (
        chain   TEXT NOT NULL,
        lookup  TEXT NOT NULL,
        sid     TEXT NOT NULL,
        wrapped TEXT NOT NULL,
        PRIMARY KEY (chain, lookup),
        UNIQUE (chain, sid)
    )",
];

const CREATE_CHAINS_SQL: &str = "CREATE TABLE IF NOT EXISTS a2a_audit_chains (
    chain TEXT PRIMARY KEY
)";

const BACKFILL_CHAINS_SQL: &str = "INSERT OR IGNORE INTO a2a_audit_chains (chain)
     SELECT chain FROM a2a_audit_records
     UNION
     SELECT chain FROM a2a_audit_checkpoints";

/// Creates and once-backfills `a2a_audit_chains` atomically inside a single
/// `BEGIN IMMEDIATE` transaction so concurrent startups never skip pre-existing
/// chains (`AUD-P2-04`).
pub(super) async fn ensure_chains_catalog(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let exists: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'a2a_audit_chains'",
    )
    .fetch_one(pool)
    .await?;
    if exists > 0 {
        return Ok(());
    }
    let mut tx = a2a_protocol_server::_internal::sqlite_pool::begin_immediate(pool).await?;
    sqlx::query(CREATE_CHAINS_SQL).execute(&mut *tx).await?;
    sqlx::query(BACKFILL_CHAINS_SQL).execute(&mut *tx).await?;
    tx.commit().await
}

/// Ensures the nullable `wal_record_id` column and partial unique index exist
/// on `a2a_audit_records` for idempotent WAL replay, upgrading
/// pre-existing databases cleanly without losing rows.
pub(super) async fn ensure_wal_record_id_column(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let has_col: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pragma_table_info('a2a_audit_records') WHERE name = 'wal_record_id')",
    )
    .fetch_one(pool)
    .await?;
    if !has_col {
        let mut tx = a2a_protocol_server::_internal::sqlite_pool::begin_immediate(pool).await?;
        let still_missing: bool = sqlx::query_scalar(
            "SELECT NOT EXISTS (SELECT 1 FROM pragma_table_info('a2a_audit_records') WHERE name = 'wal_record_id')",
        )
        .fetch_one(&mut *tx)
        .await?;
        if still_missing {
            sqlx::query("ALTER TABLE a2a_audit_records ADD COLUMN wal_record_id TEXT")
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
    }
    sqlx::query(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_a2a_audit_records_wal_id
         ON a2a_audit_records(chain, wal_record_id)
         WHERE wal_record_id IS NOT NULL",
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub(super) const REGISTER_CHAIN_SQL: &str =
    "INSERT OR IGNORE INTO a2a_audit_chains (chain) VALUES (?1)";

pub(super) const PRUNE_EMPTY_CHAIN_SQL: &str = "DELETE FROM a2a_audit_chains
     WHERE chain = ?1
       AND NOT EXISTS (SELECT 1 FROM a2a_audit_records WHERE chain = ?1)
       AND NOT EXISTS (SELECT 1 FROM a2a_audit_checkpoints WHERE chain = ?1)";

pub(super) fn db(e: &sqlx::Error) -> A2aError {
    a2a_protocol_server::_internal::sql_error::sql_error(
        a2a_protocol_server::_internal::sql_error::Db::Sqlite,
        "sqlite audit store",
        e,
    )
}

pub(super) fn json<T: serde::Serialize>(v: &T) -> A2aResult<String> {
    serde_json::to_string(v).map_err(|e| A2aError::internal(format!("audit serialization: {e}")))
}

pub(super) fn parse<T: serde::de::DeserializeOwned>(s: &str) -> A2aResult<T> {
    serde_json::from_str(s).map_err(|e| A2aError::internal(format!("audit row is not valid: {e}")))
}

#[allow(clippy::cast_possible_wrap)]
pub(super) const fn i64_of(seq: u64) -> i64 {
    seq as i64
}

#[allow(clippy::cast_sign_loss)]
pub(super) const fn u64_of(seq: i64) -> u64 {
    seq as u64
}

async fn put_merkle_checkpoint(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    checkpoint: &Checkpoint,
    encoded: &str,
) -> A2aResult<()> {
    let done = sqlx::query(
        "INSERT INTO a2a_audit_checkpoints (chain, seq, kind, checkpoint) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (chain, seq, kind) DO NOTHING",
    )
    .bind(&checkpoint.chain)
    .bind(i64_of(checkpoint.seq))
    .bind(&checkpoint.kind)
    .bind(encoded)
    .execute(&mut **tx)
    .await
    .map_err(|e| db(&e))?;
    if done.rows_affected() == 0 {
        let existing: Option<String> = sqlx::query_scalar(
            "SELECT checkpoint FROM a2a_audit_checkpoints WHERE chain = ?1 AND seq = ?2 AND kind = ?3",
        )
        .bind(&checkpoint.chain)
        .bind(i64_of(checkpoint.seq))
        .bind(&checkpoint.kind)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|e| db(&e))?;
        if let Some(raw) = existing {
            let prev: Checkpoint = parse(&raw)?;
            if prev.hash != checkpoint.hash || prev.leaves != checkpoint.leaves {
                return Err(A2aError::invalid_params(format!(
                    "conflicting merkle checkpoint already exists for chain {:?} at seq {}",
                    checkpoint.chain, checkpoint.seq
                )));
            }
        }
    }
    Ok(())
}

pub(super) async fn put_checkpoint(pool: &SqlitePool, checkpoint: &Checkpoint) -> A2aResult<()> {
    let encoded = json(checkpoint)?;
    let mut tx = a2a_protocol_server::_internal::sqlite_pool::begin_immediate(pool)
        .await
        .map_err(|e| db(&e))?;
    if checkpoint.kind == MERKLE_CHECKPOINT_KIND {
        if let Err(err) = put_merkle_checkpoint(&mut tx, checkpoint, &encoded).await {
            let _ = tx.rollback().await;
            return Err(err);
        }
    } else {
        sqlx::query(
            "INSERT INTO a2a_audit_checkpoints (chain, seq, kind, checkpoint) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (chain, seq, kind) DO UPDATE SET checkpoint = excluded.checkpoint",
        )
        .bind(&checkpoint.chain)
        .bind(i64_of(checkpoint.seq))
        .bind(&checkpoint.kind)
        .bind(&encoded)
        .execute(&mut *tx)
        .await
        .map_err(|e| db(&e))?;
    }
    sqlx::query(REGISTER_CHAIN_SQL)
        .bind(&checkpoint.chain)
        .execute(&mut *tx)
        .await
        .map_err(|e| db(&e))?;
    tx.commit().await.map_err(|e| db(&e))?;
    Ok(())
}
