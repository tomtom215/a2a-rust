// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Regression tests covering transactional multi-table SQL `delete()`,
//! partition-scoped & bounded reaper operations, SQL indexes (fresh and
//! upgraded schemas), and indexed PostgreSQL audit subject-reference fencing.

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
