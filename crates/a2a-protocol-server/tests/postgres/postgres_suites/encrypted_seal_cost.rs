// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Release audit F7: `EncryptedTaskStore` per-write seal budget on PostgreSQL.

#![cfg(feature = "encryption")]

#[path = "../../support/encrypted_seal_cost.rs"]
mod shared;

use std::sync::Arc;

use a2a_protocol_server::store::TaskStore;
use shared::{
    a_status_write_seals_only_its_message, appends_cost_one_seal_each, seals_for_a_pushed_artifact,
    verify_tenant_delta_edge_cases,
};

/// `#[ignore]`d without a live server, like the other PostgreSQL suites.
#[tokio::test]
#[ignore = "needs A2A_TEST_POSTGRES_URL"]
async fn postgres_appends_cost_one_seal_each() {
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let admin = sqlx::postgres::PgPool::connect(&url)
        .await
        .expect("connect");
    let name = format!("a2a_seal_cost_{}", std::process::id());
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
    )))
    .execute(&admin)
    .await;
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
        .execute(&admin)
        .await
        .expect("create");
    let db = format!("{}/{name}", url.rsplit_once('/').expect("path").0);
    let store = a2a_protocol_server::store::PostgresTaskStore::new(&db)
        .await
        .expect("store");
    appends_cost_one_seal_each(Arc::new(store)).await;
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
    )))
    .execute(&admin)
    .await;
    admin.close().await;
}

#[tokio::test]
#[ignore = "needs A2A_TEST_POSTGRES_URL"]
async fn tenant_postgres_appends_cost_one_seal_each() {
    use a2a_protocol_server::store::tenant::TenantContext;

    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let admin = sqlx::postgres::PgPool::connect(&url)
        .await
        .expect("connect");
    let name = format!("a2a_tenant_seal_cost_{}", std::process::id());
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
    )))
    .execute(&admin)
    .await;
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
        .execute(&admin)
        .await
        .expect("create");
    let db = format!("{}/{name}", url.rsplit_once('/').expect("path").0);
    let store = Arc::new(
        a2a_protocol_server::store::TenantAwarePostgresTaskStore::new(&db)
            .await
            .expect("tenant postgres store"),
    );

    TenantContext::scope("acme", async {
        appends_cost_one_seal_each(Arc::clone(&store) as Arc<dyn TaskStore>).await;
    })
    .await;

    TenantContext::scope("beta", async {
        a_status_write_seals_only_its_message(Arc::clone(&store) as Arc<dyn TaskStore>).await;
    })
    .await;

    TenantContext::scope("gamma", async {
        let sealed = seals_for_a_pushed_artifact(Arc::clone(&store) as Arc<dyn TaskStore>).await;
        assert_eq!(
            sealed, 1,
            "pushing one artifact must seal only that artifact"
        );
    })
    .await;

    drop(store);
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
    )))
    .execute(&admin)
    .await;
    admin.close().await;
}

#[tokio::test]
#[ignore = "needs A2A_TEST_POSTGRES_URL"]
async fn tenant_postgres_delta_edge_cases_multipart_and_isolation() {
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let admin = sqlx::postgres::PgPool::connect(&url)
        .await
        .expect("connect");
    let name = format!("a2a_tenant_delta_edge_{}", std::process::id());
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
    )))
    .execute(&admin)
    .await;
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
        .execute(&admin)
        .await
        .expect("create");
    let db = format!("{}/{name}", url.rsplit_once('/').expect("path").0);
    let store = Arc::new(
        a2a_protocol_server::store::TenantAwarePostgresTaskStore::new(&db)
            .await
            .expect("tenant postgres"),
    );

    verify_tenant_delta_edge_cases(Arc::clone(&store) as Arc<dyn TaskStore>).await;

    drop(store);
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
    )))
    .execute(&admin)
    .await;
    admin.close().await;
}
