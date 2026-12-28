// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

#[path = "../support/stale_write_position/mod.rs"]
mod shared;
use shared::*;

use a2a_protocol_server::store::TaskStore;
use std::sync::Arc;

mod postgres {
    use super::*;
    use a2a_protocol_server::store::PostgresTaskStore;

    const URL_ENV: &str = "A2A_TEST_POSTGRES_URL";

    /// A scratch database for one test, force-dropped at the end.
    struct TestDb {
        admin_url: String,
        name: String,
    }

    impl TestDb {
        async fn create(tag: &str) -> Self {
            let admin_url = std::env::var(URL_ENV)
                .unwrap_or_else(|_| panic!("{URL_ENV} must be set for the Postgres cases"));
            let name = format!("a2a_stale_write_{tag}");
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

    async fn store(db: &TestDb) -> Arc<dyn TaskStore> {
        Arc::new(PostgresTaskStore::new(&db.url()).await.expect("store"))
    }

    #[tokio::test]
    #[ignore = "needs a live PostgreSQL (see the module docs)"]
    async fn postgres_a_stale_continuation_save_loses_no_event() {
        let db = TestDb::create("continuation").await;
        a_stale_continuation_save_loses_no_event(Stores {
            a: store(&db).await,
            b: store(&db).await,
            c: store(&db).await,
        })
        .await;
        db.drop_db().await;
    }
}
