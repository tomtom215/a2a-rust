// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The `generation` column (ENG07-D8) added to a lease table made before it,
//! on the real stores: the existing rows, a migration interrupted between its
//! steps, two processes migrating at once, a replica of the release before
//! still writing (mixed versions), and a rollback to it.
//!
//! The SQLite lease store is new in this release line (2026-11-26, never
//! published), so its "before" is the branch's own schema without the
//! column; PostgreSQL's is 0.16.0's (`upgrade.rs`) with the columns added
//! since.

#![cfg(any(feature = "sqlite", feature = "postgres"))]

use super::super::LeaseStore;

/// Runs a statement of the release before, with its text arguments, and
/// answers how many rows it changed.
type Run = dyn Fn(
        &'static str,
        &'static [&str],
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = u64> + Send>>
    + Sync;

/// What a grant made by the release before does to the table: it names its
/// columns and leaves `generation` as it was. The SQL is each store's own,
/// before this change, with the placeholders of its driver.
struct Before {
    grant: &'static str,
    renew: &'static str,
    release: &'static str,
}

/// The table holds `t/old` (granted before), then is opened by this release.
async fn qualify(store: &dyn LeaseStore, run: &Run, before: &Before) {
    // The existing row is read, renewed, and has no generation a turn of this
    // release could hold: a fenced release of any generation leaves it.
    assert!(store.deadline("t", "old").await.unwrap().is_some());
    assert!(store.renew("t", "old", 1_000).await.unwrap());
    assert!(!store.release_fenced("t", "old", 1).await.unwrap());
    assert!(store.deadline("t", "old").await.unwrap().is_some(), "kept");

    // A grant of this release replaces it with a generation of its own.
    let g = store
        .grant_fenced("t", "old", 60_000, i64::MAX)
        .await
        .unwrap()
        .expect("a generation");
    assert!(g > 0, "no grant of this release gives 0");

    // Mixed versions, the limitation: a replica of the release before grants
    // the key again and leaves the generation as it was, so a turn of this
    // release still holding `g` releases that replica's grant. Pinned so the
    // limitation is known: during a rolling upgrade, a takeover by an old
    // replica is not fenced.
    assert_eq!(run(before.grant, &["t", "old"]).await, 1);
    assert!(
        store.release_fenced("t", "old", g).await.unwrap(),
        "an old replica's grant keeps the generation it replaced"
    );

    // Rollback: the release before's statements work on the migrated table.
    assert_eq!(run(before.grant, &["t", "back"]).await, 1);
    assert_eq!(run(before.renew, &["t", "back"]).await, 1);
    assert_eq!(run(before.release, &["t", "back"]).await, 1);
    // And a row it wrote is read by this release.
    assert_eq!(run(before.grant, &["t", "back"]).await, 1);
    assert!(store.deadline("t", "back").await.unwrap().is_some());
    store.release("t", "back").await.unwrap();
}

#[cfg(feature = "sqlite")]
mod sqlite {
    use std::sync::Arc;

    use super::super::super::{LeaseStore, SqliteLeaseStore};
    use super::{Before, qualify};

    /// The table as this branch made it before the column.
    const TABLE_BEFORE: &str = "CREATE TABLE a2a_leases (
        tenant TEXT NOT NULL, task_id TEXT NOT NULL, ttl_ms INTEGER NOT NULL,
        deadline_ms INTEGER NOT NULL, expired_deadline_ms INTEGER,
        PRIMARY KEY (tenant, task_id))";
    const BEFORE: Before = Before {
        grant: "INSERT INTO a2a_leases (tenant, task_id, ttl_ms, deadline_ms)
            VALUES (?1, ?2, 60000, 9000000000000000000)
            ON CONFLICT (tenant, task_id) DO UPDATE
            SET ttl_ms = excluded.ttl_ms, deadline_ms = excluded.deadline_ms,
                expired_deadline_ms = NULL",
        renew: "UPDATE a2a_leases SET deadline_ms = 9000000000000000001
            WHERE tenant = ?1 AND task_id = ?2",
        release: "DELETE FROM a2a_leases WHERE tenant = ?1 AND task_id = ?2",
    };

    fn file() -> (String, std::path::PathBuf) {
        let path = std::env::temp_dir().join(format!("a2a-lease-gen-{}.db", uuid::Uuid::new_v4()));
        (format!("sqlite:{}?mode=rwc", path.display()), path)
    }

    fn remove(path: &std::path::Path) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }

    async fn pool(url: &str) -> sqlx::SqlitePool {
        a2a_protocol_server::_internal::sqlite_pool::sqlite_pool(url)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_table_made_before_the_column_is_migrated_and_qualified() {
        let (url, path) = file();
        let p = pool(&url).await;
        sqlx::query(TABLE_BEFORE).execute(&p).await.unwrap();
        sqlx::query(BEFORE.grant)
            .bind("t")
            .bind("old")
            .execute(&p)
            .await
            .unwrap();
        let store = SqliteLeaseStore::from_pool(p.clone()).await.unwrap();
        let run = move |sql: &'static str, args: &'static [&str]| {
            let p = p.clone();
            Box::pin(async move {
                let mut q = sqlx::query(sql);
                for a in args {
                    q = q.bind(*a);
                }
                q.execute(&p).await.unwrap().rows_affected()
            }) as std::pin::Pin<Box<dyn std::future::Future<Output = u64> + Send>>
        };
        qualify(&store, &run, &BEFORE).await;
        remove(&path);
    }

    /// Two processes open a database made before the column at once: both
    /// migrations succeed, the column is added once, and grants from both
    /// stores never share a generation.
    #[tokio::test]
    async fn two_processes_migrating_at_once_both_succeed() {
        let (url, path) = file();
        let p = pool(&url).await;
        sqlx::query(TABLE_BEFORE).execute(&p).await.unwrap();
        let (a, b) = tokio::join!(
            SqliteLeaseStore::from_pool(pool(&url).await),
            SqliteLeaseStore::from_pool(pool(&url).await)
        );
        let (a, b) = (Arc::new(a.unwrap()), Arc::new(b.unwrap()));
        let mut seen = std::collections::HashSet::new();
        for i in 0..20 {
            let task = format!("k{}", i % 3);
            let (ga, gb) = tokio::join!(
                a.grant_fenced("t", &task, 60_000, i64::MAX),
                b.grant_fenced("t", &task, 60_000, i64::MAX)
            );
            assert!(seen.insert(ga.unwrap().unwrap()));
            assert!(seen.insert(gb.unwrap().unwrap()));
        }
        remove(&path);
    }

    /// A migration interrupted after the column and before the counter: the
    /// next open completes it.
    #[tokio::test]
    async fn an_interrupted_migration_is_completed_by_the_next_open() {
        let (url, path) = file();
        let p = pool(&url).await;
        sqlx::query(TABLE_BEFORE).execute(&p).await.unwrap();
        sqlx::query("ALTER TABLE a2a_leases ADD COLUMN generation INTEGER NOT NULL DEFAULT 0")
            .execute(&p)
            .await
            .unwrap();
        let store = SqliteLeaseStore::from_pool(p).await.unwrap();
        assert!(
            store
                .grant_fenced("t", "k", 60_000, i64::MAX)
                .await
                .unwrap()
                .is_some()
        );
        remove(&path);
    }
}

