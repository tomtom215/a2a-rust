// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! An idempotency key is bound to what the send that claimed it asked for
//! (X4-13), on the real stores: one SQLite file and one PostgreSQL schema per
//! test, for the plain and the tenant-aware store each, and the in-memory
//! store.
//!
//! * The same message id with the same fingerprint is a replay; with another
//!   it is `Changed`, naming the task; another message id is a `Conflict`.
//! * Concurrent claims of one key by one message id with two fingerprints:
//!   exactly one claims it, and every other is answered by comparing its
//!   fingerprint with the winner's, which the store kept in the same insert.
//! * A key an earlier release wrote, with no fingerprint (its insert names no
//!   such column), is answered by message identity, as that release would,
//!   and is never rebound: a later claim writes no fingerprint onto it.
//! * A key table an earlier release created, without the column, gains it
//!   when this release opens the store, and its keys answer as above.

#![cfg(feature = "sqlite")]

use std::sync::Arc;

use a2a_protocol_server::store::tenant::TenantContext;
use a2a_protocol_server::store::tenant_sqlite_store::TenantAwareSqliteTaskStore;
use a2a_protocol_server::store::{
    IdempotencyClaim, InMemoryTaskStore, RequestFingerprint, SqliteTaskStore, TaskStore,
};
use a2a_protocol_types::message::MessageId;
use a2a_protocol_types::task::TaskId;

const KEY: &str = "8f14e45fceea167a5a36dedd4bea2543";
const A: RequestFingerprint = RequestFingerprint::from_bytes([0xa; 32]);
const B: RequestFingerprint = RequestFingerprint::from_bytes([0xb; 32]);

async fn claim(
    store: &dyn TaskStore,
    message: &str,
    task: &str,
    fingerprint: &RequestFingerprint,
) -> IdempotencyClaim {
    store
        .claim_idempotency_key_for(
            KEY,
            &MessageId::new(message),
            &TaskId::new(task),
            fingerprint,
        )
        .await
        .expect("the claim is answered")
}

/// The answers one store gives a claimed key.
async fn binds(store: &dyn TaskStore) {
    assert!(store.supports_idempotency() && store.binds_request_content());
    assert_eq!(
        claim(store, "m1", "t1", &A).await,
        IdempotencyClaim::Claimed
    );
    let holder = store.idempotency_holder(KEY).await.unwrap().expect("held");
    assert_eq!(holder.fingerprint, Some(A), "kept with the key");
    assert_eq!(
        claim(store, "m1", "t2", &A).await,
        IdempotencyClaim::Replay(TaskId::new("t1")),
        "the same request is a retry, whatever task it proposed"
    );
    assert_eq!(
        claim(store, "m1", "t2", &B).await,
        IdempotencyClaim::Changed {
            held_by: MessageId::new("m1"),
            task: TaskId::new("t1"),
        },
        "the same message id for another request"
    );
    assert_eq!(
        claim(store, "m2", "t3", &A).await,
        IdempotencyClaim::Conflict {
            held_by: MessageId::new("m1"),
        },
        "another message id, whatever the fingerprint"
    );
    let after = store.idempotency_holder(KEY).await.unwrap().expect("held");
    assert_eq!(after, holder, "no answer moved the key");
    store.release_idempotency_key(KEY).await.unwrap();
}

/// A key claimed without a fingerprint answers by message identity alone.
async fn unbound_key(store: &dyn TaskStore) {
    store
        .claim_idempotency_key(KEY, &MessageId::new("m1"), &TaskId::new("t1"))
        .await
        .unwrap();
    let holder = store.idempotency_holder(KEY).await.unwrap().expect("held");
    assert_eq!(holder.fingerprint, None);
    assert_eq!(
        claim(store, "m1", "t2", &B).await,
        IdempotencyClaim::Replay(TaskId::new("t1"))
    );
    assert_eq!(
        claim(store, "m2", "t2", &B).await,
        IdempotencyClaim::Conflict {
            held_by: MessageId::new("m1"),
        }
    );
    assert_eq!(
        store.idempotency_holder(KEY).await.unwrap().expect("held"),
        holder,
        "never rebound: a later claim writes no fingerprint onto the key"
    );
    store.release_idempotency_key(KEY).await.unwrap();
}

