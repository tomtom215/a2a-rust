// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Regression tests covering transactional multi-table SQL `delete()`,
//! partition-scoped & bounded reaper operations, SQL indexes (fresh and
//! upgraded schemas), and indexed PostgreSQL audit subject-reference fencing.

#![cfg(any(feature = "sqlite", feature = "postgres"))]

#[cfg(feature = "sqlite")]
mod sqlite_suite {
    use std::collections::HashSet;
    use std::time::Duration;

    use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
    use a2a_protocol_types::message::Message;
    use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};

    use a2a_protocol_server::push::SqlitePushOutbox;
    use a2a_protocol_server::store::migration::{BUILTIN_MIGRATIONS, MigrationRunner};
    use a2a_protocol_server::store::{
        ArtifactDelta, SqliteDelegationJournal, SqliteTaskStore, TaskStore,
        TenantAwareSqliteTaskStore, TenantContext,
    };

    fn sample_task(id: &str) -> Task {
        Task::new(
            TaskId::new(id),
            ContextId::new("ctx-1"),
            TaskStatus::new(TaskState::Working),
        )
        .with_history(vec![Message::user_text("m-1", "hello")])
    }

    async fn sqlite_indexes(pool: &sqlx::SqlitePool) -> HashSet<String> {
        let rows: Vec<(String,)> =
            sqlx::query_as("SELECT name FROM sqlite_master WHERE type = 'index'")
                .fetch_all(pool)
                .await
                .unwrap();
        rows.into_iter().map(|(name,)| name).collect()
    }

    #[tokio::test]
    async fn sqlite_delete_is_atomic_on_mid_delete_failure() {
        // Plain SqliteTaskStore: fail on `DELETE FROM tasks` via trigger and
        // assert task_events, task_artifact_appends, and a2a_task_messages roll back.
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let store = SqliteTaskStore::from_pool(pool.clone()).await.unwrap();
        let id = TaskId::new("t-atomic");
        let mut t = sample_task("t-atomic");
        store.save(&t).await.unwrap();
        store
            .append_event(
                &id,
                1,
                &StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
                    id.clone(),
                    t.context_id.clone(),
                    TaskStatus::new(TaskState::Working),
                )),
            )
            .await
            .unwrap();
        t.artifacts = Some(vec![a2a_protocol_types::artifact::Artifact::new(
            "a-1",
            vec![a2a_protocol_types::message::Part::text("p0")],
        )]);
        store
            .save_artifact_delta(&t, ArtifactDelta::Pushed { index: 0 })
            .await
            .unwrap();
        t.artifacts.as_mut().unwrap()[0]
            .parts
            .push(a2a_protocol_types::message::Part::text("p1"));
        store
            .save_artifact_delta(&t, ArtifactDelta::AppendedParts { index: 0, count: 1 })
            .await
            .unwrap();
        let pre_appends: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM task_artifact_appends WHERE task_id = 't-atomic'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(pre_appends, 1, "setup must populate task_artifact_appends");

        sqlx::query(
            "CREATE TRIGGER abort_task_delete BEFORE DELETE ON tasks
             BEGIN SELECT RAISE(ABORT, 'simulated mid-delete failure'); END",
        )
        .execute(&pool)
        .await
        .unwrap();

        assert!(
            store.delete(&id).await.is_err(),
            "delete must fail when trigger aborts"
        );

        let events: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM task_events WHERE task_id = 't-atomic'")
                .fetch_one(&pool)
                .await
                .unwrap();
        let msgs: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM a2a_task_messages WHERE task_id = 't-atomic'")
                .fetch_one(&pool)
                .await
                .unwrap();
        let appends: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM task_artifact_appends WHERE task_id = 't-atomic'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(events, 1, "task_events must roll back on delete failure");
        assert_eq!(
            msgs, 1,
            "a2a_task_messages must roll back on delete failure"
        );
        assert!(
            appends >= 1,
            "task_artifact_appends must roll back on delete failure"
        );

        // TenantAwareSqliteTaskStore: fail on `DELETE FROM tenant_tasks` via trigger.
        let tpool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let tstore = TenantAwareSqliteTaskStore::from_pool(tpool.clone())
            .await
            .unwrap();
        TenantContext::scope("acme", async {
            tstore.save(&sample_task("t-tenant-atomic")).await.unwrap();
            tstore
                .append_event(
                    &TaskId::new("t-tenant-atomic"),
                    1,
                    &StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
                        TaskId::new("t-tenant-atomic"),
                        ContextId::new("ctx-1"),
                        TaskStatus::new(TaskState::Working),
                    )),
                )
                .await
                .unwrap();
        })
        .await;

        sqlx::query(
            "CREATE TRIGGER abort_tenant_task_delete BEFORE DELETE ON tenant_tasks
             BEGIN SELECT RAISE(ABORT, 'simulated tenant mid-delete failure'); END",
        )
        .execute(&tpool)
        .await
        .unwrap();

        let err =
            TenantContext::scope("acme", tstore.delete(&TaskId::new("t-tenant-atomic"))).await;
        assert!(err.is_err());

        let tevents: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM tenant_task_events WHERE tenant_id = 'acme' AND task_id = 't-tenant-atomic'",
        )
        .fetch_one(&tpool)
        .await
        .unwrap();
        let tmsgs: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM a2a_tenant_task_messages WHERE tenant_id = 'acme' AND task_id = 't-tenant-atomic'",
        )
        .fetch_one(&tpool)
        .await
        .unwrap();
        assert_eq!(
            tevents, 1,
            "tenant_task_events must roll back on delete failure"
        );
        assert_eq!(
            tmsgs, 1,
            "a2a_tenant_task_messages must roll back on delete failure"
        );
    }

    #[tokio::test]
    async fn sqlite_take_abandoned_batch_scopes_exclusions_to_current_partition() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let store = TenantAwareSqliteTaskStore::from_pool(pool.clone())
            .await
            .unwrap();
        let claims = store.turn_claims().expect("claims");

        for tenant in ["tenant-a", "tenant-b"] {
            TenantContext::scope(tenant, store.save(&sample_task("shared-id")))
                .await
                .unwrap();
        }
        sqlx::query("UPDATE tenant_tasks SET updated_at = '2020-01-01 00:00:00.000'")
            .execute(&pool)
            .await
            .unwrap();

        let taken = TenantContext::scope(
            "tenant-a",
            claims.take_abandoned_batch(
                "reaper-1",
                Duration::from_secs(30),
                Duration::from_secs(5),
                Duration::from_secs(60),
                &["shared-id".to_owned()],
                10,
            ),
        )
        .await
        .expect("take_abandoned_batch");

        assert_eq!(
            taken.len(),
            1,
            "excluding shared-id in tenant-a must not suppress reaping tenant-b's shared-id"
        );
        assert_eq!(taken[0].scope, "tenant-b");
        assert_eq!(taken[0].task_id, "shared-id");
    }

    #[tokio::test]
    async fn sqlite_all_required_indexes_exist_on_fresh_and_upgraded_schemas() {
        // 1. Fresh SqliteTaskStore + TenantAwareSqliteTaskStore + Outbox + DelegationJournal
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        SqliteTaskStore::from_pool(pool.clone()).await.unwrap();
        TenantAwareSqliteTaskStore::from_pool(pool.clone())
            .await
            .unwrap();
        SqlitePushOutbox::from_pool(pool.clone()).await.unwrap();
        SqliteDelegationJournal::from_pool(pool.clone())
            .await
            .unwrap();

        let idx = sqlite_indexes(&pool).await;
        for expected in [
            "idx_tasks_retention",
            "idx_tenant_tasks_retention",
            "idx_idempotency_keys_created_at",
            "idx_tenant_idempotency_keys_created_at",
            "a2a_push_outbox_due",
            "a2a_push_outbox_owner",
            "a2a_push_outbox_caller",
            "a2a_delegations_settled_updated",
            "idx_a2a_task_claims_expires",
        ] {
            assert!(
                idx.contains(expected),
                "missing SQLite index {expected}; present: {idx:?}"
            );
        }

        // 2. Upgrade path: MigrationRunner from v12 -> latest adds the missing plain-store indexes.
        let up_pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let through_v12 =
            MigrationRunner::with_migrations(up_pool.clone(), &BUILTIN_MIGRATIONS[..12]);
        through_v12.run_pending().await.unwrap();
        let before = sqlite_indexes(&up_pool).await;
        assert!(!before.contains("idx_tasks_retention"));

        let applied = MigrationRunner::new(up_pool.clone())
            .run_pending()
            .await
            .unwrap();
        assert!(!applied.is_empty(), "expected a new migration past v12");
        let after = sqlite_indexes(&up_pool).await;
        for expected in [
            "idx_tasks_retention",
            "idx_idempotency_keys_created_at",
            "idx_a2a_task_claims_expires",
        ] {
            assert!(
                after.contains(expected),
                "MigrationRunner upgrade missing index {expected}"
            );
        }

        // 3. Upgrade path on pre-index outbox and delegation tables.
        let legacy = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE a2a_delegations (
                id TEXT PRIMARY KEY, owner TEXT NOT NULL, agent TEXT NOT NULL,
                tenant TEXT, idempotency_key TEXT, task_id TEXT, last_event_id TEXT,
                outcome TEXT, started_at_ms INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL
            )",
        )
        .execute(&legacy)
        .await
        .unwrap();
        SqliteDelegationJournal::from_pool(legacy.clone())
            .await
            .unwrap();
        assert!(
            sqlite_indexes(&legacy)
                .await
                .contains("a2a_delegations_settled_updated")
        );
    }

    #[cfg(feature = "audit")]
    #[tokio::test]
    async fn sqlite_audit_append_next_naming_deduplicates_sids() {
        use a2a_protocol_extensions::audit::{AuditRecord, kind};
        use a2a_protocol_server::audit::{
            AuditStore, NamedAppend, SqliteAuditStore, SubjectKey, sid_marker,
        };

        let store = SqliteAuditStore::new("sqlite::memory:").await.unwrap();
        let key = SubjectKey::new("k-dup", "sid-dup", "wrapped");
        assert!(store.put_subject_key("acme", &key).await.unwrap());

        let dup_sids = vec!["sid-dup".to_owned(), "sid-dup".to_owned()];
        let res = store
            .append_next_naming("acme", &dup_sids, &|head, _| {
                Box::pin(async move {
                    let (seq, prev) = match head {
                        Some((s, h)) => (s + 1, Some(h)),
                        None => (1, None),
                    };
                    let mut r = AuditRecord::new("acme", kind::CALL);
                    r.detail.insert(
                        "actor".into(),
                        serde_json::json!(format!("{}ct", sid_marker("sid-dup"))),
                    );
                    r.seal(seq, prev, "2026-10-08T12:00:00.000Z".into())?;
                    Ok(r)
                })
            })
            .await
            .unwrap();
        assert!(
            matches!(res, NamedAppend::Stored(_)),
            "SQLite append_next_naming must deduplicate sids instead of returning KeyGone: {res:?}"
        );
    }

    #[cfg(feature = "encryption")]
    #[tokio::test]
    async fn sqlite_encrypted_task_store_round_trip_deltas_and_legacy_mixed_migration() {
        use std::sync::Arc;

        use a2a_protocol_server::store::HistoryLimit;
        use a2a_protocol_server::store::encrypted::{
            AES_256_KEY_LEN, Aes256GcmCipher, EncryptedTaskStore,
        };
        use a2a_protocol_types::artifact::Artifact;
        use a2a_protocol_types::message::Part;

        const SECRET: &str = "SUPER-SECRET-SQLITE-META-999";

        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let raw = Arc::new(SqliteTaskStore::from_pool(pool.clone()).await.unwrap());
        let cipher: Arc<dyn a2a_protocol_server::store::encrypted::ContentCipher> =
            Arc::new(Aes256GcmCipher::new("k1", [9; AES_256_KEY_LEN]).unwrap());
        let enc = EncryptedTaskStore::from_arc(Arc::clone(&raw) as Arc<_>, Arc::clone(&cipher));

        let id = TaskId::new("t-enc-sqlite");
        let mut t = sample_task("t-enc-sqlite");
        t.metadata = Some(serde_json::json!({ "task_secret": SECRET }));
        t.history.as_mut().unwrap()[0].metadata =
            Some(serde_json::json!({ "hist_secret": SECRET }));
        let mut art = Artifact::new("a-1", vec![Part::text(SECRET)]);
        art.name = Some(format!("{SECRET}-name"));
        art.description = Some(format!("{SECRET}-desc"));
        art.metadata = Some(serde_json::json!({ "art_secret": SECRET }));
        t.artifacts = Some(vec![art]);
        enc.save(&t).await.unwrap();

        // Status delta + pushed artifact delta + appended parts + appended history.
        let mut status_msg = Message::agent_text("m-status", SECRET);
        status_msg.metadata = Some(serde_json::json!({ "status_secret": SECRET }));
        t.status.message = Some(status_msg);
        enc.save_status_delta(&t).await.unwrap();

        let mut pushed = Artifact::new("a-2", vec![Part::text(format!("{SECRET}-p0"))]);
        pushed.name = Some(format!("{SECRET}-pushed-name"));
        pushed.description = Some(format!("{SECRET}-pushed-desc"));
        pushed.metadata = Some(serde_json::json!({ "pushed_secret": SECRET }));
        t.artifacts.as_mut().unwrap().push(pushed);
        enc.save_artifact_delta(&t, ArtifactDelta::Pushed { index: 1 })
            .await
            .unwrap();

        t.artifacts.as_mut().unwrap()[1]
            .parts
            .push(Part::text(format!("{SECRET}-p1")));
        enc.save_artifact_delta(&t, ArtifactDelta::AppendedParts { index: 1, count: 1 })
            .await
            .unwrap();

        let mut extra_msg = Message::user_text("m-2", format!("{SECRET}-h2"));
        extra_msg.metadata = Some(serde_json::json!({ "h2_secret": SECRET }));
        t.history.as_mut().unwrap().push(extra_msg.clone());
        enc.save_appending_history(&t, &[extra_msg], HistoryLimit::new(100, 1024 * 1024))
            .await
            .unwrap();

        // Confirm zero plaintext leaks in raw SQLite tables.
        let raw_task: String =
            sqlx::query_scalar("SELECT data FROM tasks WHERE id = 't-enc-sqlite'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(
            !raw_task.contains(SECRET),
            "SQLite tasks.data leaked plaintext: {raw_task}"
        );
        let raw_msgs: Vec<(String,)> = sqlx::query_as(
            "SELECT message_json FROM a2a_task_messages WHERE task_id = 't-enc-sqlite'",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        for (m,) in &raw_msgs {
            assert!(
                !m.contains(SECRET),
                "SQLite a2a_task_messages leaked plaintext: {m}"
            );
        }

        // Round-trip via EncryptedTaskStore restores exact task verbatim.
        let opened = enc.get(&id).await.unwrap().unwrap();
        assert_eq!(
            serde_json::to_value(&opened).unwrap(),
            serde_json::to_value(&t).unwrap()
        );

        // Mixed-version legacy task (parts sealed, plaintext task.metadata and artifact.name):
        // strict store refuses; accept_unsealed_parts() reads it cleanly.
        let mut legacy = raw.get(&id).await.unwrap().unwrap();
        legacy.metadata = Some(serde_json::json!({ "legacy": "plain" }));
        legacy.artifacts.as_mut().unwrap()[0].name = Some("legacy-plain-name".to_owned());
        raw.save(&legacy).await.unwrap();

        assert!(
            enc.get(&id).await.is_err(),
            "strict EncryptedTaskStore must reject legacy unsealed metadata/headers"
        );
        let lenient = EncryptedTaskStore::from_arc(Arc::clone(&raw) as Arc<_>, cipher)
            .accept_unsealed_parts();
        let migrated = lenient.get(&id).await.unwrap().unwrap();
        assert_eq!(
            migrated.metadata,
            Some(serde_json::json!({ "legacy": "plain" }))
        );
        assert_eq!(
            migrated.artifacts.as_ref().unwrap()[0].name.as_deref(),
            Some("legacy-plain-name")
        );
    }
}