#[cfg(feature = "postgres")]
mod postgres {
    use super::super::super::PostgresLeaseStore;
    use super::{Before, qualify};

    /// 0.16.0's table with the two columns added since (`upgrade.rs`), the
    /// state a database is in once an earlier build of this release opened
    /// it, before the generation.
    const TABLE_BEFORE: &str = "CREATE TABLE a2a_leases (
        tenant TEXT NOT NULL, task_id TEXT NOT NULL, ttl_ms BIGINT NOT NULL,
        deadline_ms BIGINT NOT NULL, expired_deadline_ms BIGINT, key_version SMALLINT,
        PRIMARY KEY (tenant, task_id))";
    const BEFORE: Before = Before {
        grant: "INSERT INTO a2a_leases (tenant, task_id, ttl_ms, deadline_ms, key_version)
            VALUES ($1, $2, 60000, floor(extract(epoch from now()) * 1000)::bigint + 60000, 2)
            ON CONFLICT (tenant, task_id) DO UPDATE
            SET ttl_ms = EXCLUDED.ttl_ms, deadline_ms = EXCLUDED.deadline_ms,
                expired_deadline_ms = NULL, key_version = 2",
        renew: "UPDATE a2a_leases SET deadline_ms = deadline_ms + 1
            WHERE tenant = $1 AND task_id = $2",
        release: "DELETE FROM a2a_leases WHERE tenant = $1 AND task_id = $2",
    };

    #[tokio::test]
    #[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
    async fn a_table_made_before_the_column_is_migrated_and_qualified() {
        let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
        let admin = sqlx::PgPool::connect(&url).await.unwrap();
        let schema = format!("a2a_lease_gen_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
            .execute(&admin)
            .await
            .unwrap();
        let sep = if url.contains('?') { '&' } else { '?' };
        let pool = sqlx::PgPool::connect(&format!("{url}{sep}options=-c%20search_path%3D{schema}"))
            .await
            .unwrap();
        sqlx::query(TABLE_BEFORE).execute(&pool).await.unwrap();
        sqlx::query(BEFORE.grant)
            .bind("t")
            .bind("old")
            .execute(&pool)
            .await
            .unwrap();
        // Two replicas open it at once: the schema lock serialises them.
        let (store, again) = tokio::join!(
            PostgresLeaseStore::from_pool(pool.clone()),
            PostgresLeaseStore::from_pool(pool.clone())
        );
        let (store, _again) = (store.unwrap(), again.unwrap());
        let p = pool.clone();
        let run = move |sql: &'static str, args: &'static [&str]| {
            let p = p.clone();
            Box::pin(async move {
                let mut q = sqlx::query(sql);
                for a in args {
                    q = q.bind(*a);
                }
                q.execute(&p).await.unwrap().rows_affected()
            }) as std::pin::Pin<Box<dyn std::future::Future<Output = u64> + Send>>
        };
        qualify(&store, &run, &BEFORE).await;
        pool.close().await;
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&admin)
            .await
            .unwrap();
    }
}
