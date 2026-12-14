// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The tables, statements and conversions of [`PostgresAuditStore`](super::PostgresAuditStore).

use a2a_protocol_extensions::audit::{Checkpoint, MERKLE_CHECKPOINT_KIND};
use a2a_protocol_types::error::{A2aError, A2aResult};
use sqlx::postgres::PgPool;

pub(super) const SCHEMA: [&str; 8] = [
    "CREATE TABLE IF NOT EXISTS a2a_audit_records (
        chain         TEXT    NOT NULL,
        seq           BIGINT  NOT NULL CHECK (seq > 0),
        time_ms       BIGINT  NOT NULL,
        hash          TEXT    NOT NULL,
        record        TEXT    NOT NULL,
        wal_record_id TEXT,
        PRIMARY KEY (chain, seq)
    )",
    "ALTER TABLE a2a_audit_records ADD COLUMN IF NOT EXISTS wal_record_id TEXT",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_a2a_audit_records_wal_id
     ON a2a_audit_records(chain, wal_record_id)
     WHERE wal_record_id IS NOT NULL",
    "CREATE TABLE IF NOT EXISTS a2a_audit_checkpoints (
        chain      TEXT    NOT NULL,
        seq        BIGINT  NOT NULL,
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
    // Created and backfilled atomically inside `pg_schema::apply`'s lock so
    // concurrent replica upgrades never skip pre-existing chains (`AUD-P2-04`).
    "DO $chains$ BEGIN
         IF to_regclass(format('%I.%I', current_schema(), 'a2a_audit_chains')) IS NULL THEN
             CREATE TABLE a2a_audit_chains (
                 chain TEXT PRIMARY KEY
             );
             INSERT INTO a2a_audit_chains (chain)
             SELECT chain FROM a2a_audit_records
             UNION
             SELECT chain FROM a2a_audit_checkpoints
             ON CONFLICT (chain) DO NOTHING;
         END IF;
     END $chains$",
];

pub(super) const REGISTER_CHAIN_SQL: &str =
    "INSERT INTO a2a_audit_chains (chain) VALUES ($1) ON CONFLICT (chain) DO NOTHING";

pub(super) const PRUNE_EMPTY_CHAIN_SQL: &str = "DELETE FROM a2a_audit_chains
     WHERE chain = $1
       AND NOT EXISTS (SELECT 1 FROM a2a_audit_records WHERE chain = $1)
       AND NOT EXISTS (SELECT 1 FROM a2a_audit_checkpoints WHERE chain = $1)";

/// Stores a sealed record unless its `(chain, seq)` or `(chain, wal_record_id)` is taken.
pub(super) const INSERT_SQL: &str =
    "INSERT INTO a2a_audit_records (chain, seq, time_ms, hash, record, wal_record_id)
                 VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT DO NOTHING";

/// Exclusive advisory lock on the logical base-chain namespace (62-bit key,
/// low bits `00`).
///
/// Taken exclusively by holds, purges, key GC, and unsharded appends (`chain == base`).
pub(super) const LOCK_BASE_SQL: &str =
    "SELECT pg_advisory_xact_lock(hashtextextended('a2a.audit:' || $1, 0) & (-4)::bigint)";

/// Shared advisory lock on the logical base-chain namespace (62-bit key,
/// low bits `00`).
///
/// Taken by sharded replica appends (`chain != base`) before [`LOCK_SHARD_SQL`]
/// so sibling shards append in parallel while serializing against exclusive
/// base-chain operations (holds, purges, key GC) without lock-upgrade deadlocks.
pub(super) const LOCK_BASE_SHARED_SQL: &str =
    "SELECT pg_advisory_xact_lock_shared(hashtextextended('a2a.audit:' || $1, 0) & (-4)::bigint)";

/// Exclusive advisory lock on the physical shard namespace (62-bit key, low
/// bits `01`, strictly disjoint from [`LOCK_BASE_SQL`] and [`LOCK_CATALOG_SQL`]).
pub(super) const LOCK_SHARD_SQL: &str = "SELECT pg_advisory_xact_lock((hashtextextended('a2a.audit:' || $1, 0) & (-4)::bigint) | 1::bigint)";

/// Exclusive advisory lock on the physical chain-catalog namespace (62-bit key,
/// low bits `10`, strictly disjoint from base and shard namespaces).
///
/// Acquired after [`LOCK_BASE_SQL`] by `delete_through*` before pruning
/// `a2a_audit_chains`, serializing against concurrent raw `append` and
/// `put_checkpoint` writes (`LOCK_CATALOG_SHARED_SQL`) without blocking raw
/// `append` behind `append_next`'s base lock.
pub(super) const LOCK_CATALOG_SQL: &str = "SELECT pg_advisory_xact_lock((hashtextextended('a2a.audit:' || $1, 0) & (-4)::bigint) | 2::bigint)";

