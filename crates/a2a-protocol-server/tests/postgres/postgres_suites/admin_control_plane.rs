// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Live PostgreSQL integration test for `PostgresLeaseStore::list_leases`
//! backing the admin control plane.

use a2a_protocol_server::store::lease::LeaseStore;

#[tokio::test]
#[ignore = "requires live PostgreSQL via A2A_TEST_POSTGRES_URL"]
async fn admin_http_leases_listing_postgres() {
    let url = std::env::var("A2A_TEST_POSTGRES_URL")
        .expect("A2A_TEST_POSTGRES_URL must be set for ignored postgres tests");
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect(&url)
        .await
        .expect("connect pg");
    let store = a2a_protocol_server::store::lease::PostgresLeaseStore::from_pool(pool)
        .await
        .expect("pg lease store");
    let tenant_a = format!("adm-a-{}", uuid::Uuid::new_v4());
    let tenant_b = format!("adm-b-{}", uuid::Uuid::new_v4());
    let now_ms = a2a_protocol_server::store::lease::now_unix_ms();
    store
        .grant(&tenant_a, "t1", 60_000, now_ms + 60_000)
        .await
        .expect("grant a");
    store
        .grant(&tenant_b, "t2", 60_000, now_ms + 60_000)
        .await
        .expect("grant b");

    let rows = store
        .list_leases(Some(&tenant_a), 10)
        .await
        .expect("list_leases pg");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].tenant, tenant_a);
    assert_eq!(rows[0].task_id, "t1");
    assert!(!rows[0].lapsed);

    store.release(&tenant_a, "t1").await.expect("cleanup a");
    store.release(&tenant_b, "t2").await.expect("cleanup b");
}
