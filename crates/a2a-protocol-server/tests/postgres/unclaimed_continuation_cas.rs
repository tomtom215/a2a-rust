// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

#[path = "../support/unclaimed_continuation_cas.rs"]
mod shared;
#[allow(unused_imports)]
use shared::*;

#[tokio::test]
#[ignore = "needs A2A_TEST_POSTGRES_URL"]
async fn postgres_and_tenant_postgres_unclaimed_continuation_cas() {
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let admin = sqlx::postgres::PgPool::connect(&url)
        .await
        .expect("connect");
    let name = format!("a2a_cas_pg_{}", std::process::id());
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

    let a: Arc<dyn TaskStore> = Arc::new(
        a2a_protocol_server::store::PostgresTaskStore::new(&db)
            .await
            .expect("pg a"),
    );
    let b: Arc<dyn TaskStore> = Arc::new(
        a2a_protocol_server::store::PostgresTaskStore::new(&db)
            .await
            .expect("pg b"),
    );
    concurrent_unclaimed_continuations_reject_stale_overwrite(Arc::clone(&a), Arc::clone(&b), None)
        .await;
    unclaimed_continuation_rejects_stale_applied_seq(a, b, None).await;

    let ta: Arc<dyn TaskStore> = Arc::new(
        a2a_protocol_server::store::TenantAwarePostgresTaskStore::new(&db)
            .await
            .expect("tpg a"),
    );
    let tb: Arc<dyn TaskStore> = Arc::new(
        a2a_protocol_server::store::TenantAwarePostgresTaskStore::new(&db)
            .await
            .expect("tpg b"),
    );
    concurrent_unclaimed_continuations_reject_stale_overwrite(
        Arc::clone(&ta),
        Arc::clone(&tb),
        Some("acme"),
    )
    .await;
    unclaimed_continuation_rejects_stale_applied_seq(ta, tb, Some("beta")).await;

    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
    )))
    .execute(&admin)
    .await;
    admin.close().await;
}

