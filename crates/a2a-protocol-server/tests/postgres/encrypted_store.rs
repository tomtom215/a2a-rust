// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

#[path = "../support/encrypted_store.rs"]
mod shared;
use shared::seals_at_rest;

use std::sync::Arc;

#[tokio::test]
#[ignore = "requires a live PostgreSQL server (set A2A_TEST_POSTGRES_URL)"]
async fn the_postgres_stores_hold_only_sealed_parts() {
    use a2a_protocol_server::store::{
        PostgresTaskStore, TenantAwarePostgresTaskStore, TenantContext,
    };

    let admin_url = std::env::var("A2A_TEST_POSTGRES_URL")
        .expect("A2A_TEST_POSTGRES_URL must point at a live PostgreSQL server");
    let (base, _) = admin_url.rsplit_once('/').expect("a database path");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let name = format!("a2a_test_sealed_{nanos}");
    let admin = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&admin_url)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
        .execute(&admin)
        .await
        .unwrap();
    let url = format!("{base}/{name}");
    let store = PostgresTaskStore::new(&url).await.unwrap();
    seals_at_rest(Arc::new(store)).await;
    let tenants = TenantAwarePostgresTaskStore::new(&url).await.unwrap();
    TenantContext::scope("acme", seals_at_rest(Arc::new(tenants))).await;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"
    )))
    .execute(&admin)
    .await
    .unwrap();
}
