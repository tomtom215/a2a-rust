// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Live PostgreSQL 18 schema 10 -> 14 rolling-upgrade rehearsal covering:
//! - plain `PostgresTaskStore` (v10 embedded history -> v12 `a2a_task_messages`,
//!   v10 idempotency key -> v11 `pending_until`, v10 claim -> v13 heartbeat renewal,
//!   v14 retention/expiry indexes)
//! - `PostgresTaskStore` + `EncryptedTaskStore` + caller partitions
//! - `PostgresAuditStore` legacy migration & `a2a_audit_chains` catalog backfill.

#![cfg(all(feature = "audit", feature = "encryption"))]

use std::sync::Arc;
use std::time::Duration;

use a2a_audit::{AuditLog, AuditStore, PostgresAuditStore};
use a2a_protocol_server::store::encrypted::{Aes256GcmCipher, EncryptedTaskStore};
use a2a_protocol_server::store::pg_migration::{BUILTIN_PG_MIGRATIONS, PgMigrationRunner};
use a2a_protocol_server::store::{
    HistoryLimit, IdempotencyClaim, IdempotencyStore, PostgresTaskStore, TaskRepository,
    TenantContext,
};
use a2a_protocol_types::message::{Message, MessageId};
use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};
use sqlx::postgres::PgPoolOptions;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires a live PostgreSQL server (set A2A_TEST_POSTGRES_URL)"]
async fn postgres_rolling_upgrade_10_to_14_plain_tenant_encrypted_caller_and_audit_catalog() {
    let admin_url = std::env::var("A2A_TEST_POSTGRES_URL")
        .expect("A2A_TEST_POSTGRES_URL must point at a live PostgreSQL server");
    let (base, _) = admin_url.rsplit_once('/').expect("database in URL");
    let db_name = format!("a2a_upgrade_10_14_{}", uuid::Uuid::new_v4().simple());

    let admin = PgPoolOptions::new()
        .max_connections(2)
        .connect(&admin_url)
        .await
        .expect("admin connect");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE DATABASE \"{db_name}\""
    )))
    .execute(&admin)
    .await
    .expect("create scratch db");
    let db_url = format!("{base}/{db_name}");

    let pool = PgPoolOptions::new()
        .max_connections(6)
        .connect(&db_url)
        .await
        .expect("connect scratch db");

    // 1. Seed a genuine v10 plain schema + legacy audit table without `a2a_audit_chains`
    //    or `wal_record_id`.
    let through_v10 =
        PgMigrationRunner::with_migrations(pool.clone(), &BUILTIN_PG_MIGRATIONS[..10]);
    let applied_v10 = through_v10.run_pending().await.expect("apply v1..=v10");
    assert_eq!(applied_v10, (1..=10).collect::<Vec<u32>>());

    // Insert a legacy v10 plain task with embedded JSON history (before v12 `a2a_task_messages`).
    let legacy_task_id = TaskId::new("t-legacy-v10");
    let legacy_task = Task::new(
        legacy_task_id.clone(),
        ContextId::new("ctx-v10"),
        TaskStatus::new(TaskState::Working),
    )
    .with_history(vec![
        Message::user_text("m-v10-1", "first legacy message"),
        Message::agent_text("m-v10-2", "second legacy message"),
    ]);
    sqlx::query("INSERT INTO tasks (id, context_id, state, data) VALUES ($1, $2, $3, $4)")
        .bind(&legacy_task_id.0)
        .bind("ctx-v10")
        .bind(TaskState::Working.to_string())
        .bind(serde_json::to_value(&legacy_task).unwrap())
        .execute(&pool)
        .await
        .expect("seed v10 task");

    // Insert a legacy v10 committed idempotency key (no `pending_until` column yet).
    sqlx::query("INSERT INTO idempotency_keys (key, message_id, task_id) VALUES ($1, $2, $3)")
        .bind("idem-v10")
        .bind("msg-v10")
        .bind("t-legacy-idem")
        .execute(&pool)
        .await
        .expect("seed v10 idempotency key");

    // Insert a legacy v10 turn claim (no `heartbeat_managed` column yet).
    sqlx::query(
        "INSERT INTO a2a_task_claims (scope, task_id, owner, token, cancel_requested, expires_at)
         VALUES ('', $1, 'replica-old', 'tok-v10', FALSE, now() + interval '60 seconds')",
    )
    .bind(&legacy_task_id.0)
    .execute(&pool)
    .await
    .expect("seed v10 claim");

    // Seed legacy audit table (no `wal_record_id`, no `a2a_audit_chains` catalog table yet).
    sqlx::raw_sql(
        "CREATE TABLE a2a_audit_records (
            chain   TEXT   NOT NULL,
            seq     BIGINT NOT NULL CHECK (seq > 0),
            time_ms BIGINT NOT NULL,
            hash    TEXT   NOT NULL,
            record  TEXT   NOT NULL,
            PRIMARY KEY (chain, seq)
        );",
    )
    .execute(&pool)
    .await
    .expect("seed legacy audit table");

    // 2. Run rolling upgrade migrations v10 -> latest (v16, including unified
    //    partitioned table backfill from legacy v10 single-tenant rows and
    //    v16 generation / created_at indexing).
    let runner = PgMigrationRunner::new(pool.clone());
    let upgraded = runner.run_pending().await.expect("upgrade v10 -> v16");
    assert_eq!(upgraded, vec![11, 12, 13, 14, 15, 16]);
    assert!(
        runner.run_pending().await.expect("idempotent").is_empty(),
        "re-running migrations after v16 must be a no-op"
    );

    // 3. Verify plain PostgresTaskStore reads v10 task, migrates embedded history on append,
    //    replays v10 idempotency key, and upgrades v10 claim on renewal.
    let plain_store = PostgresTaskStore::from_pool(pool.clone())
        .await
        .expect("plain store post-upgrade");
    let loaded = plain_store
        .get(&legacy_task_id)
        .await
        .expect("get v10 task")
        .expect("v10 task exists");
    assert_eq!(loaded.history.as_ref().map(Vec::len), Some(2));

    let new_msg = Message::user_text("m-v12-3", "post-upgrade continuation");
    let mut appended = loaded.clone();
    appended
        .history
        .get_or_insert_with(Vec::new)
        .push(new_msg.clone());
    plain_store
        .save_appending_history(&appended, &[new_msg], HistoryLimit::new(100, 1024 * 1024))
        .await
        .expect("lazy migration + append into a2a_task_messages");
    let after_append = plain_store
        .get(&legacy_task_id)
        .await
        .expect("get after append")
        .expect("exists");
    let msg_ids: Vec<&str> = after_append
        .history
        .as_ref()
        .expect("history")
        .iter()
        .map(|m| m.id.0.as_str())
        .collect();
    assert_eq!(msg_ids, vec!["m-v10-1", "m-v10-2", "m-v12-3"]);

    let replay = plain_store
        .claim_idempotency_key(
            "idem-v10",
            &MessageId::new("msg-v10"),
            &TaskId::new("t-other"),
        )
        .await
        .expect("v10 idempotency replay");
    assert_eq!(
        replay,
        IdempotencyClaim::Replay(TaskId::new("t-legacy-idem"))
    );

    let claims = plain_store.turn_claims().expect("claims");
    let renewed = claims
        .renew(
            "replica-old",
            &["tok-v10".to_owned()],
            Duration::from_secs(30),
        )
        .await
        .expect("renew legacy v10 claim");
    assert_eq!(renewed.len(), 1);
    assert_eq!(renewed[0].token, "tok-v10");

    // 4. Verify PostgresTaskStore + EncryptedTaskStore + caller partitions.
    let tenant_raw = PostgresTaskStore::from_pool(pool.clone())
        .await
        .expect("tenant store");
    let cipher = Aes256GcmCipher::new("k-upgrade", [0x42; 32])
        .expect("cipher")
        .into_arc();
    let encrypted = EncryptedTaskStore::new(tenant_raw, cipher);

    let alice_scope = "acme\x1falice";
    let bob_scope = "acme\x1fbob";
    let secret_task = Task::new(
        TaskId::new("t-enc-1"),
        ContextId::new("ctx-enc"),
        TaskStatus::new(TaskState::Working),
    )
    .with_history(vec![Message::user_text(
        "m-secret",
        "TOP-SECRET-ALICE-PAYLOAD",
    )]);

    TenantContext::scope(alice_scope, async {
        encrypted
            .save(&secret_task)
            .await
            .expect("save alice encrypted");
        let got = encrypted
            .get(&TaskId::new("t-enc-1"))
            .await
            .expect("get alice")
            .expect("present");
        assert_eq!(got.history.as_ref().map(Vec::len), Some(1));
    })
    .await;

    TenantContext::scope(bob_scope, async {
        assert!(
            encrypted
                .get(&TaskId::new("t-enc-1"))
                .await
                .expect("bob isolation")
                .is_none(),
            "bob's caller partition must not see alice's task"
        );
    })
    .await;

    let raw_msg_text: String = sqlx::query_scalar(
        "SELECT message_json::text FROM a2a_tenant_task_messages WHERE tenant_id = $1 AND task_id = $2",
    )
    .bind(alice_scope)
    .bind("t-enc-1")
    .fetch_one(&pool)
    .await
    .expect("raw tenant message row");
    assert!(
        !raw_msg_text.contains("TOP-SECRET-ALICE-PAYLOAD"),
        "encrypted caller partition stored plaintext on disk: {raw_msg_text}"
    );

    // 5. Verify PostgresAuditStore legacy upgrade + `a2a_audit_chains` catalog tracking.
    let audit_store = Arc::new(
        PostgresAuditStore::from_pool(pool.clone())
            .await
            .expect("migrate legacy audit store"),
    );
    let audit_log = AuditLog::new(Arc::clone(&audit_store) as Arc<dyn AuditStore>);
    let rec = a2a_protocol_extensions::audit::AuditRecord::new(
        "tenant-acme",
        a2a_protocol_extensions::audit::kind::CALL,
    );
    audit_log
        .append(rec)
        .await
        .expect("record in upgraded audit store");
    assert!(
        audit_log
            .verify("tenant-acme")
            .await
            .expect("verify chain")
            .is_intact()
    );
    let chains = audit_store
        .chains()
        .await
        .expect("list audit catalog chains");
    assert!(
        chains.iter().any(|c| c == "tenant-acme"),
        "a2a_audit_chains catalog must list recorded chain: {chains:?}"
    );
    let head = audit_store
        .head("tenant-acme")
        .await
        .expect("audit head")
        .expect("head exists");
    assert_eq!(head.0, 1);

    pool.close().await;
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS \"{db_name}\" WITH (FORCE)"
    )))
    .execute(&admin)
    .await;
    admin.close().await;
}
