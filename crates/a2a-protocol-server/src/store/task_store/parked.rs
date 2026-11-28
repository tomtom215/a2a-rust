// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The tasks parked at `input-required` or `auth-required` in every
//! partition a store keeps ([`TaskStore::parked_tasks`]): what a halt
//! reaches that no turn runs (X2-7).
//!
//! [`TaskStore::parked_tasks`]: super::TaskStore::parked_tasks

/// A parked task, by its partition and its id.
///
/// The partition is the tenant, and the caller when callers are isolated, as
/// [`TenantContext::partition`](crate::store::TenantContext::partition)
/// names it; `""` for a store without partitions. Ordered by partition, then
/// id: the order a listing pages in, and its cursor.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ParkedTask {
    /// The partition the task is kept under.
    pub partition: String,
    /// The task's id.
    pub task_id: String,
}

/// A page of [`TaskStore::parked_tasks`](super::TaskStore::parked_tasks):
/// `None` when the store cannot list them.
pub type ParkedPage<'a> = std::pin::Pin<
    Box<
        dyn std::future::Future<
                Output = a2a_protocol_types::error::A2aResult<Option<Vec<ParkedTask>>>,
            > + Send
            + 'a,
    >,
>;

/// The states a parked task is in, as the SQL stores write them.
#[cfg(any(feature = "sqlite", feature = "postgres"))]
const PARKED_STATES: &str = "('TASK_STATE_INPUT_REQUIRED', 'TASK_STATE_AUTH_REQUIRED')";

/// The ids of `tasks` that are parked, after `after` in the one partition
/// `""`, at most `limit`: an unpartitioned store's page.
pub fn unpartitioned<'a>(
    tasks: impl Iterator<Item = (&'a str, &'a a2a_protocol_types::task::Task)>,
    after: Option<&ParkedTask>,
    limit: usize,
) -> Vec<ParkedTask> {
    if after.is_some_and(|a| !a.partition.is_empty()) {
        return Vec::new();
    }
    let mut ids: Vec<&str> = tasks
        .filter(|(_, task)| task.status.state.is_interrupted())
        .map(|(id, _)| id)
        .filter(|id| after.is_none_or(|a| *id > a.task_id.as_str()))
        .collect();
    ids.sort_unstable();
    ids.truncate(limit);
    ids.into_iter()
        .map(|id| ParkedTask {
            partition: String::new(),
            task_id: id.to_owned(),
        })
        .collect()
}

#[cfg(any(feature = "sqlite", feature = "postgres"))]
fn plain_sql(placeholder: fn(usize) -> String) -> String {
    format!(
        "SELECT '' AS partition, id FROM tasks WHERE state IN {PARKED_STATES} \
         AND id > {} ORDER BY id LIMIT {}",
        placeholder(1),
        placeholder(2)
    )
}

#[cfg(any(feature = "sqlite", feature = "postgres"))]
fn tenant_sql(placeholder: fn(usize) -> String) -> String {
    format!(
        "SELECT tenant_id, id FROM tenant_tasks WHERE state IN {PARKED_STATES} \
         AND (tenant_id > {p1} OR (tenant_id = {p1} AND id > {p2})) \
         ORDER BY tenant_id, id LIMIT {p3}",
        p1 = placeholder(1),
        p2 = placeholder(2),
        p3 = placeholder(3)
    )
}

#[cfg(any(feature = "sqlite", feature = "postgres"))]
fn rows(rows: Vec<(String, String)>) -> Vec<ParkedTask> {
    rows.into_iter()
        .map(|(partition, task_id)| ParkedTask { partition, task_id })
        .collect()
}

#[cfg(any(feature = "sqlite", feature = "postgres"))]
fn bound(limit: usize) -> i64 {
    i64::try_from(limit).unwrap_or(i64::MAX)
}

/// A page from a `tasks` or `tenant_tasks` table of SQLite.
#[cfg(feature = "sqlite")]
pub async fn sqlite(
    pool: &sqlx::SqlitePool,
    partitioned: bool,
    after: Option<&ParkedTask>,
    limit: usize,
) -> Result<Vec<ParkedTask>, sqlx::Error> {
    let question = |_: usize| "?".to_owned();
    let (partition, id) = after.map_or(("", ""), |a| (a.partition.as_str(), a.task_id.as_str()));
    if partitioned {
        let sql = tenant_sql(|n| format!("?{n}"));
        return sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(partition)
            .bind(id)
            .bind(bound(limit))
            .fetch_all(pool)
            .await
            .map(rows);
    }
    if !partition.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(sqlx::AssertSqlSafe(plain_sql(question)))
        .bind(id)
        .bind(bound(limit))
        .fetch_all(pool)
        .await
        .map(rows)
}

/// A page from a `tasks` or `tenant_tasks` table of PostgreSQL.
#[cfg(feature = "postgres")]
pub async fn postgres(
    pool: &sqlx::PgPool,
    metrics: &dyn crate::metrics::Metrics,
    partitioned: bool,
    after: Option<&ParkedTask>,
    limit: usize,
) -> Result<Vec<ParkedTask>, sqlx::Error> {
    let dollar = |n: usize| format!("${n}");
    let (partition, id) = after.map_or(("", ""), |a| (a.partition.as_str(), a.task_id.as_str()));
    if !partitioned && !partition.is_empty() {
        return Ok(Vec::new());
    }
    let sql = if partitioned {
        tenant_sql(dollar)
    } else {
        plain_sql(dollar)
    };
    crate::store::pg_retry::retry(metrics, || {
        let query = sqlx::query_as::<_, (String, String)>(sqlx::AssertSqlSafe(sql.clone()));
        let query = if partitioned {
            query.bind(partition)
        } else {
            query
        };
        query.bind(id).bind(bound(limit)).fetch_all(pool)
    })
    .await
    .map(rows)
}

#[cfg(test)]
#[path = "parked_tests.rs"]
mod tests;
