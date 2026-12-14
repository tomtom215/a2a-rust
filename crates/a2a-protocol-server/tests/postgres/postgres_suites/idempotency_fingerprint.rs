// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Idempotency key request-content binding on PostgreSQL stores.

#[path = "../../support/idempotency_fingerprint.rs"]
mod shared;

use std::sync::Arc;

use a2a_protocol_server::store::tenant::TenantContext;
use a2a_protocol_server::store::{
    IdempotencyClaim, PostgresTaskStore, TaskStore, TenantAwarePostgresTaskStore,
};
use a2a_protocol_types::task::TaskId;
use shared::{B, KEY, binds, claim, contract};

/// One schema of the server at `A2A_TEST_POSTGRES_URL`, dropped after.
struct Schema {
    admin: sqlx::PgPool,
    name: String,
    url: String,
}

impl Schema {
    async fn new() -> Self {
        let base = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
        let name = format!("a2a_x413_{}", uuid::Uuid::new_v4().simple());
        let admin = sqlx::PgPool::connect(&base).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {name}")))
            .execute(&admin)
            .await
            .unwrap();
        let sep = if base.contains('?') { '&' } else { '?' };
        let url = format!("{base}{sep}options=-c%20search_path%3D{name}");
        Self { admin, name, url }
    }

    async fn run(&self, sql: &str) {
        let pool = sqlx::PgPool::connect(&self.url).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
            .bind(KEY)
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
    }

    async fn drop(self) {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP SCHEMA {} CASCADE",
            self.name
        )))
        .execute(&self.admin)
        .await
        .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires a live PostgreSQL server (set A2A_TEST_POSTGRES_URL)"]
async fn postgres_keys_are_bound_to_the_request() {
    let schema = Schema::new().await;
    contract(Arc::new(PostgresTaskStore::new(&schema.url).await.unwrap())).await;
    schema.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires a live PostgreSQL server (set A2A_TEST_POSTGRES_URL)"]
async fn tenant_postgres_keys_are_bound_to_the_request() {
    let schema = Schema::new().await;
    let store: Arc<dyn TaskStore> = Arc::new(
        TenantAwarePostgresTaskStore::new(&schema.url)
            .await
            .unwrap(),
    );
    TenantContext::scope("acme", contract(Arc::clone(&store))).await;
    TenantContext::scope("other", async {
        assert_eq!(
            claim(&*store, "m9", "t9", &B).await,
            IdempotencyClaim::Claimed
        );
    })
    .await;
    schema.drop().await;
}

#[tokio::test]
#[ignore = "requires a live PostgreSQL server (set A2A_TEST_POSTGRES_URL)"]
async fn postgres_keys_of_an_earlier_release_answer_by_message_identity() {
    let schema = Schema::new().await;
    drop(PostgresTaskStore::new(&schema.url).await.unwrap());
    schema
        .run("ALTER TABLE idempotency_keys DROP COLUMN fingerprint")
        .await;
    schema
        .run("INSERT INTO idempotency_keys (key, message_id, task_id) VALUES ($1, 'm1', 't1')")
        .await;
    let store = PostgresTaskStore::new(&schema.url)
        .await
        .expect("adds the column");
    assert_eq!(
        claim(&store, "m1", "t2", &B).await,
        IdempotencyClaim::Replay(TaskId::new("t1"))
    );
    store.release_idempotency_key(KEY).await.unwrap();
    binds(&store).await;
    drop(store);
    schema.drop().await;
}

#[tokio::test]
#[ignore = "requires a live PostgreSQL server (set A2A_TEST_POSTGRES_URL)"]
async fn tenant_postgres_keys_of_an_earlier_release_answer_by_message_identity() {
    let schema = Schema::new().await;
    drop(
        TenantAwarePostgresTaskStore::new(&schema.url)
            .await
            .unwrap(),
    );
    schema
        .run("ALTER TABLE tenant_idempotency_keys DROP COLUMN fingerprint")
        .await;
    schema
        .run(
            "INSERT INTO tenant_idempotency_keys (tenant_id, key, message_id, task_id) \
             VALUES ('acme', $1, 'm1', 't1')",
        )
        .await;
    let store = TenantAwarePostgresTaskStore::new(&schema.url)
        .await
        .expect("adds the column");
    TenantContext::scope("acme", async {
        assert_eq!(
            claim(&store, "m1", "t2", &B).await,
            IdempotencyClaim::Replay(TaskId::new("t1"))
        );
        store.release_idempotency_key(KEY).await.unwrap();
        binds(&store).await;
    })
    .await;
    drop(store);
    schema.drop().await;
}
