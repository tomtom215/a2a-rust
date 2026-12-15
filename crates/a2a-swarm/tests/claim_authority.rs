// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The identity a database's claims are known by (X4-32): one per database,
//! the same to every store that opens it, whoever wrote it first, and another
//! for a database set up apart, although both keep a claims table.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
#[cfg(feature = "sqlite")]
mod sqlite {
    use a2a_protocol_server::_internal::claim_authority::{sqlite_establish, sqlite_read};
    use a2a_protocol_server::_internal::sqlite_pool;
    use a2a_protocol_server::store::{LeaseStore as _, SqliteTaskStore, TaskRepository as _};
    use a2a_swarm::SqliteLeaseStore;

    const LEGACY_CLAIMS_DDL: &str = "CREATE TABLE IF NOT EXISTS a2a_task_claims (
        scope TEXT NOT NULL,
        task_id TEXT NOT NULL,
        owner TEXT NOT NULL,
        token TEXT NOT NULL UNIQUE,
        cancel_requested INTEGER NOT NULL DEFAULT 0,
        expires_at_ms INTEGER NOT NULL,
        PRIMARY KEY (scope, task_id)
    )";

    struct File(std::path::PathBuf);

    impl File {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!("a2a-authority-{}.db", uuid::Uuid::new_v4())))
        }
        fn url(&self) -> String {
            format!("sqlite:{}?mode=rwc", self.0.display())
        }
    }

    impl Drop for File {
        fn drop(&mut self) {
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
            }
        }
    }

    async fn claims_of(url: &str) -> std::sync::Arc<str> {
        let store = SqliteTaskStore::new(url).await.unwrap();
        store
            .turn_claims()
            .expect("claims")
            .authority()
            .expect("an identity")
    }

    #[tokio::test]
    async fn one_database_has_one_identity_and_another_has_another() {
        let (a, b) = (File::new(), File::new());
        let first = claims_of(&a.url()).await;
        assert_eq!(claims_of(&a.url()).await, first, "opened again");
        let leases = SqliteLeaseStore::new(&a.url()).await.unwrap();
        assert_eq!(leases.claim_authority(), Some(first.clone()));
        let other = claims_of(&b.url()).await;
        assert_ne!(other, first, "two databases set up apart, each with claims");
        let leases_b = SqliteLeaseStore::new(&b.url()).await.unwrap();
        assert_eq!(leases_b.claim_authority(), Some(other));
    }

    /// Eight stores opening one new database at once agree on its identity.
    #[tokio::test]
    async fn stores_opening_at_once_agree() {
        let f = File::new();
        SqliteTaskStore::new(&f.url()).await.unwrap();
        let ids = futures_util::future::join_all((0..8).map(|_| async {
            let pool = sqlite_pool::sqlite_pool(&f.url()).await.unwrap();
            sqlite_establish(&pool).await.unwrap()
        }))
        .await;
        assert!(ids.windows(2).all(|w| w[0] == w[1]), "{ids:?}");
        let pool = sqlite_pool::sqlite_pool(&f.url()).await.unwrap();
        assert_eq!(sqlite_read(&pool).await.unwrap(), Some(ids[0].clone()));
    }

    /// A database without claims, and one whose claims table an earlier
    /// release made, give a lease store no identity: it writes none.
    #[tokio::test]
    async fn a_lease_store_reads_no_identity_it_cannot_show() {
        let bare = File::new();
        let leases = SqliteLeaseStore::new(&bare.url()).await.unwrap();
        assert_eq!(leases.claim_authority(), None);
        let earlier = File::new();
        let pool = sqlite_pool::sqlite_pool(&earlier.url()).await.unwrap();
        sqlx::query(LEGACY_CLAIMS_DDL).execute(&pool).await.unwrap();
        assert_eq!(sqlite_read(&pool).await.unwrap(), None);
        let leases = SqliteLeaseStore::from_pool(pool.clone()).await.unwrap();
        assert_eq!(leases.claim_authority(), None);
        let made: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'a2a_claim_authority'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(made, 0, "the lease store wrote no identity");
    }

    /// An identity with no claims table beside it (the claims were dropped,
    /// or the identity made alone) is not read: a lease store there grants
    /// unfenced, so it must not report claims its grants do not check.
    #[tokio::test]
    async fn an_identity_with_no_claims_beside_it_is_not_read() {
        let f = File::new();
        let pool = sqlite_pool::sqlite_pool(&f.url()).await.unwrap();
        sqlite_establish(&pool).await.unwrap();
        assert_eq!(sqlite_read(&pool).await.unwrap(), None);
        let leases = SqliteLeaseStore::from_pool(pool).await.unwrap();
        assert_eq!(leases.claim_authority(), None);
    }
}

