// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

#[path = "../support/applied_position.rs"]
mod shared;
use shared::keeps_the_applied_position;

use a2a_protocol_server::store::TenantContext;

/// A scratch `PostgreSQL` database for one test, as `postgres_store_tests`
/// makes them: `A2A_TEST_POSTGRES_URL` names the server's admin database.
async fn scratch_postgres(prefix: &str) -> (String, impl AsyncFnOnce()) {
    let admin_url = std::env::var("A2A_TEST_POSTGRES_URL")
        .expect("A2A_TEST_POSTGRES_URL must point at a live PostgreSQL server");
    let (base, _) = admin_url.rsplit_once('/').expect("a database path");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let name = format!("a2a_test_{prefix}_{nanos}");
    let admin = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&admin_url)
        .await
        .expect("admin");
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
        .execute(&admin)
        .await
        .expect("create");
    let url = format!("{base}/{name}");
    (url, async move || {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"
        )))
        .execute(&admin)
        .await
        .expect("drop");
    })
}

#[tokio::test]
#[ignore = "requires a live PostgreSQL server (set A2A_TEST_POSTGRES_URL)"]
async fn the_postgres_stores_keep_the_applied_position() {
    use a2a_protocol_server::store::{PostgresTaskStore, TenantAwarePostgresTaskStore};

    let (url, drop_db) = scratch_postgres("applied").await;
    let store = PostgresTaskStore::new(&url).await.expect("store");
    keeps_the_applied_position(&store).await;
    let tenants = TenantAwarePostgresTaskStore::new(&url)
        .await
        .expect("store");
    TenantContext::scope("acme", keeps_the_applied_position(&tenants)).await;
    drop((store, tenants));
    drop_db().await;

    let (url, drop_db) = scratch_postgres("applied_migrated").await;
    let store = PostgresTaskStore::with_migrations(&url)
        .await
        .expect("store");
    keeps_the_applied_position(&store).await;
    drop(store);
    drop_db().await;
}

/// A database an earlier version created gains the column when the new code
/// opens it.
#[tokio::test]
#[ignore = "requires a live PostgreSQL server (set A2A_TEST_POSTGRES_URL)"]
async fn a_postgres_database_from_before_the_column_gains_it() {
    use a2a_protocol_server::store::{PostgresTaskStore, TenantAwarePostgresTaskStore};

    let (url, drop_db) = scratch_postgres("applied_old").await;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("pool");
    for ddl in [
        "CREATE TABLE tasks (id TEXT PRIMARY KEY, context_id TEXT NOT NULL, \
         state TEXT NOT NULL, data JSONB NOT NULL, \
         created_at TIMESTAMPTZ NOT NULL DEFAULT now(), \
         updated_at TIMESTAMPTZ NOT NULL DEFAULT now())",
        "CREATE TABLE tenant_tasks (tenant_id TEXT NOT NULL DEFAULT '', id TEXT NOT NULL, \
         context_id TEXT NOT NULL, state TEXT NOT NULL, data JSONB NOT NULL, \
         created_at TIMESTAMPTZ NOT NULL DEFAULT now(), \
         updated_at TIMESTAMPTZ NOT NULL DEFAULT now(), PRIMARY KEY (tenant_id, id))",
    ] {
        sqlx::query(ddl).execute(&pool).await.expect("old schema");
    }
    let store = PostgresTaskStore::from_pool(pool.clone())
        .await
        .expect("opened");
    keeps_the_applied_position(&store).await;
    let tenants = TenantAwarePostgresTaskStore::from_pool(pool.clone())
        .await
        .expect("opened");
    TenantContext::scope("acme", keeps_the_applied_position(&tenants)).await;
    drop((store, tenants));
    pool.close().await;
    drop_db().await;
}
