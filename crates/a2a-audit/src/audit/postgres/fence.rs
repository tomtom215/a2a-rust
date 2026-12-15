// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The append, and the key deletions, that share the chain's advisory lock:
//! a record is stored only while the keys it is sealed under exist, and a key
//! is deleted only while no record stored since its scan names it, or no
//! hold is placed (adversarial review N03 and S8, 2026-11-13). Every statement
//! runs on the one connection of its transaction: none asks the pool for a
//! second (A2).

use a2a_protocol_extensions::audit::AuditRecord;
use a2a_protocol_types::error::A2aResult;
use sqlx::Row;
use sqlx::postgres::PgPool;

use super::super::store::{NamedAppend, Sealer, logical_base, record_millis, wal_record_id_of};
use super::sql::{
    HEAD_AND_CLOCK_SQL, INSERT_SQL, INSERT_SUBJECT_REFS_SQL, LOCK_BASE_SHARED_SQL, LOCK_BASE_SQL,
    LOCK_CATALOG_SQL, LOCK_SHARD_SQL, PRUNE_EMPTY_CHAIN_SQL, REGISTER_CHAIN_SQL, db, extract_sids,
    i64_of, json, u64_of,
};

async fn acquire_append_locks(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    chain: &str,
    base: &str,
) -> A2aResult<()> {
    if chain == base {
        sqlx::query(LOCK_BASE_SQL)
            .bind(base)
            .execute(&mut **tx)
            .await
            .map_err(|e| db(&e))?;
    } else {
        sqlx::query(LOCK_BASE_SHARED_SQL)
            .bind(base)
            .execute(&mut **tx)
            .await
            .map_err(|e| db(&e))?;
        sqlx::query(LOCK_SHARD_SQL)
            .bind(chain)
            .execute(&mut **tx)
            .await
            .map_err(|e| db(&e))?;
    }
    Ok(())
}

/// Reads the head and stores the record that follows it in one transaction
/// using the deadlock-free disjoint base/shard advisory-lock protocol:
/// - Unsharded (`chain == base`): exclusive base lock ONLY (never shared->exclusive).
/// - Sharded (`chain != base`): shared base lock, then exclusive shard lock.
///
/// With `sids`, verifies every distinct key exists on the logical `base` chain
/// under the same lock hierarchy that key deletions take exclusively, and
/// indexes all referenced subject handles in `a2a_audit_subject_refs`.
pub(super) async fn append_next(
    pool: &PgPool,
    chain: &str,
    sids: &[String],
    seal: &Sealer<'_>,
) -> A2aResult<NamedAppend> {
    let base = logical_base(chain);
    let mut unique_sids: Vec<&str> = sids.iter().map(String::as_str).collect();
    unique_sids.sort_unstable();
    unique_sids.dedup();

    let mut tx = pool.begin().await.map_err(|e| db(&e))?;
    acquire_append_locks(&mut tx, chain, base).await?;
    if !unique_sids.is_empty() {
        let present: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM a2a_audit_subject_keys WHERE chain = $1 AND sid = ANY($2)",
        )
        .bind(base)
        .bind(&unique_sids)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| db(&e))?;
        if usize::try_from(present).unwrap_or(0) < unique_sids.len() {
            tx.rollback().await.map_err(|e| db(&e))?;
            return Ok(NamedAppend::KeyGone);
        }
    }
    let row = sqlx::query(HEAD_AND_CLOCK_SQL)
        .bind(chain)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| db(&e))?;
    let head = row
        .get::<Option<i64>, _>(0)
        .zip(row.get::<Option<String>, _>(1))
        .map(|(seq, hash)| (u64_of(seq), hash));
    let record: AuditRecord = seal(head, Some(row.get::<i64, _>(2))).await?;
    let wal_id = wal_record_id_of(&record);
    let encoded = json(&record)?;
    let done = sqlx::query(INSERT_SQL)
        .bind(&record.chain)
        .bind(i64_of(record.seq))
        .bind(record_millis(&record))
        .bind(&record.hash)
        .bind(&encoded)
        .bind(wal_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| db(&e))?;
    if done.rows_affected() == 1 {
        let ref_sids = extract_sids(&encoded, sids);
        if !ref_sids.is_empty() {
            sqlx::query(INSERT_SUBJECT_REFS_SQL)
                .bind(logical_base(&record.chain))
                .bind(&record.chain)
                .bind(i64_of(record.seq))
                .bind(&ref_sids)
                .execute(&mut *tx)
                .await
                .map_err(|e| db(&e))?;
        }
        sqlx::query(REGISTER_CHAIN_SQL)
            .bind(&record.chain)
            .execute(&mut *tx)
            .await
            .map_err(|e| db(&e))?;
        tx.commit().await.map_err(|e| db(&e))?;
        return Ok(NamedAppend::Stored(Box::new(record)));
    }
    tx.rollback().await.map_err(|e| db(&e))?;
    Ok(NamedAppend::Lost)
}