#[cfg(feature = "postgres")]
mod postgres_suite {
    use std::collections::HashSet;
    use std::str::FromStr;
    use std::time::Duration;

    use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
    use a2a_protocol_types::message::Message;
    use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};
    use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};

    use a2a_protocol_server::push::PostgresPushOutbox;
    use a2a_protocol_server::store::pg_migration::{BUILTIN_PG_MIGRATIONS, PgMigrationRunner};
    use a2a_protocol_server::store::{
        PostgresDelegationJournal, PostgresTaskStore, TaskStore, TenantAwarePostgresTaskStore,
        TenantContext,
    };

    fn sample_task(id: &str) -> Task {
        Task::new(
            TaskId::new(id),
            ContextId::new("ctx-1"),
            TaskStatus::new(TaskState::Working),
        )
        .with_history(vec![Message::user_text("m-1", "hello")])
    }

    async fn fresh_schema(prefix: &str) -> (PgPool, PgPool, String) {
        let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
        let schema = format!("{prefix}_{}", uuid::Uuid::new_v4().simple());
        let admin = PgPool::connect(&url).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
            .execute(&admin)
            .await
            .unwrap();
        let options = PgConnectOptions::from_str(&url)
            .unwrap()
            .options([("search_path", schema.as_str())]);
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await
            .unwrap();
        (admin, pool, schema)
    }

    async fn drop_schema(admin: &PgPool, schema: &str) {
        let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP SCHEMA IF EXISTS {schema} CASCADE"
        )))
        .execute(admin)
        .await;
    }

    async fn pg_indexes(pool: &PgPool, schema: &str) -> HashSet<String> {
        let rows: Vec<(String,)> =
            sqlx::query_as("SELECT indexname FROM pg_indexes WHERE schemaname = $1")
                .bind(schema)
                .fetch_all(pool)
                .await
                .unwrap();
        rows.into_iter().map(|(name,)| name).collect()
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
    async fn postgres_delete_is_atomic_on_mid_delete_failure() {
        let (admin, pool, schema) = fresh_schema("tx_del").await;

        // Plain PostgresTaskStore
        let store = PostgresTaskStore::from_pool(pool.clone()).await.unwrap();
        let id = TaskId::new("t-pg-atomic");
        store.save(&sample_task("t-pg-atomic")).await.unwrap();
        store
            .append_event(
                &id,
                1,
                &StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
                    id.clone(),
                    ContextId::new("ctx-1"),
                    TaskStatus::new(TaskState::Working),
                )),
            )
            .await
            .unwrap();

        sqlx::raw_sql(
            "CREATE FUNCTION abort_pg_delete() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN RAISE EXCEPTION 'simulated mid-delete failure'; END $$;
             CREATE TRIGGER trg_abort_tasks BEFORE DELETE ON tasks
                 FOR EACH ROW EXECUTE FUNCTION abort_pg_delete();",
        )
        .execute(&pool)
        .await
        .unwrap();

        assert!(store.delete(&id).await.is_err());

        let events: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM task_events WHERE task_id = 't-pg-atomic'")
                .fetch_one(&pool)
                .await
                .unwrap();
        let msgs: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM a2a_task_messages WHERE task_id = 't-pg-atomic'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(events, 1, "PG task_events must roll back on delete failure");
        assert_eq!(
            msgs, 1,
            "PG a2a_task_messages must roll back on delete failure"
        );

        // TenantAwarePostgresTaskStore
        let tstore = TenantAwarePostgresTaskStore::from_pool(pool.clone())
            .await
            .unwrap();
        let tid = TaskId::new("t-pg-tenant-atomic");
        TenantContext::scope("acme", async {
            tstore
                .save(&sample_task("t-pg-tenant-atomic"))
                .await
                .unwrap();
            tstore
                .append_event(
                    &tid,
                    1,
                    &StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
                        tid.clone(),
                        ContextId::new("ctx-1"),
                        TaskStatus::new(TaskState::Working),
                    )),
                )
                .await
                .unwrap();
        })
        .await;

        sqlx::raw_sql(
            "CREATE TRIGGER trg_abort_tenant_tasks BEFORE DELETE ON tenant_tasks
                 FOR EACH ROW EXECUTE FUNCTION abort_pg_delete();",
        )
        .execute(&pool)
        .await
        .unwrap();

        assert!(
            TenantContext::scope("acme", tstore.delete(&tid))
                .await
                .is_err()
        );
        let tevents: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM tenant_task_events WHERE tenant_id = 'acme' AND task_id = 't-pg-tenant-atomic'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        let tmsgs: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM a2a_tenant_task_messages WHERE tenant_id = 'acme' AND task_id = 't-pg-tenant-atomic'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            tevents, 1,
            "PG tenant_task_events must roll back on delete failure"
        );
        assert_eq!(
            tmsgs, 1,
            "PG a2a_tenant_task_messages must roll back on delete failure"
        );

        drop(pool);
        drop_schema(&admin, &schema).await;
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
    async fn postgres_reaper_scoped_batch_and_bounded_sweep_1000() {
        let (admin, pool, schema) = fresh_schema("reap_bound").await;
        let store = TenantAwarePostgresTaskStore::from_pool(pool.clone())
            .await
            .unwrap();
        let claims = store.turn_claims().expect("claims");

        // 1. Scoped exclusion via take_abandoned_batch.
        for tenant in ["tenant-a", "tenant-b"] {
            TenantContext::scope(tenant, store.save(&sample_task("shared-id")))
                .await
                .unwrap();
        }
        sqlx::query(
            "UPDATE tenant_tasks SET updated_at = now() - interval '1 hour'
              WHERE set_config('a2a.claims', 'on', true) = 'on'",
        )
        .execute(&pool)
        .await
        .unwrap();

        let taken = TenantContext::scope(
            "tenant-a",
            claims.take_abandoned_batch(
                "reaper-pg",
                Duration::from_secs(30),
                Duration::from_secs(5),
                Duration::from_secs(60),
                &["shared-id".to_owned()],
                10,
            ),
        )
        .await
        .expect("take_abandoned_batch");
        assert_eq!(
            taken.len(),
            1,
            "PG take_abandoned_batch must not suppress another tenant's colliding task_id"
        );
        assert_eq!(taken[0].scope, "tenant-b");
        assert_eq!(taken[0].task_id, "shared-id");

        // 2. Bounded sweep_candidates (LIMIT 1000).
        sqlx::query("DELETE FROM a2a_task_claims")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO a2a_task_claims
                (scope, task_id, owner, token, cancel_requested, expires_at, heartbeat_managed)
             SELECT 'tenant-a', 'exp-' || g, 'dead-owner', 'tok-' || g, FALSE,
                    now() - interval '10 minutes', FALSE
               FROM generate_series(1, 1050) g",
        )
        .execute(&pool)
        .await
        .unwrap();

        let first_swept = claims.sweep(Duration::ZERO).await.expect("first sweep");
        assert_eq!(
            first_swept, 1000,
            "first sweep must be bounded to 1000 claims per batch"
        );
        let second_swept = claims.sweep(Duration::ZERO).await.expect("second sweep");
        assert_eq!(second_swept, 50, "second sweep clears the remaining 50");

        drop(pool);
        drop_schema(&admin, &schema).await;
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
    async fn postgres_all_required_indexes_exist_on_fresh_and_upgraded_schemas() {
        let (admin, pool, schema) = fresh_schema("a2a_idx").await;
        PostgresTaskStore::from_pool(pool.clone()).await.unwrap();
        TenantAwarePostgresTaskStore::from_pool(pool.clone())
            .await
            .unwrap();
        PostgresPushOutbox::from_pool(pool.clone()).await.unwrap();
        PostgresDelegationJournal::from_pool(pool.clone())
            .await
            .unwrap();

        let idx = pg_indexes(&pool, &schema).await;
        for expected in [
            "idx_tenant_tasks_ctx_state",
            "idx_tasks_retention",
            "idx_tenant_tasks_retention",
            "idx_idempotency_keys_created_at",
            "idx_tenant_idempotency_keys_created_at",
            "a2a_push_outbox_due",
            "a2a_push_outbox_owner",
            "a2a_push_outbox_caller",
            "a2a_delegations_settled_updated",
            "idx_a2a_task_claims_expires",
        ] {
            assert!(
                idx.contains(expected),
                "missing PostgreSQL index {expected}; present: {idx:?}"
            );
        }

        // Verify EXPLAIN on terminal retention purge uses `idx_tasks_retention` (not Seq Scan).
        sqlx::query(
            "INSERT INTO tasks (id, context_id, state, data, updated_at)
             SELECT 'ret-' || g, 'ctx',
                    CASE WHEN g <= 10 THEN 'TASK_STATE_COMPLETED' ELSE 'TASK_STATE_WORKING' END,
                    '{}'::jsonb,
                    CASE WHEN g <= 10 THEN now() - interval '10 days' ELSE now() END
               FROM generate_series(1, 5000) g
              WHERE set_config('a2a.claims', 'on', true) = 'on'",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("ANALYZE tasks").execute(&pool).await.unwrap();
        let (plan,): (serde_json::Value,) = sqlx::query_as(
            "EXPLAIN (FORMAT JSON)
             SELECT ctid FROM tasks
              WHERE state IN ('TASK_STATE_COMPLETED', 'TASK_STATE_FAILED', 'TASK_STATE_CANCELED', 'TASK_STATE_REJECTED')
                AND updated_at < now() - $1::interval
              LIMIT $2
                FOR UPDATE SKIP LOCKED",
        )
        .bind("1 days")
        .bind(100_i64)
        .fetch_one(&pool)
        .await
        .unwrap();
        let plan_str = plan.to_string();
        assert!(
            plan_str.contains("idx_tasks_retention"),
            "expected terminal retention query to use idx_tasks_retention:\n{plan:#}"
        );

        // Verify PgMigrationRunner upgrades from v13 -> latest and creates plain-store indexes.
        let (admin2, up_pool, up_schema) = fresh_schema("a2a_idx_up").await;
        let through_v13 =
            PgMigrationRunner::with_migrations(up_pool.clone(), &BUILTIN_PG_MIGRATIONS[..13]);
        through_v13.run_pending().await.unwrap();
        assert!(
            !pg_indexes(&up_pool, &up_schema)
                .await
                .contains("idx_tasks_retention")
        );
        let applied = PgMigrationRunner::new(up_pool.clone())
            .run_pending()
            .await
            .unwrap();
        assert!(!applied.is_empty(), "expected a new PG migration past v13");
        let after = pg_indexes(&up_pool, &up_schema).await;
        assert!(after.contains("idx_tasks_retention"));
        assert!(after.contains("idx_idempotency_keys_created_at"));

        drop(pool);
        drop(up_pool);
        drop_schema(&admin, &schema).await;
        drop_schema(&admin2, &up_schema).await;
    }

    #[cfg(feature = "audit")]
    #[tokio::test]
    #[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
    async fn postgres_audit_fence_dedup_sids_indexed_subject_refs_and_upgrade_backfill() {
        use a2a_protocol_extensions::audit::{AuditRecord, kind};
        use a2a_protocol_server::audit::{
            AuditStore, NamedAppend, PostgresAuditStore, SubjectKey, sid_marker,
        };

        let (admin, pool, schema) = fresh_schema("audit_fence").await;

        // 1. Simulate a pre-upgrade PostgresAuditStore schema (no a2a_audit_subject_refs,
        //    no text_pattern_ops indexes) with pre-existing sealed rows on base & replica shard.
        sqlx::raw_sql(
            "CREATE TABLE a2a_audit_records (
                chain TEXT NOT NULL,
                seq BIGINT NOT NULL CHECK (seq > 0),
                time_ms BIGINT NOT NULL,
                hash TEXT NOT NULL,
                record TEXT NOT NULL,
                wal_record_id TEXT,
                PRIMARY KEY (chain, seq)
            );
            CREATE TABLE a2a_audit_checkpoints (
                chain TEXT NOT NULL, seq BIGINT NOT NULL, kind TEXT NOT NULL,
                checkpoint TEXT NOT NULL, PRIMARY KEY (chain, seq, kind)
            );
            CREATE TABLE a2a_audit_holds (
                chain TEXT PRIMARY KEY, reason TEXT NOT NULL, placed_at TEXT NOT NULL
            );
            CREATE TABLE a2a_audit_subject_keys (
                chain TEXT NOT NULL, lookup TEXT NOT NULL, sid TEXT NOT NULL, wrapped TEXT NOT NULL,
                PRIMARY KEY (chain, lookup), UNIQUE (chain, sid)
            );
            CREATE TABLE a2a_audit_chains (chain TEXT PRIMARY KEY);",
        )
        .execute(&pool)
        .await
        .unwrap();

        let mut pre_base = AuditRecord::new("acme", kind::CALL);
        pre_base.detail.insert(
            "actor".into(),
            serde_json::json!(format!("{}ciphertext", sid_marker("sid-legacy-base"))),
        );
        pre_base.detail.insert(
            "mixed".into(),
            serde_json::json!([
                "a2a-sealed:v1:decoy-without-colon",
                format!("{}ciphertext", sid_marker("sid-after-decoy"))
            ]),
        );
        pre_base
            .seal(1, None, "2026-10-08T12:00:01.000Z".into())
            .unwrap();
        let mut pre_shard = AuditRecord::new("acme#replica/r1", kind::CALL);
        pre_shard.detail.insert(
            "actor".into(),
            serde_json::json!(format!("{}ciphertext", sid_marker("sid-legacy-shard"))),
        );
        pre_shard
            .seal(1, None, "2026-10-08T12:00:02.000Z".into())
            .unwrap();

        for r in [&pre_base, &pre_shard] {
            sqlx::query(
                "INSERT INTO a2a_audit_records (chain, seq, time_ms, hash, record)
                 VALUES ($1, $2, 1000, $3, $4)",
            )
            .bind(&r.chain)
            .bind(i64::try_from(r.seq).unwrap())
            .bind(&r.hash)
            .bind(serde_json::to_string(r).unwrap())
            .execute(&pool)
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO a2a_audit_subject_keys (chain, lookup, sid, wrapped)
             VALUES ('acme', 'k-base', 'sid-legacy-base', 'w1'),
                    ('acme', 'k-decoy', 'sid-after-decoy', 'w1b'),
                    ('acme', 'k-shard', 'sid-legacy-shard', 'w2'),
                    ('acme', 'k-unused', 'sid-unused', 'w3')",
        )
        .execute(&pool)
        .await
        .unwrap();

        // Concurrent cold-start upgrade via from_pool: must create a2a_audit_subject_refs
        // + indexes & backfill idempotently without racing!
        let (s1, s2) = tokio::join!(
            PostgresAuditStore::from_pool(pool.clone()),
            PostgresAuditStore::from_pool(pool.clone()),
        );
        let store = s1.expect("concurrent upgrade 1");
        let _store2 = s2.expect("concurrent upgrade 2");
        let idx = pg_indexes(&pool, &schema).await;
        for expected in [
            "idx_a2a_audit_records_chain_pattern",
            "idx_a2a_audit_chains_pattern",
            "idx_a2a_audit_subject_refs_base_sid",
            "idx_a2a_audit_subject_refs_chain_sid",
        ] {
            assert!(
                idx.contains(expected),
                "missing audit index {expected}; present: {idx:?}"
            );
        }

        // Pre-existing backfilled rows (including real sid following a decoy prefix)
        // must block deleting referenced keys, while unreferenced key deletes cleanly.
        assert!(
            !store
                .delete_subject_key_unless_named("acme", "k-base", "sid-legacy-base", 0)
                .await
                .unwrap(),
            "backfilled base subject ref must prevent key deletion"
        );
        assert!(
            !store
                .delete_subject_key_unless_named("acme", "k-decoy", "sid-after-decoy", 0)
                .await
                .unwrap(),
            "backfilled sid after malformed decoy prefix must prevent key deletion"
        );
        assert!(
            !store
                .delete_subject_key_unless_named_across("acme", "k-shard", "sid-legacy-shard", &[])
                .await
                .unwrap(),
            "backfilled replica-shard subject ref must prevent cross-shard key deletion"
        );
        assert!(
            store
                .delete_subject_key_unless_named_across("acme", "k-unused", "sid-unused", &[])
                .await
                .unwrap(),
            "unreferenced key must delete cleanly"
        );

        // Live `append()` with decoy prefix before real sid must also index the real sid.
        let k_live = SubjectKey::new("k-live-decoy", "sid-live-after-decoy", "w-live");
        assert!(store.put_subject_key("acme", &k_live).await.unwrap());
        let mut live_rec = AuditRecord::new("acme", kind::CALL);
        live_rec.detail.insert(
            "items".into(),
            serde_json::json!([
                "a2a-sealed:v1:decoy",
                format!("{}ct", sid_marker("sid-live-after-decoy"))
            ]),
        );
        live_rec
            .seal(
                2,
                Some(pre_base.hash.clone()),
                "2026-10-08T12:00:02.500Z".into(),
            )
            .unwrap();
        assert_eq!(
            store.append(&live_rec).await.unwrap(),
            a2a_protocol_server::audit::Appended::Stored
        );
        assert!(
            !store
                .delete_subject_key_unless_named("acme", "k-live-decoy", "sid-live-after-decoy", 1)
                .await
                .unwrap(),
            "live append sid after decoy prefix must protect key above watermark 1"
        );

        // 2. Duplicate sids passed to append_next_naming must deduplicate and succeed!
        let k_dup = SubjectKey::new("k-dup", "sid-dup", "w-dup");
        assert!(store.put_subject_key("acme", &k_dup).await.unwrap());
        let dup_sids = vec!["sid-dup".to_owned(), "sid-dup".to_owned()];
        let appended = store
            .append_next_naming("acme#replica/r1", &dup_sids, &|head, _| {
                Box::pin(async move {
                    let (seq, prev) = match head {
                        Some((s, h)) => (s + 1, Some(h)),
                        None => (1, None),
                    };
                    let mut r = AuditRecord::new("acme#replica/r1", kind::CALL);
                    r.detail.insert(
                        "actor".into(),
                        serde_json::json!(format!("{}ct", sid_marker("sid-dup"))),
                    );
                    r.seal(seq, prev, "2026-10-08T12:00:03.000Z".into())?;
                    Ok(r)
                })
            })
            .await
            .unwrap();
        assert!(
            matches!(appended, NamedAppend::Stored(_)),
            "duplicate sids must be deduplicated instead of returning KeyGone: {appended:?}"
        );
        assert!(
            !store
                .delete_subject_key_unless_named_across(
                    "acme",
                    "k-dup",
                    "sid-dup",
                    &[("acme#replica/r1".to_owned(), 1)],
                )
                .await
                .unwrap(),
            "newly appended seq 2 subject ref must protect key above watermark 1"
        );

        // 3. Large-row EXPLAIN check: verify subject-ref query uses index scan on
        //    a2a_audit_subject_refs (no Seq Scan on a2a_audit_records).
        sqlx::query(
            "INSERT INTO a2a_audit_records (chain, seq, time_ms, hash, record)
             SELECT 'acme#replica/r2', g, 1000 + g, 'sha256:' || g, '{\"pad\":\"' || repeat('x', 200) || '\"}'
               FROM generate_series(1, 5000) g",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO a2a_audit_subject_refs (base_chain, chain, seq, sid)
             SELECT 'acme', 'acme#replica/r2', g, 'sid-bulk-' || g
               FROM generate_series(1, 5000) g",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::raw_sql("ANALYZE a2a_audit_records; ANALYZE a2a_audit_subject_refs;")
            .execute(&pool)
            .await
            .unwrap();

        let (plan,): (serde_json::Value,) = sqlx::query_as(
            "EXPLAIN (FORMAT JSON)
             SELECT 1
               FROM a2a_audit_subject_refs r
               LEFT JOIN unnest($2::text[], $3::bigint[]) AS w(chain, scanned)
                 ON w.chain = r.chain
              WHERE r.base_chain = $1
                AND r.sid = $4
                AND r.seq > COALESCE(w.scanned, 0)",
        )
        .bind("acme")
        .bind(["acme#replica/r2"])
        .bind([10_i64])
        .bind("sid-bulk-42")
        .fetch_one(&pool)
        .await
        .unwrap();
        let plan_str = plan.to_string();
        assert!(
            plan_str.contains("idx_a2a_audit_subject_refs_base_sid"),
            "expected index scan on idx_a2a_audit_subject_refs_base_sid, got:\n{plan:#}"
        );
        assert!(
            !plan_str.contains("Seq Scan"),
            "fence lookup must not Seq Scan:\n{plan:#}"
        );

        drop(pool);
        drop_schema(&admin, &schema).await;
    }

    #[cfg(feature = "encryption")]
    #[tokio::test]
    #[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
    async fn postgres_steering_cipher_seals_at_rest_and_rejects_aad_mismatch() {
        use std::future::Future;
        use std::pin::Pin;
        use std::sync::{Arc, Mutex};

        use a2a_protocol_server::store::encrypted::{
            AES_256_KEY_LEN, Aes256GcmCipher, ContentCipher,
        };
        use a2a_protocol_server::{
            AgentExecutor, EventEmitter, EventQueueWriter, RequestContext, RequestHandlerBuilder,
            SteeringConfig,
        };
        use a2a_protocol_types::params::MessageSendParams;
        use a2a_protocol_types::responses::SendMessageResponse;

        struct SteerExec {
            started: Arc<tokio::sync::Notify>,
            release: Arc<tokio::sync::Notify>,
            received: Arc<Mutex<Vec<String>>>,
        }

        impl AgentExecutor for SteerExec {
            fn execute<'a>(
                &'a self,
                ctx: &'a RequestContext,
                queue: &'a dyn EventQueueWriter,
            ) -> Pin<Box<dyn Future<Output = a2a_protocol_types::error::A2aResult<()>> + Send + 'a>>
            {
                Box::pin(async move {
                    let emit = EventEmitter::new(ctx, queue);
                    emit.status(TaskState::Working).await?;
                    self.started.notify_one();
                    self.release.notified().await;
                    if let Some(inbox) = ctx.inbox() {
                        while let Some(item) = inbox.try_recv() {
                            if let Some(text) = item.message.text() {
                                self.received.lock().unwrap().push(text.to_owned());
                            }
                        }
                    }
                    emit.status(TaskState::Completed).await
                })
            }
        }

        let (admin, pool, schema) = fresh_schema("steer_enc").await;
        let store = Arc::new(PostgresTaskStore::from_pool(pool.clone()).await.unwrap());
        let cipher = Arc::new(Aes256GcmCipher::new("st-pg", [0x5A; AES_256_KEY_LEN]).unwrap());

        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let received = Arc::new(Mutex::new(Vec::new()));

        let replica_a = Arc::new(
            RequestHandlerBuilder::new(SteerExec {
                started: Arc::clone(&started),
                release: Arc::clone(&release),
                received: Arc::clone(&received),
            })
            .without_agent_card()
            .with_task_store_arc(Arc::clone(&store) as Arc<_>)
            .with_turn_claim_timing(Duration::from_secs(5), Duration::from_millis(50))
            .with_steering(SteeringConfig::new())
            .with_steering_cipher(Arc::clone(&cipher) as Arc<_>)
            .build()
            .expect("replica A"),
        );
        let replica_b = Arc::new(
            RequestHandlerBuilder::new(SteerExec {
                started: Arc::new(tokio::sync::Notify::new()),
                release: Arc::new(tokio::sync::Notify::new()),
                received: Arc::new(Mutex::new(Vec::new())),
            })
            .without_agent_card()
            .with_task_store_arc(Arc::clone(&store) as Arc<_>)
            .with_turn_claim_timing(Duration::from_secs(5), Duration::from_millis(50))
            .with_steering(SteeringConfig::new())
            .with_steering_cipher(Arc::clone(&cipher) as Arc<_>)
            .build()
            .expect("replica B"),
        );

        let a_clone = Arc::clone(&replica_a);
        let start_handle = tokio::spawn(async move {
            let mut cfg = a2a_protocol_types::params::SendMessageConfiguration::new();
            cfg.return_immediately = Some(true);
            let mut params = MessageSendParams::new(Message::user_text("m-init", "start"));
            params.configuration = Some(cfg);
            a_clone.on_send_message(params, false, None).await.unwrap()
        });
        let task_id = match start_handle.await.unwrap() {
            a2a_protocol_server::SendMessageResult::Response(SendMessageResponse::Task(t)) => t.id,
            other => panic!("expected Task, got {other:?}"),
        };
        started.notified().await;

        let claim_token: String = sqlx::query_scalar(
            "SELECT token FROM a2a_task_claims WHERE scope = '' AND task_id = $1",
        )
        .bind(&task_id.0)
        .fetch_one(&pool)
        .await
        .unwrap();

        // Pre-create steering table and attach a capture trigger so we reliably
        // inspect every raw payload written by replica B to PostgreSQL even if
        // replica A polls and acks it immediately.
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS a2a_task_steering (
                 seq     BIGSERIAL PRIMARY KEY,
                 token   TEXT NOT NULL,
                 message TEXT NOT NULL,
                 scope   TEXT
             );
             CREATE TABLE steering_wire_capture (message TEXT NOT NULL);
             CREATE FUNCTION capture_steering_msg() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN
                 INSERT INTO steering_wire_capture(message) VALUES (NEW.message);
                 RETURN NEW;
             END $$;
             CREATE TRIGGER trg_capture_steering AFTER INSERT ON a2a_task_steering
                 FOR EACH ROW EXECUTE FUNCTION capture_steering_msg();",
        )
        .execute(&pool)
        .await
        .unwrap();

        // Send genuine encrypted steering via replica B.
        let mut steer_msg = Message::user_text("m-steer-1", "PG-STEER-SECRET-777");
        steer_msg.task_id = Some(task_id.clone());
        a2a_protocol_extensions::steering::declare(&mut steer_msg);
        let steer_params = MessageSendParams::new(steer_msg);
        replica_b
            .on_send_message(steer_params, false, None)
            .await
            .expect("replica B hands sealed steering");

        // Verify the exact payload written into PostgreSQL is sealed ciphertext.
        let captured: Vec<(String,)> = sqlx::query_as("SELECT message FROM steering_wire_capture")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(
            captured.len(),
            1,
            "expected 1 steering write from replica B"
        );
        assert!(
            captured[0].0.starts_with("a2a-sealed:v1:"),
            "PG steering row must be sealed, got: {}",
            captured[0].0
        );
        assert!(
            !captured[0].0.contains("PG-STEER-SECRET-777"),
            "PG steering row leaked plaintext: {}",
            captured[0].0
        );

        // Now also insert a wrong-AAD ciphertext and an unsealed JSON row directly into Postgres.
        let wrong_aad = serde_json::json!(["a2a-steering/v1", "", "other-task-id"])
            .to_string()
            .into_bytes();
        let bad_ct = cipher
            .seal(
                b"{\"message\":{\"messageId\":\"bad\",\"role\":\"ROLE_USER\",\"parts\":[{\"text\":\"WRONG-AAD-SHOULD-DROP\"}]}}".to_vec(),
                &wrong_aad,
            )
            .await
            .unwrap();
        use base64::Engine as _;
        let bad_encoded = format!(
            "a2a-sealed:v1:{}",
            base64::engine::general_purpose::STANDARD.encode(bad_ct)
        );
        sqlx::query(
            "INSERT INTO a2a_task_steering (scope, token, message)
             VALUES ('', $1, $2), ('', $1, '{\"message\":{\"messageId\":\"plain\",\"role\":\"ROLE_USER\",\"parts\":[{\"text\":\"UNSEALED-SHOULD-DROP\"}]}}')",
        )
        .bind(&claim_token)
        .bind(&bad_encoded)
        .execute(&pool)
        .await
        .unwrap();

        // Wait for replica A's steering poller to drain all queued rows from PostgreSQL.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let remaining: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM a2a_task_steering WHERE token = $1")
                    .bind(&claim_token)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            if remaining == 0 {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for replica A to drain PG steering rows ({remaining} left)"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        release.notify_one();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(t) = store.get(&task_id).await.unwrap()
                && t.status.state == TaskState::Completed
            {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for task completion"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        let got = received.lock().unwrap().clone();
        assert_eq!(
            got,
            vec!["PG-STEER-SECRET-777".to_owned()],
            "only valid AAD-authenticated sealed steering message may reach executor inbox"
        );

        drop(replica_a);
        drop(replica_b);
        drop(pool);
        drop_schema(&admin, &schema).await;
    }
}
