// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Release audit F6: `CancelTask` writes the status and nothing else on
//! PostgreSQL.

#[path = "../../support/cancel_keeps_concurrent_writes.rs"]
mod shared;

use std::sync::Arc;

use shared::cancel_keeps_the_concurrent_write;

#[tokio::test]
#[ignore = "needs A2A_TEST_POSTGRES_URL"]
async fn postgres() {
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let admin = sqlx::postgres::PgPool::connect(&url)
        .await
        .expect("connect");
    let name = format!("a2a_cancel_delta_{}", std::process::id());
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
    )))
    .execute(&admin)
    .await;
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
        .execute(&admin)
        .await
        .expect("create database");
    let db_url = format!("{}/{name}", url.rsplit_once('/').expect("path").0);
    let store = a2a_protocol_server::store::PostgresTaskStore::new(&db_url)
        .await
        .expect("store");
    cancel_keeps_the_concurrent_write(Arc::new(store)).await;
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
    )))
    .execute(&admin)
    .await;
    admin.close().await;
}
