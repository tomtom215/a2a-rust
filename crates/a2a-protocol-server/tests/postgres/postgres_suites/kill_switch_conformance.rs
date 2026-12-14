// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Kill-switch conformance (`conformance::halt`) for `PostgresHaltStore`.

#![cfg(feature = "conformance")]

use std::sync::Arc;

use a2a_protocol_server::conformance::halt::{check_handlers, check_store};
use a2a_protocol_server::store::HaltStore;

#[tokio::test]
#[ignore = "needs A2A_TEST_POSTGRES_URL"]
async fn the_postgres_halt_store_conforms() {
    use a2a_protocol_server::store::PostgresHaltStore;
    let admin_url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let admin = sqlx::postgres::PgPool::connect(&admin_url)
        .await
        .expect("connect");
    let name = format!("a2a_halt_conformance_{}", std::process::id());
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
    let open = move || {
        let url = url.clone();
        async move {
            let pool = sqlx::postgres::PgPool::connect(&url)
                .await
                .expect("connect");
            Arc::new(PostgresHaltStore::from_pool(pool).await.expect("open")) as Arc<dyn HaltStore>
        }
    };
    check_store(&open).await.assert_pass();
    check_handlers(&open).await.assert_pass();
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
    )))
    .execute(&admin)
    .await;
}