/// On live PostgreSQL 18:
/// 1. `EncryptedTaskStore<TenantAwarePostgresTaskStore>` enforces CAS.
/// 2. Legacy pre-Migration-12 embedded `history` row enforces CAS.
/// 3. Demoted read-only connections (`25006`) on the pool recover cleanly on
///    an unclaimed continuation CAS transaction via `pg_retry`.
#[cfg(all(feature = "postgres", feature = "encryption"))]
#[tokio::test]
#[ignore = "needs A2A_TEST_POSTGRES_URL"]
async fn encrypted_legacy_and_failover_postgres_enforce_cas() {
    use a2a_protocol_server::store::encrypted::{
        AES_256_KEY_LEN, Aes256GcmCipher, ContentCipher, EncryptedTaskStore,
    };
    use a2a_protocol_server::store::{PostgresTaskStore, TenantAwarePostgresTaskStore};

    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let admin = sqlx::postgres::PgPool::connect(&url)
        .await
        .expect("connect");
    let name = format!("a2a_cas_pg_edge_{}", std::process::id());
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

    // 1. EncryptedTaskStore<TenantAwarePostgresTaskStore> CAS.
    let cipher: Arc<dyn ContentCipher> = Aes256GcmCipher::new("cas-pg-k1", [0x55; AES_256_KEY_LEN])
        .expect("cipher")
        .into_arc();
    let enc_a: Arc<dyn TaskStore> = Arc::new(EncryptedTaskStore::new(
        TenantAwarePostgresTaskStore::new(&db).await.expect("ta"),
        Arc::clone(&cipher),
    ));
    let enc_b: Arc<dyn TaskStore> = Arc::new(EncryptedTaskStore::new(
        TenantAwarePostgresTaskStore::new(&db).await.expect("tb"),
        Arc::clone(&cipher),
    ));
    concurrent_unclaimed_continuations_reject_stale_overwrite(
        Arc::clone(&enc_a),
        Arc::clone(&enc_b),
        Some("enc-pg-acme"),
    )
    .await;
    unclaimed_continuation_rejects_stale_applied_seq(enc_a, enc_b, Some("enc-pg-beta")).await;

    // 2. Legacy embedded-history row CAS on PostgresTaskStore.
    let pg_a = PostgresTaskStore::new(&db).await.expect("pg a");
    let pg_b = PostgresTaskStore::new(&db).await.expect("pg b");
    let task_id = TaskId::new("t-pg-legacy-cas");
    let ctx_id = ContextId::new("ctx-pg-legacy-cas");
    let legacy_task = Task::new(
        task_id.clone(),
        ctx_id.clone(),
        TaskStatus::new(TaskState::InputRequired),
    )
    .with_history(vec![Message::user_text("m-pg-legacy-0", "legacy")]);
    let legacy_val = serde_json::to_value(&legacy_task).expect("val");
    let pool = sqlx::postgres::PgPool::connect(&db).await.expect("pool");
    sqlx::query("INSERT INTO tasks (id, context_id, state, data) VALUES ($1, $2, $3, $4)")
        .bind(&task_id.0)
        .bind(&ctx_id.0)
        .bind(TaskState::InputRequired.to_string())
        .bind(&legacy_val)
        .execute(&pool)
        .await
        .expect("insert legacy pg row");
    pool.close().await;

    let paused_b = PausedHistoryAppend::wrap(Arc::new(pg_b) as Arc<dyn TaskStore>);
    let ha = unclaimed_handler(Idle, Arc::new(pg_a) as Arc<dyn TaskStore>, false);
    let hb = unclaimed_handler(Idle, Arc::clone(&paused_b) as Arc<dyn TaskStore>, false);
    let send_b = tokio::spawn({
        let p = cont_params(&task_id, &ctx_id, "m-pg-legacy-b", "from-B");
        async move { hb.on_send_message(p, true, None).await }
    });
    tokio::time::timeout(Duration::from_secs(5), paused_b.entered.notified())
        .await
        .expect("B paused");
    ha.on_send_message(
        cont_params(&task_id, &ctx_id, "m-pg-legacy-a", "from-A"),
        true,
        None,
    )
    .await
    .expect("A succeeds on legacy PG row");
    paused_b.release.notify_one();
    assert!(
        send_b.await.expect("join").is_err(),
        "stale B on legacy PG row must be rejected by CAS"
    );

    // 3. Read-only failover recovery on save_appending_history_cas_tx (pg_retry).
    let fo_pool = PostgresTaskStore::pool_options()
        .max_connections(1)
        .connect(&db)
        .await
        .expect("fo pool");
    let fo_store = Arc::new(
        PostgresTaskStore::from_pool(fo_pool.clone())
            .await
            .expect("fo store"),
    );
    let fo_id = TaskId::new("t-pg-cas-failover");
    let fo_ctx = ContextId::new("ctx-pg-cas-failover");
    fo_store
        .save(
            &Task::new(
                fo_id.clone(),
                fo_ctx.clone(),
                TaskStatus::new(TaskState::InputRequired),
            )
            .with_history(vec![Message::user_text("m-fo-0", "init")]),
        )
        .await
        .expect("seed fo task");

    // Demote the single pooled connection to read-only (emulating primary failover).
    {
        let mut conn = fo_pool.acquire().await.expect("acquire");
        sqlx::query("SET default_transaction_read_only = on")
            .execute(&mut *conn)
            .await
            .expect("demote");
    }

    let fo_handler = unclaimed_handler(Idle, Arc::clone(&fo_store) as Arc<dyn TaskStore>, false);
    fo_handler
        .on_send_message(
            cont_params(&fo_id, &fo_ctx, "m-fo-1", "after-failover"),
            true,
            None,
        )
        .await
        .expect("unclaimed continuation CAS must recover on read-only failover via pg_retry");

    fo_pool.close().await;
    drop(fo_store);
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
    )))
    .execute(&admin)
    .await;
    admin.close().await;
}