/// Deletes records through `seq` under the exclusive logical base lock unless
/// either `chain` or its logical base is under a legal hold.
pub(super) async fn delete_through_unless_held(
    pool: &PgPool,
    chain: &str,
    seq: u64,
) -> A2aResult<Option<u64>> {
    let base = logical_base(chain);
    let mut tx = pool.begin().await.map_err(|e| db(&e))?;
    sqlx::query(LOCK_BASE_SQL)
        .bind(base)
        .execute(&mut *tx)
        .await
        .map_err(|e| db(&e))?;
    let held: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM a2a_audit_holds WHERE chain IN ($1, $2))")
            .bind(chain)
            .bind(base)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| db(&e))?;
    if held {
        tx.rollback().await.map_err(|e| db(&e))?;
        return Ok(None);
    }
    sqlx::query(LOCK_CATALOG_SQL)
        .bind(chain)
        .execute(&mut *tx)
        .await
        .map_err(|e| db(&e))?;
    sqlx::query("DELETE FROM a2a_audit_subject_refs WHERE chain = $1 AND seq <= $2")
        .bind(chain)
        .bind(i64_of(seq))
        .execute(&mut *tx)
        .await
        .map_err(|e| db(&e))?;
    let done = sqlx::query("DELETE FROM a2a_audit_records WHERE chain = $1 AND seq <= $2")
        .bind(chain)
        .bind(i64_of(seq))
        .execute(&mut *tx)
        .await
        .map_err(|e| db(&e))?;
    sqlx::query(
        "DELETE FROM a2a_audit_checkpoints
         WHERE chain = $1 AND seq < $2 AND kind <> 'merkle'",
    )
    .bind(chain)
    .bind(i64_of(seq))
    .execute(&mut *tx)
    .await
    .map_err(|e| db(&e))?;
    sqlx::query(PRUNE_EMPTY_CHAIN_SQL)
        .bind(chain)
        .execute(&mut *tx)
        .await
        .map_err(|e| db(&e))?;
    tx.commit().await.map_err(|e| db(&e))?;
    Ok(Some(done.rows_affected()))
}

/// Deletes the key under the exclusive logical base lock unless an indexed
/// subject reference above `scanned_through` names its `sid`.
pub(super) async fn delete_key_unless_named(
    pool: &PgPool,
    chain: &str,
    lookup: &str,
    sid: &str,
    scanned_through: u64,
) -> A2aResult<bool> {
    let base = logical_base(chain);
    let mut tx = pool.begin().await.map_err(|e| db(&e))?;
    sqlx::query(LOCK_BASE_SQL)
        .bind(base)
        .execute(&mut *tx)
        .await
        .map_err(|e| db(&e))?;
    let done = sqlx::query(
        "DELETE FROM a2a_audit_subject_keys WHERE chain = $1 AND lookup = $2
         AND NOT EXISTS (SELECT 1 FROM a2a_audit_subject_refs
                         WHERE chain = $1 AND sid = $3 AND seq > $4)",
    )
    .bind(chain)
    .bind(lookup)
    .bind(sid)
    .bind(i64_of(scanned_through))
    .execute(&mut *tx)
    .await
    .map_err(|e| db(&e))?;
    tx.commit().await.map_err(|e| db(&e))?;
    Ok(done.rows_affected() == 1)
}

/// Multi-shard variant: deletes the key stored under `base_chain` under the
/// exclusive logical base lock unless any indexed subject reference across
/// `base_chain` or its `#replica/*` streams stored after the per-stream
/// `watermarks` (or on any newly appearing shard at `seq > 0`) names `sid`.
pub(super) async fn delete_key_unless_named_across(
    pool: &PgPool,
    base_chain: &str,
    lookup: &str,
    sid: &str,
    watermarks: &[(String, u64)],
) -> A2aResult<bool> {
    let wm_chains: Vec<&str> = watermarks.iter().map(|(c, _)| c.as_str()).collect();
    let wm_seqs: Vec<i64> = watermarks.iter().map(|(_, s)| i64_of(*s)).collect();
    let mut tx = pool.begin().await.map_err(|e| db(&e))?;
    sqlx::query(LOCK_BASE_SQL)
        .bind(base_chain)
        .execute(&mut *tx)
        .await
        .map_err(|e| db(&e))?;
    let done = sqlx::query(
        "DELETE FROM a2a_audit_subject_keys
         WHERE chain = $1 AND lookup = $2
           AND NOT EXISTS (
               SELECT 1
               FROM a2a_audit_subject_refs r
               LEFT JOIN unnest($3::text[], $4::bigint[]) AS w(chain, scanned)
                 ON w.chain = r.chain
               WHERE r.base_chain = $1
                 AND r.sid = $5
                 AND r.seq > COALESCE(w.scanned, 0)
           )",
    )
    .bind(base_chain)
    .bind(lookup)
    .bind(&wm_chains)
    .bind(&wm_seqs)
    .bind(sid)
    .execute(&mut *tx)
    .await
    .map_err(|e| db(&e))?;
    tx.commit().await.map_err(|e| db(&e))?;
    Ok(done.rows_affected() == 1)
}

/// Deletes the keys under the exclusive logical base lock unless a hold is
/// placed on `chain` or its logical base: all of them or none.
pub(super) async fn delete_keys_unless_held(
    pool: &PgPool,
    chain: &str,
    lookups: &[String],
) -> A2aResult<Option<Vec<String>>> {
    let base = logical_base(chain);
    let mut tx = pool.begin().await.map_err(|e| db(&e))?;
    sqlx::query(LOCK_BASE_SQL)
        .bind(base)
        .execute(&mut *tx)
        .await
        .map_err(|e| db(&e))?;
    let held: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM a2a_audit_holds WHERE chain IN ($1, $2))")
            .bind(chain)
            .bind(base)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| db(&e))?;
    if held {
        tx.rollback().await.map_err(|e| db(&e))?;
        return Ok(None);
    }
    let sids: Vec<String> = sqlx::query_scalar(
        "DELETE FROM a2a_audit_subject_keys WHERE chain = $1 AND lookup = ANY($2) RETURNING sid",
    )
    .bind(chain)
    .bind(lookups)
    .fetch_all(&mut *tx)
    .await
    .map_err(|e| db(&e))?;
    tx.commit().await.map_err(|e| db(&e))?;
    Ok(Some(sids))
}