#[cfg(feature = "postgres")]
mod postgres {
    use a2a_protocol_server::_internal::claim_authority::{pg_establish, pg_read};
    use a2a_protocol_server::store::{LeaseStore as _, PostgresTaskStore, TaskRepository as _};
    use a2a_swarm::PostgresLeaseStore;

    const LEGACY_PG_CLAIMS_DDL: &str = "CREATE TABLE IF NOT EXISTS a2a_task_claims (
        scope TEXT NOT NULL,
        task_id TEXT NOT NULL,
        owner TEXT NOT NULL,
        token TEXT NOT NULL UNIQUE,
        cancel_requested BOOLEAN NOT NULL DEFAULT FALSE,
        expires_at TIMESTAMPTZ NOT NULL,
        PRIMARY KEY (scope, task_id)
    )";

    /// A fresh schema and a pool whose `search_path` is it.
    async fn schema() -> (sqlx::PgPool, String) {
        let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
        let name = format!("a2a_authority_{}", uuid::Uuid::new_v4().simple());
        let admin = sqlx::PgPool::connect(&url).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {name}")))
            .execute(&admin)
            .await
            .unwrap();
        let sep = if url.contains('?') { '&' } else { '?' };
        let scoped = format!("{url}{sep}options=-c%20search_path%3D{name}");
        (sqlx::PgPool::connect(&scoped).await.unwrap(), name)
    }

    async fn drop_schema(pool: sqlx::PgPool, name: &str) {
        pool.close().await;
        let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
        let admin = sqlx::PgPool::connect(&url).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {name} CASCADE")))
            .execute(&admin)
            .await
            .unwrap();
    }

    async fn claims_of(pool: &sqlx::PgPool) -> std::sync::Arc<str> {
        let store = PostgresTaskStore::from_pool(pool.clone()).await.unwrap();
        store
            .turn_claims()
            .expect("claims")
            .authority()
            .expect("an identity")
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
    async fn postgres_one_schema_has_one_identity_and_another_has_another() {
        let ((a, a_name), (b, b_name)) = (schema().await, schema().await);
        let first = claims_of(&a).await;
        assert_eq!(claims_of(&a).await, first, "opened again");
        let leases = PostgresLeaseStore::from_pool(a.clone()).await.unwrap();
        assert_eq!(leases.claim_authority(), Some(first.clone()));
        let other = claims_of(&b).await;
        assert_ne!(other, first, "two schemas set up apart, each with claims");
        let ids = futures_util::future::join_all((0..8).map(|_| pg_establish(&b))).await;
        assert!(
            ids.iter().all(|id| id.as_ref().unwrap() == &other),
            "{ids:?}"
        );
        drop_schema(a, &a_name).await;
        drop_schema(b, &b_name).await;
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
    async fn postgres_a_lease_store_reads_no_identity_it_cannot_show() {
        let (pool, name) = schema().await;
        let leases = PostgresLeaseStore::from_pool(pool.clone()).await.unwrap();
        assert_eq!(leases.claim_authority(), None);
        sqlx::query(LEGACY_PG_CLAIMS_DDL)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            pg_read(&pool).await.unwrap(),
            None,
            "claims an earlier release made"
        );
        let made: bool =
            sqlx::query_scalar("SELECT to_regclass('a2a_claim_authority') IS NOT NULL")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(!made, "the lease store wrote no identity");
        drop_schema(pool, &name).await;
    }

    /// [`sqlite`'s](super::sqlite) case on a schema: an identity with no
    /// claims table beside it is not read.
    #[tokio::test]
    #[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
    async fn postgres_an_identity_with_no_claims_beside_it_is_not_read() {
        let (pool, name) = schema().await;
        pg_establish(&pool).await.unwrap();
        assert_eq!(pg_read(&pool).await.unwrap(), None);
        let leases = PostgresLeaseStore::from_pool(pool.clone()).await.unwrap();
        assert_eq!(leases.claim_authority(), None);
        drop_schema(pool, &name).await;
    }
}