/// Racing claims of one key by one message id, alternating two fingerprints.
async fn racing(store: Arc<dyn TaskStore>) {
    const RACERS: usize = 24;
    let start = Arc::new(tokio::sync::Barrier::new(RACERS));
    let mut racers = Vec::new();
    for i in 0..RACERS {
        let (store, start) = (Arc::clone(&store), Arc::clone(&start));
        let fingerprint = if i % 2 == 0 { A } else { B };
        racers.push(tokio::spawn(TenantContext::scope(
            TenantContext::current(),
            async move {
                start.wait().await;
                let answer = claim(&*store, "m1", &format!("t{i}"), &fingerprint).await;
                (fingerprint, answer)
            },
        )));
    }
    let mut answers = Vec::new();
    for racer in racers {
        answers.push(racer.await.expect("the racer ends"));
    }
    let winners: Vec<_> = answers
        .iter()
        .filter(|(_, a)| *a == IdempotencyClaim::Claimed)
        .collect();
    assert_eq!(winners.len(), 1, "{answers:?}");
    let won_with = winners[0].0;
    let holder = store.idempotency_holder(KEY).await.unwrap().expect("held");
    assert_eq!(
        holder.fingerprint,
        Some(won_with),
        "the winner's fingerprint is kept"
    );
    for (fingerprint, answer) in &answers {
        match answer {
            IdempotencyClaim::Claimed => {}
            IdempotencyClaim::Replay(task) => {
                assert_eq!(*fingerprint, won_with, "{answers:?}");
                assert_eq!(*task, holder.task_id);
            }
            IdempotencyClaim::Changed { held_by, task } => {
                assert_ne!(*fingerprint, won_with, "{answers:?}");
                assert_eq!((held_by, task), (&holder.message_id, &holder.task_id));
            }
            other => panic!("one message id cannot be answered {other:?}"),
        }
    }
    store.release_idempotency_key(KEY).await.unwrap();
}

async fn contract(store: Arc<dyn TaskStore>) {
    binds(&*store).await;
    unbound_key(&*store).await;
    racing(Arc::clone(&store)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_memory_keys_are_bound_to_the_request() {
    contract(Arc::new(InMemoryTaskStore::new())).await;
}

struct SqliteFile(std::path::PathBuf);

impl SqliteFile {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("a2a-x413-{}.db", uuid::Uuid::new_v4())))
    }
    fn url(&self) -> String {
        format!("sqlite:{}?mode=rwc", self.0.display())
    }
}

impl Drop for SqliteFile {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sqlite_keys_are_bound_to_the_request() {
    let file = SqliteFile::new();
    contract(Arc::new(SqliteTaskStore::new(&file.url()).await.unwrap())).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tenant_sqlite_keys_are_bound_to_the_request() {
    let file = SqliteFile::new();
    let store: Arc<dyn TaskStore> =
        Arc::new(TenantAwareSqliteTaskStore::new(&file.url()).await.unwrap());
    TenantContext::scope("acme", contract(Arc::clone(&store))).await;
    // Another tenant's key space: the same key is free there.
    TenantContext::scope("other", async {
        assert_eq!(
            claim(&*store, "m9", "t9", &B).await,
            IdempotencyClaim::Claimed
        );
    })
    .await;
}

/// The statements an earlier release ran: its insert names no fingerprint.
async fn earlier_release_sqlite(url: &str, table: &str, tenant: Option<&str>) {
    let pool = sqlx::SqlitePool::connect(url).await.unwrap();
    let sql = match tenant {
        Some(_) => format!(
            "INSERT INTO {table} (tenant_id, key, message_id, task_id) VALUES (?3, ?1, 'm1', 't1')"
        ),
        None => format!("INSERT INTO {table} (key, message_id, task_id) VALUES (?1, 'm1', 't1')"),
    };
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(KEY)
        .bind(0)
        .bind(tenant.unwrap_or(""))
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
}

async fn drop_fingerprint_sqlite(url: &str, table: &str) {
    let pool = sqlx::SqlitePool::connect(url).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "ALTER TABLE {table} DROP COLUMN fingerprint"
    )))
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;
}

/// A key written by an earlier release, into a table that release created
/// without the column, answers by message identity once this release opens
/// the store; a key this release claims after it is bound.
#[tokio::test]
async fn sqlite_keys_of_an_earlier_release_answer_by_message_identity() {
    let file = SqliteFile::new();
    let url = file.url();
    drop(SqliteTaskStore::new(&url).await.unwrap());
    drop_fingerprint_sqlite(&url, "idempotency_keys").await;
    earlier_release_sqlite(&url, "idempotency_keys", None).await;

    let store = SqliteTaskStore::new(&url).await.expect("adds the column");
    assert_eq!(
        claim(&store, "m1", "t2", &B).await,
        IdempotencyClaim::Replay(TaskId::new("t1"))
    );
    store.release_idempotency_key(KEY).await.unwrap();
    binds(&store).await;
}

#[tokio::test]
async fn tenant_sqlite_keys_of_an_earlier_release_answer_by_message_identity() {
    let file = SqliteFile::new();
    let url = file.url();
    drop(TenantAwareSqliteTaskStore::new(&url).await.unwrap());
    drop_fingerprint_sqlite(&url, "tenant_idempotency_keys").await;
    earlier_release_sqlite(&url, "tenant_idempotency_keys", Some("acme")).await;

    let store = TenantAwareSqliteTaskStore::new(&url)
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
}

#[cfg(feature = "postgres")]
mod postgres {
    use a2a_protocol_server::store::{PostgresTaskStore, TenantAwarePostgresTaskStore};

    use super::*;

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
}
