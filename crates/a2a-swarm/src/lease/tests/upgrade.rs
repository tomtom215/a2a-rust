// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A PostgreSQL lease table made by 0.16.0, opened by this release: the
//! migration adds its columns in place, a 0.16.0 replica's statements still
//! work against it, and its rows are counted as granted before leases were
//! keyed by partition until a grant of this release replaces them.

use super::super::{LeaseStore, PostgresLeaseStore, now_unix_ms};

/// The table as 0.16.0 created it, and the grant 0.16.0 sends: it names its
/// four columns (git show origin/main:.../store/lease/postgres.rs).
const TABLE_0_16: &str = "CREATE TABLE a2a_leases (
    tenant TEXT NOT NULL, task_id TEXT NOT NULL, ttl_ms BIGINT NOT NULL,
    deadline_ms BIGINT NOT NULL, PRIMARY KEY (tenant, task_id))";
const GRANT_0_16: &str = "INSERT INTO a2a_leases (tenant, task_id, ttl_ms, deadline_ms)
    VALUES ($1, $2, $3, floor(extract(epoch from now()) * 1000)::bigint + $3)
    ON CONFLICT (tenant, task_id) DO UPDATE
    SET ttl_ms = EXCLUDED.ttl_ms, deadline_ms = EXCLUDED.deadline_ms";

async fn grant_0_16(pool: &sqlx::PgPool, tenant: &str, task: &str) {
    sqlx::query(GRANT_0_16)
        .bind(tenant)
        .bind(task)
        .bind(60_000_i64)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn a_0_16_table_is_migrated_in_place_and_its_rows_are_counted() {
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let admin = sqlx::PgPool::connect(&url).await.unwrap();
    let schema = format!("a2a_lease_upgrade_{}", uuid::Uuid::new_v4().simple());
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .unwrap();
    let sep = if url.contains('?') { '&' } else { '?' };
    let pool = sqlx::PgPool::connect(&format!("{url}{sep}options=-c%20search_path%3D{schema}"))
        .await
        .unwrap();

    sqlx::query(TABLE_0_16).execute(&pool).await.unwrap();
    grant_0_16(&pool, "t", "before").await;

    let store = PostgresLeaseStore::from_pool(pool.clone()).await.unwrap();
    assert_eq!(
        store.pre_partition_leases().await.unwrap(),
        Some(1),
        "the 0.16.0 row"
    );
    assert_eq!(
        store.lapsed("t", "before").await.unwrap(),
        Some(false),
        "still read"
    );
    assert!(
        store.renew("t", "before", now_unix_ms()).await.unwrap(),
        "still renewed"
    );

    // Opening it again (another replica) changes nothing.
    let again = PostgresLeaseStore::from_pool(pool.clone()).await.unwrap();
    assert_eq!(again.pre_partition_leases().await.unwrap(), Some(1));

    // A 0.16.0 replica still running writes rows the count sees.
    grant_0_16(&pool, "t", "during").await;
    assert_eq!(store.pre_partition_leases().await.unwrap(), Some(2));

    // A grant of this release is counted out, and replacing a 0.16.0 row
    // with one counts that out too.
    store
        .grant("t\u{1f}alice", "after", 60_000, 0)
        .await
        .unwrap();
    store.grant("t", "before", 60_000, 0).await.unwrap();
    assert_eq!(
        store.pre_partition_leases().await.unwrap(),
        Some(1),
        "only `during`"
    );
    // A 0.16.0 replica granting its own row again keeps it counted.
    grant_0_16(&pool, "t", "during").await;
    assert_eq!(store.pre_partition_leases().await.unwrap(), Some(1));

    pool.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&admin)
        .await
        .unwrap();
}
