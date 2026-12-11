// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The tables and conversions of [`SqliteAuditStore`](super::SqliteAuditStore).

use a2a_protocol_extensions::audit::{Checkpoint, MERKLE_CHECKPOINT_KIND};
use a2a_protocol_types::error::{A2aError, A2aResult};
use sqlx::sqlite::SqlitePool;

pub(super) const SCHEMA: [&str; 6] = [
    "CREATE TABLE IF NOT EXISTS a2a_audit_records (
        chain   TEXT    NOT NULL,
        seq     INTEGER NOT NULL CHECK (seq > 0),
        time_ms INTEGER NOT NULL,
        hash    TEXT    NOT NULL,
        record  TEXT    NOT NULL,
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
    // Maintained catalog of active chains so `chains()` stays O(chains).
    "CREATE TABLE IF NOT EXISTS a2a_audit_chains (
        chain TEXT PRIMARY KEY
    )",
];

pub(super) const BACKFILL_CHAINS_SQL: &str = "INSERT INTO a2a_audit_chains (chain)
     SELECT chain FROM a2a_audit_records
     UNION
     SELECT chain FROM a2a_audit_checkpoints
     ON CONFLICT (chain) DO NOTHING";

pub(super) const REGISTER_CHAIN_SQL: &str =
    "INSERT INTO a2a_audit_chains (chain) VALUES (?1) ON CONFLICT (chain) DO NOTHING";

pub(super) const PRUNE_EMPTY_CHAIN_SQL: &str = "DELETE FROM a2a_audit_chains
     WHERE chain = ?1
       AND NOT EXISTS (SELECT 1 FROM a2a_audit_records WHERE chain = ?1)
       AND NOT EXISTS (SELECT 1 FROM a2a_audit_checkpoints WHERE chain = ?1)";

pub(super) fn db(e: &sqlx::Error) -> A2aError {
    crate::sql_error::sql_error(crate::sql_error::Db::Sqlite, "sqlite audit store", e)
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

pub(super) async fn put_checkpoint(pool: &SqlitePool, checkpoint: &Checkpoint) -> A2aResult<()> {
    let encoded = json(checkpoint)?;
    if checkpoint.kind == MERKLE_CHECKPOINT_KIND {
        let done = sqlx::query(
            "INSERT INTO a2a_audit_checkpoints (chain, seq, kind, checkpoint) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (chain, seq, kind) DO NOTHING",
        )
        .bind(&checkpoint.chain)
        .bind(i64_of(checkpoint.seq))
        .bind(&checkpoint.kind)
        .bind(&encoded)
        .execute(pool)
        .await
        .map_err(|e| db(&e))?;
        if done.rows_affected() == 0 {
            let existing: Option<String> = sqlx::query_scalar(
                "SELECT checkpoint FROM a2a_audit_checkpoints WHERE chain = ?1 AND seq = ?2 AND kind = ?3",
            )
            .bind(&checkpoint.chain)
            .bind(i64_of(checkpoint.seq))
            .bind(&checkpoint.kind)
            .fetch_optional(pool)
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
        sqlx::query(REGISTER_CHAIN_SQL)
            .bind(&checkpoint.chain)
            .execute(pool)
            .await
            .map_err(|e| db(&e))?;
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO a2a_audit_checkpoints (chain, seq, kind, checkpoint) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (chain, seq, kind) DO UPDATE SET checkpoint = excluded.checkpoint",
    )
    .bind(&checkpoint.chain)
    .bind(i64_of(checkpoint.seq))
    .bind(&checkpoint.kind)
    .bind(&encoded)
    .execute(pool)
    .await
    .map_err(|e| db(&e))?;
    sqlx::query(REGISTER_CHAIN_SQL)
        .bind(&checkpoint.chain)
        .execute(pool)
        .await
        .map_err(|e| db(&e))?;
    Ok(())
}
