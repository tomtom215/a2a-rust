// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Terminal-state stickiness and database health checks on PostgreSQL stores.

#[path = "../../support/terminal_state_store.rs"]
mod shared;

use std::sync::Arc;

use a2a_protocol_server::store::{PostgresTaskStore, TaskStore, TenantAwarePostgresTaskStore};
use shared::{interrupted_is_not_sticky, racing_terminal_writers_agree, terminal_is_sticky};

const URL_ENV: &str = "A2A_TEST_POSTGRES_URL";

/// A scratch database per test, force-dropped at the end.
struct TestDb {
    admin_url: String,
    name: String,
}

impl TestDb {
    async fn create(tag: &str) -> Self {
        let admin_url = std::env::var(URL_ENV)
            .unwrap_or_else(|_| panic!("{URL_ENV} must be set for the Postgres cases"));
        let name = format!("a2a_terminal_{tag}");
        let pool = sqlx::postgres::PgPool::connect(&admin_url)
            .await
            .expect("connect to admin database");
        let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
        )))
        .execute(&pool)
        .await;
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
            .execute(&pool)
            .await
            .expect("create scratch database");
        pool.close().await;
        Self { admin_url, name }
    }

    fn url(&self) -> String {
        let base = self.admin_url.rsplit_once('/').expect("url has a path").0;
        format!("{base}/{}", self.name)
    }

    async fn drop_db(self) {
        if let Ok(pool) = sqlx::postgres::PgPool::connect(&self.admin_url).await {
            let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
                "DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)",
                self.name
            )))
            .execute(&pool)
            .await;
            pool.close().await;
        }
    }
}

#[tokio::test]
#[ignore = "needs a live PostgreSQL (see the module docs)"]
async fn postgres_terminal_is_sticky() {
    let db = TestDb::create("sticky").await;
    terminal_is_sticky(&PostgresTaskStore::new(&db.url()).await.expect("store")).await;
    interrupted_is_not_sticky(&PostgresTaskStore::new(&db.url()).await.expect("store")).await;
    db.drop_db().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a live PostgreSQL (see the module docs)"]
async fn postgres_racing_terminal_writers_agree() {
    let db = TestDb::create("race").await;
    racing_terminal_writers_agree(Arc::new(
        PostgresTaskStore::new(&db.url()).await.expect("store"),
    ))
    .await;
    db.drop_db().await;
}

#[tokio::test]
#[ignore = "needs a live PostgreSQL (see the module docs)"]
async fn tenant_postgres_terminal_is_sticky() {
    let db = TestDb::create("tenant_sticky").await;
    let store = TenantAwarePostgresTaskStore::new(&db.url())
        .await
        .expect("store");
    terminal_is_sticky(&store).await;
    interrupted_is_not_sticky(&store).await;
    db.drop_db().await;
}

/// `health` asks the database: once it is dropped under a live store,
/// the store is unhealthy.
#[tokio::test]
#[ignore = "needs a live PostgreSQL (see the module docs)"]
async fn postgres_health_fails_once_the_database_is_gone() {
    let db = TestDb::create("health").await;
    let store = PostgresTaskStore::new(&db.url()).await.expect("store");
    assert!(store.health().await.is_ok());
    db.drop_db().await;
    assert!(store.health().await.is_err());
}

/// `health` asks the database: once it is dropped under a live store,
/// the store is unhealthy.
#[tokio::test]
#[ignore = "needs a live PostgreSQL (see the module docs)"]
async fn tenant_postgres_health_fails_once_the_database_is_gone() {
    let db = TestDb::create("tenant_health").await;
    let store = TenantAwarePostgresTaskStore::new(&db.url())
        .await
        .expect("store");
    assert!(store.health().await.is_ok());
    db.drop_db().await;
    assert!(store.health().await.is_err());
}