/// Shared advisory lock on the physical chain-catalog namespace (62-bit key,
/// low bits `10`).
pub(super) const LOCK_CATALOG_SHARED_SQL: &str = "SELECT pg_advisory_xact_lock_shared((hashtextextended('a2a.audit:' || $1, 0) & (-4)::bigint) | 2::bigint)";

/// The chain's head, if it has one, with the database's clock in Unix
/// milliseconds, in the one row this always returns. `clock_timestamp()`, not
/// `now()`: the time of this statement, not of the transaction's start, which
/// is before the wait for the lock. `$1` is the chain.
pub(super) const HEAD_AND_CLOCK_SQL: &str = "SELECT h.seq, h.hash,
        floor(extract(epoch from clock_timestamp()) * 1000)::bigint AS now_ms
     FROM (SELECT 1) AS one
     LEFT JOIN LATERAL (
        SELECT seq, hash FROM a2a_audit_records WHERE chain = $1 ORDER BY seq DESC LIMIT 1
     ) AS h ON true";

pub(super) fn db(e: &sqlx::Error) -> A2aError {
    crate::sql_error::sql_error(crate::sql_error::Db::Postgres, "postgres audit store", e)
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
    pool: &PgPool,
    checkpoint: &Checkpoint,
    encoded: &str,
) -> A2aResult<()> {
    let mut tx = crate::store::pg_retry::checked(pool.begin())
        .await
        .map_err(|e| db(&e))?;
    // Shared catalog lock prevents a concurrent `delete_through*` from pruning
    // `a2a_audit_chains` out from under this checkpoint under READ COMMITTED.
    sqlx::query(LOCK_CATALOG_SHARED_SQL)
        .bind(&checkpoint.chain)
        .execute(&mut *tx)
        .await
        .map_err(|e| db(&e))?;
    let done = sqlx::query(
        "INSERT INTO a2a_audit_checkpoints (chain, seq, kind, checkpoint) VALUES ($1, $2, $3, $4)
         ON CONFLICT (chain, seq, kind) DO NOTHING",
    )
    .bind(&checkpoint.chain)
    .bind(i64_of(checkpoint.seq))
    .bind(&checkpoint.kind)
    .bind(encoded)
    .execute(&mut *tx)
    .await
    .map_err(|e| db(&e))?;
    if done.rows_affected() == 0 {
        let existing: Option<String> = sqlx::query_scalar(
            "SELECT checkpoint FROM a2a_audit_checkpoints WHERE chain = $1 AND seq = $2 AND kind = $3",
        )
        .bind(&checkpoint.chain)
        .bind(i64_of(checkpoint.seq))
        .bind(&checkpoint.kind)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| db(&e))?;
        if let Some(raw) = existing {
            let prev: Checkpoint = parse(&raw)?;
            if prev.hash != checkpoint.hash || prev.leaves != checkpoint.leaves {
                tx.rollback().await.map_err(|e| db(&e))?;
                return Err(A2aError::invalid_params(format!(
                    "conflicting merkle checkpoint already exists for chain {:?} at seq {}",
                    checkpoint.chain, checkpoint.seq
                )));
            }
        }
    }
    sqlx::query(REGISTER_CHAIN_SQL)
        .bind(&checkpoint.chain)
        .execute(&mut *tx)
        .await
        .map_err(|e| db(&e))?;
    tx.commit().await.map_err(|e| db(&e))?;
    Ok(())
}

pub(super) async fn put_checkpoint(pool: &PgPool, checkpoint: &Checkpoint) -> A2aResult<()> {
    let encoded = json(checkpoint)?;
    if checkpoint.kind == MERKLE_CHECKPOINT_KIND {
        return put_merkle_checkpoint(pool, checkpoint, &encoded).await;
    }
    let mut tx = crate::store::pg_retry::checked(pool.begin())
        .await
        .map_err(|e| db(&e))?;
    sqlx::query(LOCK_CATALOG_SHARED_SQL)
        .bind(&checkpoint.chain)
        .execute(&mut *tx)
        .await
        .map_err(|e| db(&e))?;
    sqlx::query(
        "INSERT INTO a2a_audit_checkpoints (chain, seq, kind, checkpoint) VALUES ($1, $2, $3, $4)
         ON CONFLICT (chain, seq, kind) DO UPDATE SET checkpoint = excluded.checkpoint",
    )
    .bind(&checkpoint.chain)
    .bind(i64_of(checkpoint.seq))
    .bind(&checkpoint.kind)
    .bind(&encoded)
    .execute(&mut *tx)
    .await
    .map_err(|e| db(&e))?;
    sqlx::query(REGISTER_CHAIN_SQL)
        .bind(&checkpoint.chain)
        .execute(&mut *tx)
        .await
        .map_err(|e| db(&e))?;
    tx.commit().await.map_err(|e| db(&e))?;
    Ok(())
}
