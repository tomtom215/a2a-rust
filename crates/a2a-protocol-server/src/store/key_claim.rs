// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The claim of an idempotency key, written once for the four SQL stores
//! (`SqliteTaskStore`, `PostgresTaskStore` and their tenant-aware variants),
//! each of which kept its own copy of the same transaction until the claim
//! began binding what the send asked for (X4-13,
//! [`RequestFingerprint`](super::task_store::RequestFingerprint)).
//!
//! One transaction around the insert and the read that follows it: the
//! insert takes SQLite's write lock, and PostgreSQL's read is `FOR UPDATE`,
//! so a release landing between them cannot leave a losing claim seeing no
//! holder. The fingerprint is written in the same insert as the key, so a key
//! is never held without what it was claimed for (a key an earlier release
//! claimed holds none, and is answered by message identity alone,
//! [`IdempotencyHolder::answer`]).
//!
//! Every key table has a nullable `fingerprint` column, added to a table an
//! earlier release created: a replica of that release names neither the
//! column in its insert nor in its read, so it goes on working beside one of
//! this release during a rolling upgrade, and the keys it claims hold none.

use a2a_protocol_types::error::{A2aError, A2aResult};
use a2a_protocol_types::message::MessageId;
use a2a_protocol_types::task::TaskId;

use super::task_store::{IdempotencyClaim, IdempotencyHolder, RequestFingerprint};

/// A store's statements for its key table. `claim` binds the scope (when the
/// table has one), the key, the message id, the task id and the fingerprint,
/// in that order; `holder` binds the scope and the key, and reads
/// `message_id`, `task_id` and `fingerprint`.
pub struct KeySql {
    pub claim: &'static str,
    pub holder: &'static str,
}

/// One claim: the tenant scope of a tenant-aware store (`None` for a store
/// with one key space), what is claimed, and how long the claim stays pending
/// before an abandoned pre-commit claim can be reclaimed after a crash (F-015).
pub struct Claim<'a> {
    pub scope: Option<&'a str>,
    pub key: &'a str,
    pub message_id: &'a MessageId,
    pub task_id: &'a TaskId,
    pub fingerprint: Option<&'a RequestFingerprint>,
    pub pending_lease: std::time::Duration,
}

const VANISHED: &str = "idempotency key was neither claimed nor held; the row vanished \
                        inside the claiming transaction";

/// A holder read back from a key table. A stored fingerprint that is not 32
/// bytes is an error, not a key without one: the key would then be answered
/// as a retry whatever the request (fail closed).
fn holder(
    message: String,
    task: String,
    fingerprint: Option<Vec<u8>>,
    pending: bool,
) -> Result<IdempotencyHolder, sqlx::Error> {
    let fingerprint = fingerprint
        .map(|bytes| {
            RequestFingerprint::from_slice(&bytes).ok_or_else(|| {
                sqlx::Error::Decode(
                    "an idempotency key's stored fingerprint is not 32 bytes".into(),
                )
            })
        })
        .transpose()?;
    Ok(
        IdempotencyHolder::new(MessageId::new(message), TaskId::new(task))
            .with_fingerprint(fingerprint)
            .with_pending(pending),
    )
}

#[cfg(feature = "sqlite")]
pub mod sqlite;

#[cfg(feature = "postgres")]
pub mod postgres {
    use sqlx::Row as _;
    use sqlx::postgres::{PgRow, Postgres};

    use super::{A2aError, A2aResult, Claim, IdempotencyClaim, IdempotencyHolder, KeySql};
    use crate::sql_error::{Db, sql_error};

    fn err(e: &sqlx::Error) -> A2aError {
        sql_error(Db::Postgres, "postgres error", e)
    }

    /// The holder a row of a key table names.
    pub fn holder(row: &PgRow) -> Result<IdempotencyHolder, sqlx::Error> {
        super::holder(
            row.try_get("message_id")?,
            row.try_get("task_id")?,
            row.try_get("fingerprint")?,
            row.try_get("is_pending")?,
        )
    }

    /// Claims `claim.key` in `tx`, which the caller began (with its retry of
    /// a dropped connection), or answers who holds it; commits `tx`.
    pub async fn claim(
        mut tx: sqlx::Transaction<'_, Postgres>,
        sql: &KeySql,
        claim: Claim<'_>,
    ) -> A2aResult<IdempotencyClaim> {
        let mut insert = sqlx::query(sql.claim);
        if let Some(scope) = claim.scope {
            insert = insert.bind(scope);
        }
        let inserted = insert
            .bind(claim.key)
            .bind(claim.message_id.0.as_str())
            .bind(claim.task_id.0.as_str())
            .bind(claim.fingerprint.map(|f| f.as_bytes().to_vec()))
            .bind(claim.pending_lease.as_secs_f64())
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
}
