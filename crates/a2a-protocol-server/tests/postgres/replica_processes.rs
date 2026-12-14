// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

#[path = "../support/replica_processes.rs"]
mod shared;
use shared::{CHILD, replicas_share_one_task_at_a_time, run_replica_child};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "child process helper; invoked by postgres_replica_processes_share_one_task_at_a_time"]
async fn serve_as_a_replica_process() {
    run_replica_child().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a live PostgreSQL: A2A_TEST_POSTGRES_URL"]
async fn postgres_replica_processes_share_one_task_at_a_time() {
    if std::env::var_os(CHILD).is_some() {
        return;
    }
    let admin = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let name = "a2a_replica_processes";
    let pool = sqlx::postgres::PgPool::connect(&admin)
        .await
        .expect("admin");
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
    )))
    .execute(&pool)
    .await;
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
        .execute(&pool)
        .await
        .expect("create");
    let url = format!("{}/{name}", admin.rsplit_once('/').expect("path").0);
    replicas_share_one_task_at_a_time(&url, "replica_processes::serve_as_a_replica_process", true)
        .await;
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
    )))
    .execute(&pool)
    .await;
}
