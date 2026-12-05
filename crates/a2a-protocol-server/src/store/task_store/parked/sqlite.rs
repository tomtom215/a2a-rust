// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The SQLite stores' page of parked tasks (see the parent module).

/// A page from a `tasks` or `tenant_tasks` table of SQLite.
pub async fn sqlite(
    pool: &sqlx::SqlitePool,
    partitioned: bool,
    after: Option<&super::ParkedTask>,
    limit: usize,
) -> Result<Vec<super::ParkedTask>, sqlx::Error> {
    let question = |_: usize| "?".to_owned();
    let (partition, id) = after.map_or(("", ""), |a| (a.partition.as_str(), a.task_id.as_str()));
    if partitioned {
        let sql = super::tenant_sql(|n| format!("?{n}"));
        return sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(partition)
            .bind(id)
            .bind(super::bound(limit))
            .fetch_all(pool)
            .await
            .map(super::rows);
    }
    if !partition.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(sqlx::AssertSqlSafe(super::plain_sql(question)))
        .bind(id)
        .bind(super::bound(limit))
        .fetch_all(pool)
        .await
        .map(super::rows)
}
