// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Metadata an artifact chunk carries when it is appended is kept on
//! PostgreSQL.

#[path = "../../support/artifact_append_metadata.rs"]
mod shared;

use std::sync::Arc;

use shared::keeps_appended_metadata;

#[tokio::test]
#[ignore = "needs A2A_TEST_POSTGRES_URL"]
async fn the_postgres_store_keeps_appended_metadata() {
    let admin_url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let admin = sqlx::postgres::PgPool::connect(&admin_url)
        .await
        .expect("connect");
    let name = format!("a2a_append_meta_{}", std::process::id());
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
    )))
    .execute(&admin)
    .await;
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
        .execute(&admin)
        .await
        .expect("create database");
    let url = format!("{}/{name}", admin_url.rsplit_once('/').expect("path").0);
    let store = a2a_protocol_server::store::PostgresTaskStore::new(&url)
        .await
        .expect("store");
    keeps_appended_metadata(Arc::new(store)).await;
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
    )))
    .execute(&admin)
    .await;
}
