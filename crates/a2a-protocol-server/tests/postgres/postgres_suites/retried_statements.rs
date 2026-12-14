// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Each PostgreSQL store method whose statements `store::pg_retry::retry` may
//! run a second time, run twice: what it answers and what it leaves must be
//! what one run answers and leaves.

#[path = "../../support/retried_statements.rs"]
mod shared;

use std::time::Duration;

use a2a_protocol_server::store::{
    PostgresTaskStore, TaskStore, TenantAwarePostgresTaskStore, TenantContext,
};
use shared::every_write_twice;

const URL_ENV: &str = "A2A_TEST_POSTGRES_URL";

/// A scratch database, force-dropped at the end.
struct Scratch {
    admin: sqlx::PgPool,
    name: String,
    url: String,
}

impl Scratch {
    async fn create(tag: &str) -> Self {
        let admin_url = std::env::var(URL_ENV).unwrap_or_else(|_| panic!("{URL_ENV} must be set"));
        let admin = sqlx::PgPool::connect(&admin_url).await.expect("connect");
        let name = format!("a2a_retried_statements_{tag}");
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
        Self { admin, name, url }
    }

    async fn drop_db(self) {
        let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE IF EXISTS {} WITH (FORCE)",
            self.name
        )))
        .execute(&self.admin)
        .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a live PostgreSQL (see the module docs)"]
async fn every_retried_task_store_write_run_twice_leaves_what_one_run_leaves() {
    let db = Scratch::create("task_store").await;
    let store = PostgresTaskStore::new(&db.url).await.expect("store");
    every_write_twice(&store).await;
    db.drop_db().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a live PostgreSQL (see the module docs)"]
async fn the_tenant_postgres_store_too() {
    let db = Scratch::create("tenant_store").await;
    let store = TenantAwarePostgresTaskStore::new(&db.url)
        .await
        .expect("store");
    TenantContext::scope("tenant-a", every_write_twice(&store)).await;
    db.drop_db().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a live PostgreSQL (see the module docs)"]
async fn every_retried_claim_statement_run_twice_answers_as_one_run() {
    let db = Scratch::create("claims").await;
    let store = PostgresTaskStore::new(&db.url).await.expect("store");
    let claims = store.turn_claims().expect("claims");
    let ttl = Duration::from_secs(15);
    let table = |pool: sqlx::PgPool| async move {
        sqlx::query_as::<_, (String, String, bool)>(
            "SELECT task_id, token, cancel_requested FROM a2a_task_claims ORDER BY task_id",
        )
        .fetch_all(&pool)
        .await
        .expect("read claims")
    };
    let pool = sqlx::PgPool::connect(&db.url).await.expect("connect");

    for (task, token, runs) in [("t-once", "k-once", 1), ("t-twice", "k-twice", 2)] {
        let mut answers = Vec::new();
        for _ in 0..runs {
            answers.push((
                claims
                    .claim("", task, "r", token, ttl)
                    .await
                    .expect("claim"),
                claims
                    .renew("r", &[token.to_owned()], ttl)
                    .await
                    .expect("renew")
                    .into_iter()
                    .map(|h| h.cancel_requested)
                    .collect::<Vec<_>>(),
            ));
        }
        assert!(
            answers.iter().all(|a| a == &(true, vec![false])),
            "{task}: {answers:?}"
        );
        for _ in 0..runs {
            assert!(claims.request_cancel("", task).await.expect("cancel"));
        }
    }
    let rows = table(pool.clone()).await;
    assert_eq!(rows.len(), 2);
    assert_eq!(
        (rows[0].2, rows[1].2),
        (true, true),
        "both cancel-requested: {rows:?}"
    );

    for (token, runs) in [("k-once", 1), ("k-twice", 2)] {
        for _ in 0..runs {
            claims.release(token).await.expect("release");
        }
    }
    assert!(
        table(pool.clone()).await.is_empty(),
        "released once or twice, gone"
    );
    // `sweep` deletes what expired and answers how many: a second run leaves
    // the same table and answers 0, the count being the one thing a lost
    // answer costs.
    claims.sweep(Duration::ZERO).await.expect("sweep");
    assert_eq!(claims.sweep(Duration::ZERO).await.expect("sweep again"), 0);
    pool.close().await;
    db.drop_db().await;
}
