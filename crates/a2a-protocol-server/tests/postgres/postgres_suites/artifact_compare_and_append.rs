// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Release audit F5: compare-and-append artifact deltas on PostgreSQL.

#[path = "../../support/artifact_compare_and_append.rs"]
mod shared;

use std::sync::Arc;

use a2a_protocol_server::store::TaskStore;
use a2a_protocol_types::task::TaskId;
use shared::{append_to_a_replaced_artifact, ids_and_texts, stale_part_append, stale_push, texts};

/// A scratch database, dropped (forcibly) at the end.
struct Db {
    admin: sqlx::postgres::PgPool,
    name: String,
    url: String,
}

impl Db {
    async fn create(tag: &str) -> Self {
        let admin_url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
        let admin = sqlx::postgres::PgPool::connect(&admin_url)
            .await
            .expect("connect");
        let name = format!("a2a_cas_{tag}_{}", std::process::id());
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

    async fn replica(&self) -> Arc<dyn TaskStore> {
        Arc::new(
            a2a_protocol_server::store::PostgresTaskStore::new(&self.url)
                .await
                .expect("store"),
        )
    }

    async fn drop_db(self) {
        let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE IF EXISTS {} WITH (FORCE)",
            self.name
        )))
        .execute(&self.admin)
        .await;
        self.admin.close().await;
    }
}

#[tokio::test]
#[ignore = "needs A2A_TEST_POSTGRES_URL"]
async fn a_stale_part_append_is_rewritten_whole_not_concatenated() {
    let db = Db::create("parts").await;
    let (a, b) = (db.replica().await, db.replica().await);
    stale_part_append(&*a, &*b).await;
    let stored = a
        .get(&TaskId::new("t-cas"))
        .await
        .expect("get")
        .expect("stored");
    assert_eq!(
        texts(&stored),
        [["p0", "b1"]],
        "B's snapshot, whole; before the fix [p0, a1, b1], which neither replica held"
    );
    drop((a, b));
    db.drop_db().await;
}

#[tokio::test]
#[ignore = "needs A2A_TEST_POSTGRES_URL"]
async fn a_stale_push_is_rewritten_whole_not_appended() {
    let db = Db::create("push").await;
    let (a, b) = (db.replica().await, db.replica().await);
    stale_push(&*a, &*b).await;
    let stored = a
        .get(&TaskId::new("t-cas"))
        .await
        .expect("get")
        .expect("stored");
    let ids: Vec<&str> = stored
        .artifacts
        .iter()
        .flatten()
        .map(|a| a.id.0.as_str())
        .collect();
    assert_eq!(
        ids,
        ["first", "from-b"],
        "before the fix [first, from-a, from-b]"
    );
    drop((a, b));
    db.drop_db().await;
}

#[tokio::test]
#[ignore = "needs A2A_TEST_POSTGRES_URL"]
async fn a_part_for_a_replaced_artifact_is_not_appended_to_its_successor() {
    let db = Db::create("replaced").await;
    let (a, b) = (db.replica().await, db.replica().await);
    append_to_a_replaced_artifact(&*a, &*b).await;
    let stored = a
        .get(&TaskId::new("t-cas"))
        .await
        .expect("get")
        .expect("stored");
    assert_eq!(
        ids_and_texts(&stored),
        (
            vec!["art".to_owned()],
            vec![vec!["p0".to_owned(), "b1".to_owned()]]
        ),
        "without the id check, B's part joins `other`: [other: x, b1]"
    );
    drop((a, b));
    db.drop_db().await;
}

/// The reported failure: under `EncryptedTaskStore` a stale append left a
/// part sealed for one position stored at another, and the record failed
/// to decrypt.
#[cfg(feature = "encryption")]
#[tokio::test]
#[ignore = "needs A2A_TEST_POSTGRES_URL"]
async fn an_encrypted_record_stays_readable_after_a_stale_append() {
    use a2a_protocol_server::store::TaskRepository;
    use a2a_protocol_server::store::encrypted::{
        AES_256_KEY_LEN, Aes256GcmCipher, EncryptedTaskStore,
    };
    let db = Db::create("sealed").await;
    let cipher: Arc<dyn a2a_protocol_server::store::encrypted::AeadCipher> =
        Aes256GcmCipher::new("k1", [7; AES_256_KEY_LEN])
            .expect("cipher")
            .into_arc();
    let a = EncryptedTaskStore::from_arc(db.replica().await, Arc::clone(&cipher));
    let b = EncryptedTaskStore::from_arc(db.replica().await, cipher);
    stale_part_append(&a, &b).await;
    let stored = a
        .get(&TaskId::new("t-cas"))
        .await
        .expect("the record decrypts")
        .expect("stored");
    assert_eq!(texts(&stored), [["p0", "b1"]]);
    drop((a, b));
    db.drop_db().await;
}
