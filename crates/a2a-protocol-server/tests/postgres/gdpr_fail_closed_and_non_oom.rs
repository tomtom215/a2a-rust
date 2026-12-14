// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Live PostgreSQL GDPR Art. 15/17/20 EXPLAIN/index-scan and erasure tests.

#[cfg(all(feature = "audit", feature = "encryption", feature = "tool-loop"))]
use std::sync::Arc;
use std::time::Duration;

use a2a_protocol_extensions::delegation_journal::{DelegationJournal, DelegationRecord};
#[cfg(all(feature = "audit", feature = "encryption", feature = "tool-loop"))]
use a2a_protocol_server::gdpr::CallerDataController;
use a2a_protocol_server::push::PushConfigStore;
use a2a_protocol_server::push::outbox::{NewDelivery, PushOutbox};
use a2a_protocol_server::store::tenant::TenantContext;
use a2a_protocol_server::store::{Handed, LeaseStore, TaskStore};
#[cfg(all(feature = "audit", feature = "encryption", feature = "tool-loop"))]
use a2a_protocol_types::error::ErrorCode;
use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
use a2a_protocol_types::push::TaskPushNotificationConfig;
use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};

fn caller_partition(tenant: &str, caller: &str) -> String {
    format!("{tenant}\x1f{caller}")
}

fn status_event(task_id: &str) -> StreamResponse {
    StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
        TaskId::new(task_id),
        ContextId::new("ctx-1"),
        TaskStatus::new(TaskState::Working),
    ))
}

mod pg18 {
    use super::*;
    use a2a_protocol_server::push::{PostgresPushOutbox, TenantAwarePostgresPushConfigStore};
    use a2a_protocol_server::store::{
        PostgresDelegationJournal, PostgresLeaseStore, TenantAwarePostgresTaskStore,
    };

    struct ScratchDb {
        admin_url: String,
        name: String,
        url: String,
    }

    impl ScratchDb {
        async fn create(tag: &str) -> Self {
            let admin_url = std::env::var("A2A_TEST_POSTGRES_URL")
                .expect("A2A_TEST_POSTGRES_URL must be set for ignored postgres tests");
            let (base, _) = admin_url.rsplit_once('/').expect("a database in the URL");
            let name = format!("a2a_gdpr_{tag}_{}", uuid::Uuid::new_v4().simple());
            let admin = sqlx::postgres::PgPoolOptions::new()
                .max_connections(1)
                .connect(&admin_url)
                .await
                .expect("admin pool");
            sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
                .execute(&admin)
                .await
                .expect("create scratch db");
            admin.close().await;
            let url = format!("{base}/{name}");
            Self {
                admin_url,
                name,
                url,
            }
        }

        async fn drop_db(self) {
            let admin = sqlx::postgres::PgPoolOptions::new()
                .max_connections(1)
                .connect(&self.admin_url)
                .await
                .expect("admin pool");
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)",
                self.name
            )))
            .execute(&admin)
            .await
            .expect("drop scratch db");
            admin.close().await;
        }
    }

    async fn table_scan_stats(pool: &sqlx::PgPool, table: &str) -> (i64, i64, i64) {
        sqlx::query("SELECT pg_stat_force_next_flush()")
            .execute(pool)
            .await
            .unwrap();
        // Give PG18 stats collector a brief moment to reflect flushed counters.
        tokio::time::sleep(Duration::from_millis(25)).await;
        sqlx::query_as(
            "SELECT COALESCE(seq_scan, 0), COALESCE(seq_tup_read, 0), COALESCE(idx_scan, 0)
             FROM pg_stat_user_tables WHERE relname = $1",
        )
        .bind(table)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    fn collect_plan_nodes(
        node: &serde_json::Value,
        seq_scans: &mut Vec<String>,
        index_scans: &mut Vec<String>,
    ) {
        if let Some(node_type) = node.get("Node Type").and_then(|v| v.as_str()) {
            let rel = node
                .get("Relation Name")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            if node_type == "Seq Scan" {
                seq_scans.push(format!("{node_type} on {rel}"));
            } else if node_type.contains("Index") {
                let idx = node
                    .get("Index Name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("?");
                index_scans.push(format!("{node_type}({idx}) on {rel}"));
            }
        }
        if let Some(children) = node.get("Plans").and_then(|v| v.as_array()) {
            for child in children {
                collect_plan_nodes(child, seq_scans, index_scans);
            }
        }
    }

    async fn assert_explain_uses_index_no_seq_scan(
        pool: &sqlx::PgPool,
        label: &str,
        sql: &str,
        caller: &str,
    ) {
        let explain_sql = format!("EXPLAIN (ANALYZE, FORMAT JSON) {sql}");
        let (plan_json,): (serde_json::Value,) = sqlx::query_as(sqlx::AssertSqlSafe(explain_sql))
            .bind(caller)
            .fetch_one(pool)
            .await
            .unwrap_or_else(|e| panic!("EXPLAIN failed for {label}: {e}"));
        let root = &plan_json[0]["Plan"];
        let mut seq_scans = Vec::new();
        let mut index_scans = Vec::new();
        collect_plan_nodes(root, &mut seq_scans, &mut index_scans);
        assert!(
            seq_scans.is_empty(),
            "{label} used Seq Scan(s) {seq_scans:?} in PG18 plan:\n{}",
            serde_json::to_string_pretty(&plan_json).unwrap()
        );
        assert!(
            !index_scans.is_empty(),
            "{label} did not use any Index Scan in PG18 plan:\n{}",
            serde_json::to_string_pretty(&plan_json).unwrap()
        );
    }

    /// P0-2: Live PostgreSQL 18 proof (both `EXPLAIN (ANALYZE, FORMAT JSON)`
    /// AND `pg_stat_user_tables`) that single-caller `export_caller` and
    /// `erase_caller` across `a2a_push_outbox`, `a2a_delegations`,
    /// `a2a_leases`, `a2a_lease_groups`, `a2a_task_claims`,
    /// `a2a_task_steering`, `tenant_push_configs`, and `a2a_caller_partitions`
    /// use index scans and NEVER sequential-scan thousands of unrelated rows!
    #[tokio::test]
    #[ignore = "requires live PostgreSQL via A2A_TEST_POSTGRES_URL"]
    async fn pg18_single_caller_gdpr_queries_use_index_scans_not_seq_scans() {
        let db = ScratchDb::create("plan").await;
        let seed_pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(4)
            .connect(&db.url)
            .await
            .unwrap();

        let seed_tasks = TenantAwarePostgresTaskStore::from_pool(seed_pool.clone())
            .await
            .unwrap();
        let seed_outbox = PostgresPushOutbox::from_pool(seed_pool.clone())
            .await
            .unwrap();
        let seed_delegations = PostgresDelegationJournal::from_pool(seed_pool.clone())
            .await
            .unwrap();
        let seed_leases = PostgresLeaseStore::from_pool(seed_pool.clone())
            .await
            .unwrap();
        let seed_push_configs = TenantAwarePostgresPushConfigStore::from_pool(seed_pool.clone())
            .await
            .unwrap();
        let seed_claims = seed_tasks.turn_claims().expect("pg claims");

        let target = "bearer:target-alice";
        let target_part = caller_partition("ténant-日本語", target);
        let event_json = serde_json::to_string(&status_event("t-1")).unwrap();

        // Seed 6,000 unrelated multi-caller rows per table + target caller rows.
        sqlx::query(
            r"INSERT INTO a2a_push_outbox
                (delivery_id, tenant, caller, task_id, config_id, event, ends_turn, bytes)
             SELECT 'dl-' || g,
                    't' || (g % 50) || E'\x1f' || 'bearer:other-' || g,
                    'bearer:other-' || g,
                    'task-' || g, 'cfg-1', $1, FALSE, length($1)
             FROM generate_series(1, 6000) g",
        )
        .bind(&event_json)
        .execute(&seed_pool)
        .await
        .unwrap();
        seed_outbox
            .record(
                vec![
                    NewDelivery {
                        delivery_id: "dl-target-1".into(),
                        tenant: target_part.clone(),
                        caller: None,
                        task_id: "t-target-1".into(),
                        config_id: "cfg-1".into(),
                        event: status_event("t-target-1"),
                        ends_turn: false,
                    },
                    NewDelivery {
                        delivery_id: "dl-target-2".into(),
                        tenant: "acme".into(),
                        caller: Some(target.into()),
                        task_id: "t-target-2".into(),
                        config_id: "cfg-1".into(),
                        event: status_event("t-target-2"),
                        ends_turn: false,
                    },
                ],
                10,
            )
            .await
            .unwrap();

        sqlx::query(
            r"INSERT INTO a2a_delegations
                (id, owner, agent, tenant, started_at_ms, updated_at_ms)
             SELECT 'del-' || g,
                    't' || (g % 50) || E'\x1f' || 'bearer:other-' || g,
                    'https://child.example',
                    't' || (g % 50) || E'\x1f' || 'bearer:other-' || g,
                    g, g
             FROM generate_series(1, 6000) g",
        )
        .execute(&seed_pool)
        .await
        .unwrap();
        seed_delegations
            .begin(
                &DelegationRecord::new("del-target-1", target, "https://child.example", 9001)
                    .with_tenant(Some("acme".into())),
            )
            .await
            .unwrap();
        seed_delegations
            .begin(
                &DelegationRecord::new("del-target-2", "sup-1", "https://child.example", 9002)
                    .with_tenant(Some(target_part.clone())),
            )
            .await
            .unwrap();

        sqlx::query(
            r"INSERT INTO a2a_leases (tenant, task_id, ttl_ms, deadline_ms, key_version, generation)
             SELECT 't' || (g % 50) || E'\x1f' || 'bearer:other-' || g,
                    'task-' || g, 60000, 9999999999999, 2, g
             FROM generate_series(1, 6000) g",
        )
        .execute(&seed_pool)
        .await
        .unwrap();
        sqlx::query(
            r"INSERT INTO a2a_lease_groups (tenant, group_id, ttl_ms, deadline_ms)
             SELECT 't' || (g % 50) || E'\x1f' || 'bearer:other-' || g,
                    'grp-' || g, 60000, 9999999999999
             FROM generate_series(1, 6000) g",
        )
        .execute(&seed_pool)
        .await
        .unwrap();
        seed_leases
            .grant_grouped_fenced(
                &target_part,
                "t-target-lease",
                "grp-target",
                60_000,
                999_999,
            )
            .await
            .unwrap();

        sqlx::query(
            r"INSERT INTO tenant_push_configs (tenant_id, task_id, id, data)
             SELECT 't' || (g % 50) || E'\x1f' || 'bearer:other-' || g,
                    'task-' || g, 'c1',
                    jsonb_build_object('taskId', 'task-' || g, 'url', 'https://other.example/' || g)
             FROM generate_series(1, 6000) g",
        )
        .execute(&seed_pool)
        .await
        .unwrap();
        TenantContext::scope(target_part.clone(), async {
            seed_push_configs
                .set(TaskPushNotificationConfig::new(
                    "t-target-cfg".to_owned(),
                    "https://target.example/hook".to_owned(),
                ))
                .await
                .unwrap();
            seed_tasks
                .save(&Task::new(
                    TaskId::new("t-target-task"),
                    ContextId::new("ctx"),
                    TaskStatus::new(TaskState::Working),
                ))
                .await
                .unwrap();
        })
        .await;

        // Seed 6,000 unrelated partitions in `a2a_caller_partitions`,
        // `a2a_task_claims`, and `a2a_task_steering` + target rows.
        sqlx::query(
            r"INSERT INTO a2a_caller_partitions (partition)
             SELECT 't' || (g % 50) || E'\x1f' || 'bearer:other-' || g
             FROM generate_series(1, 6000) g
             ON CONFLICT DO NOTHING",
        )
        .execute(&seed_pool)
        .await
        .unwrap();
        assert!(
            seed_claims
                .claim(
                    &target_part,
                    "t-target-claim",
                    "r1",
                    "tok-target-claim",
                    Duration::from_secs(60)
                )
                .await
                .unwrap()
        );
        assert_eq!(
            seed_claims
                .hand_steering(&target_part, "t-target-claim", "TARGET-STEER-PII", 4)
                .await
                .unwrap(),
            Handed::Queued
        );
        sqlx::query(
            r"INSERT INTO a2a_task_claims (scope, task_id, owner, token, expires_at)
             SELECT 't' || (g % 50) || E'\x1f' || 'bearer:other-' || g,
                    'task-' || g, 'r1', 'tok-other-' || g, now() + interval '1 hour'
             FROM generate_series(1, 6000) g",
        )
        .execute(&seed_pool)
        .await
        .unwrap();
        sqlx::query(
            r"INSERT INTO a2a_task_steering (token, scope, message)
             SELECT 'tok-other-' || g,
                    't' || (g % 50) || E'\x1f' || 'bearer:other-' || g,
                    'other-steer-' || g
             FROM generate_series(1, 6000) g",
        )
        .execute(&seed_pool)
        .await
        .unwrap();

        for tbl in [
            "a2a_push_outbox",
            "a2a_delegations",
            "a2a_leases",
            "a2a_lease_groups",
            "a2a_task_claims",
            "a2a_task_steering",
            "tenant_push_configs",
            "a2a_caller_partitions",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!("ANALYZE {tbl}")))
                .execute(&seed_pool)
                .await
                .unwrap();
        }
        // Close the seeding pool so all DDL/seeding backend stats flush BEFORE reset.
        drop(seed_claims);
        drop(seed_push_configs);
        drop(seed_leases);
        drop(seed_delegations);
        drop(seed_outbox);
        drop(seed_tasks);
        seed_pool.close().await;

        // Open a fresh single-connection pool for deterministic EXPLAIN & stats checks.
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect(&db.url)
            .await
            .unwrap();
        let tasks = TenantAwarePostgresTaskStore::from_pool(pool.clone())
            .await
            .unwrap();
        let outbox = PostgresPushOutbox::from_pool(pool.clone()).await.unwrap();
        let delegations = PostgresDelegationJournal::from_pool(pool.clone())
            .await
            .unwrap();
        let leases = PostgresLeaseStore::from_pool(pool.clone()).await.unwrap();
        let push_configs = TenantAwarePostgresPushConfigStore::from_pool(pool.clone())
            .await
            .unwrap();
        let claims = tasks.turn_claims().expect("pg claims");

        // 1. Explicit PostgreSQL 18 EXPLAIN (ANALYZE, FORMAT JSON) assertions.
        assert_explain_uses_index_no_seq_scan(
            &pool,
            "a2a_push_outbox export",
            r"WITH by_caller AS (
                SELECT seq FROM a2a_push_outbox WHERE caller = $1 AND seq > 0 ORDER BY seq ASC LIMIT 500
              ), by_tenant AS (
                SELECT seq FROM a2a_push_outbox
                WHERE strpos(tenant, E'\x1f') > 0
                  AND substr(tenant, strpos(tenant, E'\x1f') + 1) = $1
                  AND seq > 0
                ORDER BY seq ASC LIMIT 500
              ), page_seqs AS (
                SELECT seq FROM by_caller UNION SELECT seq FROM by_tenant ORDER BY seq ASC LIMIT 500
              )
              SELECT o.seq FROM a2a_push_outbox o JOIN page_seqs p ON p.seq = o.seq ORDER BY o.seq ASC",
            target,
        )
        .await;
        assert_explain_uses_index_no_seq_scan(
            &pool,
            "a2a_delegations export",
            r"WITH by_owner AS (
                SELECT id, started_at_ms FROM a2a_delegations WHERE owner = $1 ORDER BY started_at_ms ASC, id ASC LIMIT 500
              ), by_owner_caller AS (
                SELECT id, started_at_ms FROM a2a_delegations
                WHERE strpos(owner, E'\x1f') > 0 AND substr(owner, strpos(owner, E'\x1f') + 1) = $1
                ORDER BY started_at_ms ASC, id ASC LIMIT 500
              ), by_tenant_caller AS (
                SELECT id, started_at_ms FROM a2a_delegations
                WHERE tenant IS NOT NULL AND strpos(tenant, E'\x1f') > 0 AND substr(tenant, strpos(tenant, E'\x1f') + 1) = $1
                ORDER BY started_at_ms ASC, id ASC LIMIT 500
              ), page_ids AS (
                SELECT id, started_at_ms FROM by_owner UNION SELECT id, started_at_ms FROM by_owner_caller UNION SELECT id, started_at_ms FROM by_tenant_caller
                ORDER BY started_at_ms ASC, id ASC LIMIT 500
              )
              SELECT d.id FROM a2a_delegations d JOIN page_ids p ON p.id = d.id ORDER BY d.started_at_ms ASC, d.id ASC",
            target,
        )
        .await;
        assert_explain_uses_index_no_seq_scan(
            &pool,
            "a2a_leases export",
            r"SELECT tenant, task_id FROM a2a_leases
              WHERE strpos(tenant, E'\x1f') > 0 AND substr(tenant, strpos(tenant, E'\x1f') + 1) = $1
              ORDER BY tenant ASC, task_id ASC LIMIT 500",
            target,
        )
        .await;
        assert_explain_uses_index_no_seq_scan(
            &pool,
            "a2a_lease_groups export",
            r"SELECT tenant, group_id FROM a2a_lease_groups
              WHERE strpos(tenant, E'\x1f') > 0 AND substr(tenant, strpos(tenant, E'\x1f') + 1) = $1
              ORDER BY tenant ASC, group_id ASC LIMIT 500",
            target,
        )
        .await;
        assert_explain_uses_index_no_seq_scan(
            &pool,
            "a2a_task_claims export",
            r"SELECT scope, task_id FROM a2a_task_claims
              WHERE strpos(scope, E'\x1f') > 0 AND substr(scope, strpos(scope, E'\x1f') + 1) = $1
              ORDER BY scope ASC, task_id ASC LIMIT 500",
            target,
        )
        .await;
        assert_explain_uses_index_no_seq_scan(
            &pool,
            "a2a_task_steering export",
            r"SELECT s.seq, s.scope, c.task_id, s.message
              FROM a2a_task_steering s LEFT JOIN a2a_task_claims c ON c.token = s.token
              WHERE s.scope IS NOT NULL AND strpos(s.scope, E'\x1f') > 0
                AND substr(s.scope, strpos(s.scope, E'\x1f') + 1) = $1
                AND s.seq > -9223372036854775808
              ORDER BY s.seq ASC LIMIT 500",
            target,
        )
        .await;
        assert_explain_uses_index_no_seq_scan(
            &pool,
            "tenant_push_configs export",
            r"SELECT tenant_id, task_id, id FROM tenant_push_configs
              WHERE strpos(tenant_id, E'\x1f') > 0 AND substr(tenant_id, strpos(tenant_id, E'\x1f') + 1) = $1
              ORDER BY tenant_id ASC, task_id ASC, id ASC LIMIT 500",
            target,
        )
        .await;
        assert_explain_uses_index_no_seq_scan(
            &pool,
            "a2a_caller_partitions lookup",
            r"SELECT partition FROM a2a_caller_partitions
              WHERE strpos(partition, E'\x1f') > 0 AND substr(partition, strpos(partition, E'\x1f') + 1) = $1
              ORDER BY partition ASC",
            target,
        )
        .await;

        // 2. Reset stats on this single connection and run real production export + erase!
        sqlx::query("SELECT pg_stat_reset()")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("SELECT pg_stat_force_next_flush()")
            .execute(&pool)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(25)).await;

        let exported_outbox = outbox.export_caller(target).await.unwrap();
        assert_eq!(exported_outbox.len(), 2);
        let erased_outbox = outbox.erase_caller(target).await.unwrap();
        assert_eq!(erased_outbox, 2);

        let exported_del = delegations.export_caller(target).await.unwrap();
        assert_eq!(exported_del.len(), 2);
        let erased_del = delegations.erase_caller(target).await.unwrap();
        assert_eq!(erased_del, 2);

        let exported_leases = leases.export_caller(target).await.unwrap();
        assert_eq!(exported_leases.leases.len(), 1);
        assert_eq!(exported_leases.groups.len(), 1);
        assert_eq!(exported_leases.leases[0].tenant, "ténant-日本語");
        let erased_leases = leases.erase_caller(target).await.unwrap();
        assert_eq!(erased_leases, 2);

        let exported_claims = claims.export_caller(target).await.unwrap();
        assert_eq!(exported_claims.claims.len(), 1);
        assert_eq!(exported_claims.steering_messages.len(), 1);
        assert_eq!(
            exported_claims.steering_messages[0].message,
            "TARGET-STEER-PII"
        );
        let erased_claims = claims.erase_caller(target).await.unwrap();
        assert_eq!(erased_claims, 2);

        let exported_cfgs = push_configs.export_caller(target).await.unwrap();
        assert_eq!(exported_cfgs.len(), 1);
        let erased_cfgs = push_configs.erase_caller(target).await.unwrap();
        assert_eq!(erased_cfgs.rows, 1);

        let exported_tasks = tasks.export_caller(target).await.unwrap();
        assert_eq!(exported_tasks.len(), 1);
        assert_eq!(exported_tasks[0].tenant, "ténant-日本語");
        let erased_tasks = tasks.erase_caller(target).await.unwrap();
        assert!(erased_tasks.rows >= 1);

        let tables = [
            "a2a_push_outbox",
            "a2a_delegations",
            "a2a_leases",
            "a2a_lease_groups",
            "a2a_task_claims",
            "a2a_task_steering",
            "tenant_push_configs",
            "a2a_caller_partitions",
        ];
        let mut stats = Vec::new();
        for tbl in tables {
            stats.push((tbl, table_scan_stats(&pool, tbl).await));
        }

        drop(claims);
        drop(push_configs);
        drop(leases);
        drop(delegations);
        drop(outbox);
        drop(tasks);
        pool.close().await;
        db.drop_db().await;

        for (tbl, (seq_scan, seq_tup, idx_scan)) in stats {
            assert_eq!(
                seq_scan, 0,
                "{tbl} performed {seq_scan} sequential scans reading {seq_tup} rows (idx_scan={idx_scan})"
            );
            assert_eq!(seq_tup, 0, "{tbl} read {seq_tup} rows via sequential scan");
            assert!(idx_scan > 0, "{tbl} must use an index scan");
        }
    }

    /// P0-2 / P0-3: Live PostgreSQL 18 proof that legacy pre-migration tables
    /// (without `a2a_task_steering.scope` and without new caller indexes)
    /// upgrade cleanly and idempotently, backfilling live steering `scope` and
    /// preserving unrelated callers & unattributed pre-migration orphans.
    #[tokio::test]
    #[ignore = "requires live PostgreSQL via A2A_TEST_POSTGRES_URL"]
    async fn pg18_legacy_pre_migration_tables_upgrade_idempotently() {
        let db = ScratchDb::create("legacy_upg").await;
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect(&db.url)
            .await
            .unwrap();

        let alice = "bearer:alice-pg-legacy";
        let bob = "bearer:bob-pg-legacy";
        let p_alice = caller_partition("ténant-日本語", alice);
        let p_bob = caller_partition("ténant-日本語", bob);

        // Create legacy pre-migration tables WITHOUT `a2a_task_steering.scope`
        // and WITHOUT the new caller expression indexes.
        for ddl in [
            "CREATE TABLE a2a_task_claims (
                scope TEXT NOT NULL, task_id TEXT NOT NULL, owner TEXT NOT NULL,
                token TEXT NOT NULL UNIQUE, cancel_requested BOOLEAN NOT NULL DEFAULT FALSE,
                expires_at TIMESTAMPTZ NOT NULL, PRIMARY KEY (scope, task_id)
            )",
            "CREATE TABLE a2a_task_steering (
                seq BIGSERIAL PRIMARY KEY,
                token TEXT NOT NULL,
                message TEXT NOT NULL
            )",
        ] {
            sqlx::query(ddl).execute(&pool).await.unwrap();
        }
        sqlx::query(
            "INSERT INTO a2a_task_claims (scope, task_id, owner, token, expires_at)
             VALUES ($1, 't-a', 'r1', 'tok-pg-leg-a', now() + interval '1 hour'),
                    ($2, 't-b', 'r1', 'tok-pg-leg-b', now() + interval '1 hour')",
        )
        .bind(&p_alice)
        .bind(&p_bob)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO a2a_task_steering (token, message) VALUES
             ('tok-pg-leg-a', 'ALICE-PG-LEGACY-LIVE'),
             ('tok-pg-leg-b', 'BOB-PG-LEGACY-LIVE'),
             ('tok-pg-unknown-orphan', 'PG-UNKNOWN-ORPHAN')",
        )
        .execute(&pool)
        .await
        .unwrap();

        // Open new stores TWICE to verify clean idempotent migration on legacy PG18 DB!
        for _ in 0..2 {
            let _tasks = TenantAwarePostgresTaskStore::from_pool(pool.clone())
                .await
                .unwrap();
            let _cfgs = TenantAwarePostgresPushConfigStore::from_pool(pool.clone())
                .await
                .unwrap();
            let _outbox = PostgresPushOutbox::from_pool(pool.clone()).await.unwrap();
            let _dels = PostgresDelegationJournal::from_pool(pool.clone())
                .await
                .unwrap();
            let _leases = PostgresLeaseStore::from_pool(pool.clone()).await.unwrap();
        }

        let tasks = TenantAwarePostgresTaskStore::from_pool(pool.clone())
            .await
            .unwrap();
        let claims = tasks.turn_claims().expect("pg claims");

        let exported = claims.export_caller(alice).await.unwrap();
        assert_eq!(exported.claims.len(), 1);
        assert_eq!(exported.steering_messages.len(), 1);
        assert_eq!(
            exported.steering_messages[0].message,
            "ALICE-PG-LEGACY-LIVE"
        );

        // Verify caller expression indexes were created on legacy tables.
        let indexes: Vec<String> = sqlx::query_scalar(
            "SELECT indexname FROM pg_indexes
             WHERE indexname IN (
                 'a2a_push_outbox_caller',
                 'a2a_push_outbox_tenant_caller',
                 'a2a_delegations_owner_caller',
                 'a2a_delegations_tenant_caller',
                 'a2a_leases_caller',
                 'a2a_lease_groups_caller',
                 'idx_a2a_task_claims_caller',
                 'idx_a2a_task_steering_scope_caller',
                 'idx_a2a_task_steering_unscoped',
                 'idx_tenant_push_configs_caller',
                 'idx_a2a_caller_partitions_caller'
             )",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            indexes.len(),
            11,
            "missing expected PG18 caller indexes: {indexes:?}"
        );

        // Erase Alice: removes ONLY Alice's claim & backfilled steering row.
        let erased = claims.erase_caller(alice).await.unwrap();
        assert_eq!(erased, 2);

        let remaining: Vec<String> =
            sqlx::query_scalar("SELECT message FROM a2a_task_steering ORDER BY seq")
                .fetch_all(&pool)
                .await
                .unwrap();
        drop(claims);
        drop(tasks);
        pool.close().await;
        db.drop_db().await;

        assert_eq!(
            remaining,
            vec![
                "BOB-PG-LEGACY-LIVE".to_owned(),
                "PG-UNKNOWN-ORPHAN".to_owned(),
            ]
        );
    }

    /// P0-3: Live PostgreSQL 18 proof that `PostgresTurnClaims::erase_caller`
    /// deletes ONLY target caller's orphaned steering rows and leaves other
    /// callers' orphaned steering rows 100% untouched.
    #[tokio::test]
    #[ignore = "requires live PostgreSQL via A2A_TEST_POSTGRES_URL"]
    async fn pg18_erase_caller_preserves_other_callers_orphaned_steering() {
        let db = ScratchDb::create("steer_iso").await;
        let store = TenantAwarePostgresTaskStore::new(&db.url).await.unwrap();
        let claims = store.turn_claims().expect("pg claims");
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect(&db.url)
            .await
            .unwrap();

        let alice = "bearer:alice-pg-iso";
        let bob = "bearer:bob-pg-iso";
        let p_alice = caller_partition("acme", alice);
        let p_bob = caller_partition("acme", bob);

        assert!(
            claims
                .claim(&p_alice, "t-a", "r1", "tok-a1", Duration::from_secs(60))
                .await
                .unwrap()
        );
        assert!(
            claims
                .claim(&p_bob, "t-b", "r1", "tok-b1", Duration::from_secs(60))
                .await
                .unwrap()
        );
        assert_eq!(
            claims
                .hand_steering(&p_alice, "t-a", "ALICE-PG-ORPHAN", 4)
                .await
                .unwrap(),
            Handed::Queued
        );
        assert_eq!(
            claims
                .hand_steering(&p_bob, "t-b", "BOB-PG-KEEP", 4)
                .await
                .unwrap(),
            Handed::Queued
        );

        // Expire both claims and take over + release so both steering rows are orphaned.
        sqlx::query(
            "UPDATE a2a_task_claims SET expires_at = now() - interval '1 second'
             WHERE token IN ('tok-a1', 'tok-b1')",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert!(
            claims
                .claim(&p_alice, "t-a", "r2", "tok-a2", Duration::from_secs(60))
                .await
                .unwrap()
        );
        assert!(
            claims
                .claim(&p_bob, "t-b", "r2", "tok-b2", Duration::from_secs(60))
                .await
                .unwrap()
        );
        claims.release("tok-a2").await.unwrap();
        claims.release("tok-b2").await.unwrap();

        // Erase Alice — MUST delete ONLY Alice's orphaned steering row!
        let erased_alice = claims.erase_caller(alice).await.unwrap();
        assert_eq!(erased_alice, 1, "must erase only Alice's orphaned row");

        let remaining: Vec<(String,)> =
            sqlx::query_as("SELECT message FROM a2a_task_steering ORDER BY seq ASC")
                .fetch_all(&pool)
                .await
                .unwrap();

        pool.close().await;
        drop(claims);
        drop(store);
        db.drop_db().await;

        assert_eq!(
            remaining,
            vec![("BOB-PG-KEEP".to_owned(),)],
            "Bob's orphaned steering row must remain untouched after Alice's PG erasure"
        );
    }

    /// Live PG18 adversarial probe:
    /// 1. Non-tenant `PostgresTaskStore` & `PostgresPushConfigStore` fail closed.
    /// 2. Multi-page (> 500 rows) keyset pagination for ONE caller with SQL
    ///    metacharacters (`'`, `%`, `_`, `\`), identical `started_at_ms` ties
    ///    across all 3 `a2a_delegations` index paths + overlaps, and
    ///    `PostgresStepJournal::entries_of`.
    /// 3. `EXPLAIN (ANALYZE, FORMAT JSON)` on page-2 `AFTER` queries AND on
    ///    `a2a_task_steering` with a mix of 6,000 scoped + 50 legacy unscoped rows.
    /// 4. `PostgresAuditStore` + `AuditPrivacy` + sharded `#replica/*` streams
    ///    for `export_subject` and logical-base legal hold blocking `erase_caller`.
    #[cfg(all(feature = "audit", feature = "encryption", feature = "tool-loop"))]
    #[tokio::test]
    #[ignore = "requires live PostgreSQL via A2A_TEST_POSTGRES_URL"]
    async fn pg18_multipage_ties_mixed_unscoped_steering_and_sharded_audit() {
        use a2a_protocol_extensions::audit::{Actor, AuditRecord};
        use a2a_protocol_server::audit::{
            AuditLog, AuditPrivacy, HMAC_KEY_LEN, PostgresAuditStore, SEALED_PREFIX,
        };
        use a2a_protocol_server::push::PostgresPushConfigStore;
        use a2a_protocol_server::store::PostgresTaskStore;
        use a2a_protocol_server::store::encrypted::{
            AES_256_KEY_LEN, Aes256GcmCipher, ContentCipher,
        };
        use a2a_protocol_server::tool_loop::{
            CHECKPOINT_VERSION, ChatMessage, PostgresStepJournal, StepJournal,
        };
        use std::collections::HashSet;

        let db = ScratchDb::create("mp_adv").await;
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(4)
            .connect(&db.url)
            .await
            .unwrap();

        let target = r"bearer:alice's_100%\test";
        let bob = "bearer:bob-pg-adv";
        let p_target_utf8 = caller_partition("ténant-日本語", target);
        let p_target_empty = caller_partition("", target);

        // 1. Non-tenant PG stores fail closed.
        let plain_tasks = PostgresTaskStore::from_pool(pool.clone()).await.unwrap();
        let plain_cfgs = PostgresPushConfigStore::from_pool(pool.clone())
            .await
            .unwrap();
        assert_eq!(
            plain_tasks
                .erase_caller_partitions(target)
                .await
                .unwrap_err()
                .code,
            ErrorCode::UnsupportedOperation
        );
        assert_eq!(
            plain_tasks.export_caller(target).await.unwrap_err().code,
            ErrorCode::UnsupportedOperation
        );
        assert_eq!(
            plain_cfgs
                .erase_caller_partitions(target)
                .await
                .unwrap_err()
                .code,
            ErrorCode::UnsupportedOperation
        );
        assert_eq!(
            plain_cfgs.export_caller(target).await.unwrap_err().code,
            ErrorCode::UnsupportedOperation
        );

        // 2. Multi-page (> 500 rows) across ALL tenant/caller PG stores + ties!
        let tasks = Arc::new(
            TenantAwarePostgresTaskStore::from_pool(pool.clone())
                .await
                .unwrap(),
        );
        let configs = Arc::new(
            TenantAwarePostgresPushConfigStore::from_pool(pool.clone())
                .await
                .unwrap(),
        );
        let outbox = Arc::new(PostgresPushOutbox::from_pool(pool.clone()).await.unwrap());
        let delegations = Arc::new(
            PostgresDelegationJournal::from_pool(pool.clone())
                .await
                .unwrap(),
        );
        let leases = Arc::new(PostgresLeaseStore::from_pool(pool.clone()).await.unwrap());
        let step_journal = Arc::new(PostgresStepJournal::from_pool(pool.clone()).await.unwrap());
        let claims = tasks.turn_claims().expect("pg claims");

        // Trigger steering table creation.
        assert!(
            claims
                .claim(
                    &p_target_utf8,
                    "t-init",
                    "r1",
                    "tok-init",
                    Duration::from_secs(60)
                )
                .await
                .unwrap()
        );
        assert_eq!(
            claims
                .hand_steering(&p_target_utf8, "t-init", "init-msg", 4)
                .await
                .unwrap(),
            Handed::Queued
        );
        claims.release("tok-init").await.unwrap();

        let total_target: usize = 530;
        let event_json = serde_json::to_string(&status_event("t-mp")).unwrap();
        let cp_json = serde_json::json!({
            "version": CHECKPOINT_VERSION,
            "revision": 1,
            "pins": {
                "model": "gpt-test",
                "preamble": "sha256:aaa",
                "tools": "sha256:bbb",
                "modes": "sha256:ccc",
                "labels": {}
            },
            "turn": 1,
            "recovered": false,
            "messages": [ChatMessage::User("PG-STEP-PII".into())],
            "trace": [],
            "done": {},
            "receipts": [],
            "pending_approval": null,
            "answer": null
        })
        .to_string();

        // Seed 530 target rows per table + 6,000 unrelated rows in `a2a_task_steering`
        // AND 50 legacy unscoped rows (`scope IS NULL` / `scope = ''`).
        sqlx::query(
            r"INSERT INTO a2a_push_outbox
                (delivery_id, tenant, caller, task_id, config_id, event, ends_turn, bytes)
             SELECT 'dl-t-' || lpad(g::text, 4, '0'),
                    CASE WHEN g % 3 = 0 THEN 'acme'
                         WHEN g % 3 = 1 THEN $1
                         ELSE $2 END,
                    CASE WHEN g % 3 = 0 THEN $3
                         WHEN g % 3 = 1 THEN $3
                         ELSE NULL END,
                    'task-' || g, 'cfg-1', $4, FALSE, length($4)
             FROM generate_series(1, 530) g",
        )
        .bind(&p_target_utf8)
        .bind(&p_target_empty)
        .bind(target)
        .bind(&event_json)
        .execute(&pool)
        .await
        .unwrap();

        // All 530 delegations share the EXACT SAME `started_at_ms = 1000`, split
        // across `by_owner`, `by_owner_caller`, `by_tenant_caller`, AND overlapping,
        // amidst 6,000 unrelated multi-caller rows!
        sqlx::query(
            r"INSERT INTO a2a_delegations
                (id, owner, agent, tenant, started_at_ms, updated_at_ms)
             SELECT 'del-noise-' || g,
                    't' || (g % 50) || E'\x1f' || 'bearer:noise-' || g,
                    'https://child.example',
                    't' || (g % 50) || E'\x1f' || 'bearer:noise-' || g,
                    1000, 1000
             FROM generate_series(1, 6000) g",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            r"INSERT INTO a2a_delegations
                (id, owner, agent, tenant, started_at_ms, updated_at_ms)
             SELECT 'del-t-' || lpad(g::text, 4, '0'),
                    CASE WHEN g % 4 = 0 THEN $3
                         WHEN g % 4 = 1 THEN $1
                         WHEN g % 4 = 2 THEN 'sup-only'
                         ELSE $1 END,
                    'https://child.example',
                    CASE WHEN g % 4 = 0 THEN 'acme'
                         WHEN g % 4 = 1 THEN NULL
                         WHEN g % 4 = 2 THEN $2
                         ELSE $2 END,
                    1000, 1000
             FROM generate_series(1, 530) g",
        )
        .bind(&p_target_utf8)
        .bind(&p_target_empty)
        .bind(target)
        .execute(&pool)
        .await
        .unwrap();

        sqlx::query(
            r"INSERT INTO a2a_leases (tenant, task_id, ttl_ms, deadline_ms, key_version, generation)
             SELECT CASE WHEN g % 2 = 0 THEN $1 ELSE $2 END,
                    'task-' || lpad(g::text, 4, '0'), 60000, 9999999999999, 2, g
             FROM generate_series(1, 530) g",
        )
        .bind(&p_target_utf8)
        .bind(&p_target_empty)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            r"INSERT INTO a2a_lease_groups (tenant, group_id, ttl_ms, deadline_ms)
             SELECT CASE WHEN g % 2 = 0 THEN $1 ELSE $2 END,
                    'grp-' || lpad(g::text, 4, '0'), 60000, 9999999999999
             FROM generate_series(1, 530) g",
        )
        .bind(&p_target_utf8)
        .bind(&p_target_empty)
        .execute(&pool)
        .await
        .unwrap();

        sqlx::query(
            r"INSERT INTO tenant_push_configs (tenant_id, task_id, id, data)
             SELECT CASE WHEN g % 2 = 0 THEN $1 ELSE $2 END,
                    'task-' || lpad(g::text, 4, '0'), 'c1',
                    jsonb_build_object('taskId', 'task-' || lpad(g::text, 4, '0'), 'url', 'https://t.example/' || g)
             FROM generate_series(1, 530) g",
        )
        .bind(&p_target_utf8)
        .bind(&p_target_empty)
        .execute(&pool)
        .await
        .unwrap();

        sqlx::query(
            r"INSERT INTO tenant_tasks (tenant_id, id, context_id, state, data)
             SELECT CASE WHEN g % 2 = 0 THEN $1 ELSE $2 END,
                    'task-' || lpad(g::text, 4, '0'), 'ctx', 'working',
                    jsonb_build_object(
                        'id', 'task-' || lpad(g::text, 4, '0'),
                        'contextId', 'ctx',
                        'status', jsonb_build_object('state', 'TASK_STATE_WORKING')
                    )
             FROM generate_series(1, 530) g",
        )
        .bind(&p_target_utf8)
        .bind(&p_target_empty)
        .execute(&pool)
        .await
        .unwrap();

        sqlx::query(
            r"INSERT INTO a2a_task_claims (scope, task_id, owner, token, expires_at)
             SELECT CASE WHEN g % 2 = 0 THEN $1 ELSE $2 END,
                    'task-' || lpad(g::text, 4, '0'), 'r1', 'tok-t-' || g, now() + interval '1 hour'
             FROM generate_series(1, 530) g",
        )
        .bind(&p_target_utf8)
        .bind(&p_target_empty)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            r"INSERT INTO a2a_task_steering (token, scope, message)
             SELECT 'tok-t-' || g,
                    CASE WHEN g % 2 = 0 THEN $1 ELSE $2 END,
                    'steer-t-' || g
             FROM generate_series(1, 530) g",
        )
        .bind(&p_target_utf8)
        .bind(&p_target_empty)
        .execute(&pool)
        .await
        .unwrap();
        // Add 6,000 unrelated steering + claim rows + 50 legacy unscoped rows.
        sqlx::query(
            r"INSERT INTO a2a_task_claims (scope, task_id, owner, token, expires_at)
             SELECT 't' || (g % 50) || E'\x1f' || 'bearer:noise-' || g,
                    'n-' || g, 'r1', 'tok-n-' || g, now() + interval '1 hour'
             FROM generate_series(1, 6000) g",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            r"INSERT INTO a2a_task_steering (token, scope, message)
             SELECT 'tok-n-' || g,
                    't' || (g % 50) || E'\x1f' || 'bearer:noise-' || g,
                    'noise-' || g
             FROM generate_series(1, 6000) g",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            r"INSERT INTO a2a_task_steering (token, scope, message)
             SELECT 'tok-unscoped-' || g,
                    CASE WHEN g % 2 = 0 THEN NULL ELSE '' END,
                    'legacy-unscoped-' || g
             FROM generate_series(1, 50) g",
        )
        .execute(&pool)
        .await
        .unwrap();
        // 530 step journal runs for target + 2,000 noise runs.
        sqlx::query(
            "INSERT INTO a2a_run_journal (run_key, revision, body, updated_at, tenant, principal, task, completed)
             SELECT 'run-t-' || lpad(g::text, 4, '0'), 1, $1, 1000, 'acme', $2, 'task-' || g, FALSE
             FROM generate_series(1, 530) g",
        )
        .bind(&cp_json)
        .bind(target)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO a2a_run_journal (run_key, revision, body, updated_at, tenant, principal, task, completed)
             SELECT 'run-n-' || g, 1, $1, 1000, 'acme', 'bearer:noise-' || g, 'n-' || g, FALSE
             FROM generate_series(1, 2000) g",
        )
        .bind(&cp_json)
        .execute(&pool)
        .await
        .unwrap();

        for tbl in [
            "a2a_push_outbox",
            "a2a_delegations",
            "a2a_leases",
            "a2a_lease_groups",
            "a2a_task_claims",
            "a2a_task_steering",
            "tenant_push_configs",
            "tenant_tasks",
            "a2a_caller_partitions",
            "a2a_run_journal",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!("ANALYZE {tbl}")))
                .execute(&pool)
                .await
                .unwrap();
        }

        // 3. EXPLAIN on mixed scoped+unscoped `a2a_task_steering` AND page-2 `AFTER` queries!
        assert_explain_uses_index_no_seq_scan(
            &pool,
            "a2a_task_steering mixed scoped+unscoped legacy SELECT",
            r"SELECT s.seq, c.scope, c.task_id, s.message
              FROM a2a_task_steering s
              JOIN a2a_task_claims c ON c.token = s.token
              WHERE (s.scope IS NULL OR s.scope = '')
                AND strpos(c.scope, E'\x1f') > 0
                AND substr(c.scope, strpos(c.scope, E'\x1f') + 1) = $1
                AND s.seq > 0
              ORDER BY s.seq ASC LIMIT 500",
            target,
        )
        .await;
        assert_explain_uses_index_no_seq_scan(
            &pool,
            "a2a_task_steering mixed scoped+unscoped legacy DELETE",
            r"DELETE FROM a2a_task_steering
              WHERE (scope IS NULL OR scope = '')
                AND token IN (
                    SELECT token FROM a2a_task_claims
                    WHERE strpos(scope, E'\x1f') > 0
                      AND substr(scope, strpos(scope, E'\x1f') + 1) = $1
                )",
            target,
        )
        .await;
        assert_explain_uses_index_no_seq_scan(
            &pool,
            "a2a_delegations page-2 AFTER with ties",
            r"WITH by_owner AS (
                SELECT id, started_at_ms FROM a2a_delegations
                WHERE owner = $1 AND (started_at_ms, id) > (1000, 'del-t-0500')
                ORDER BY started_at_ms ASC, id ASC LIMIT 500
              ), by_owner_caller AS (
                SELECT id, started_at_ms FROM a2a_delegations
                WHERE strpos(owner, E'\x1f') > 0 AND substr(owner, strpos(owner, E'\x1f') + 1) = $1
                  AND (started_at_ms, id) > (1000, 'del-t-0500')
                ORDER BY started_at_ms ASC, id ASC LIMIT 500
              ), by_tenant_caller AS (
                SELECT id, started_at_ms FROM a2a_delegations
                WHERE tenant IS NOT NULL AND strpos(tenant, E'\x1f') > 0
                  AND substr(tenant, strpos(tenant, E'\x1f') + 1) = $1
                  AND (started_at_ms, id) > (1000, 'del-t-0500')
                ORDER BY started_at_ms ASC, id ASC LIMIT 500
              ), page_ids AS (
                SELECT id, started_at_ms FROM by_owner
                UNION SELECT id, started_at_ms FROM by_owner_caller
                UNION SELECT id, started_at_ms FROM by_tenant_caller
                ORDER BY started_at_ms ASC, id ASC LIMIT 500
              )
              SELECT d.id FROM a2a_delegations d JOIN page_ids p ON p.id = d.id ORDER BY d.started_at_ms ASC, d.id ASC",
            target,
        )
        .await;
        assert_explain_uses_index_no_seq_scan(
            &pool,
            "a2a_run_journal entries_of page-2 AFTER",
            "SELECT run_key FROM a2a_run_journal
             WHERE principal = $1 AND (NULL::TEXT IS NULL OR tenant = NULL) AND run_key > 'run-t-0500'
             ORDER BY run_key ASC LIMIT 500",
            target,
        )
        .await;

        // 4. Verify exact multi-page export across all stores (530 rows, 0 dupes, exact order).
        let controller = CallerDataController::new()
            .with_task_store(Arc::clone(&tasks) as Arc<dyn TaskStore>)
            .with_push_config_store(Arc::clone(&configs) as Arc<dyn PushConfigStore>)
            .with_push_outbox(Arc::clone(&outbox) as Arc<dyn PushOutbox>)
            .with_delegation_journal(Arc::clone(&delegations) as Arc<dyn DelegationJournal>)
            .with_step_journal(Arc::clone(&step_journal) as Arc<dyn StepJournal>)
            .with_lease_store(Arc::clone(&leases) as Arc<dyn LeaseStore>)
            .with_turn_claims(Arc::clone(&claims));

        let exported = controller.export_caller(target).await.unwrap();
        assert_eq!(exported.tasks.len(), total_target);
        assert_eq!(exported.push_configs.len(), total_target);
        assert_eq!(exported.push_outbox.len(), total_target);
        assert_eq!(exported.delegations.len(), total_target);
        assert_eq!(exported.step_runs.len(), total_target);
        assert_eq!(exported.step_entries.len(), total_target);
        assert_eq!(exported.leases.len(), total_target);
        assert_eq!(exported.lease_groups.len(), total_target);
        assert_eq!(exported.turn_claims.len(), total_target);
        assert_eq!(exported.steering_messages.len(), total_target);

        // Verify zero duplicates across multi-page boundaries!
        let del_ids: HashSet<&str> = exported.delegations.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(
            del_ids.len(),
            total_target,
            "duplicate delegation across pages"
        );
        let outbox_ids: HashSet<&str> = exported
            .push_outbox
            .iter()
            .map(|d| d.delivery_id.as_str())
            .collect();
        assert_eq!(
            outbox_ids.len(),
            total_target,
            "duplicate outbox row across pages"
        );
        let step_keys: HashSet<&str> = exported
            .step_entries
            .iter()
            .map(|s| s.summary.key.as_str())
            .collect();
        assert_eq!(
            step_keys.len(),
            total_target,
            "duplicate step run across pages"
        );

        // 5. Sharded PostgresAuditStore + AuditPrivacy export & logical-base legal hold!
        let audit_store = Arc::new(PostgresAuditStore::from_pool(pool.clone()).await.unwrap());
        let cipher: Arc<dyn ContentCipher> =
            Arc::new(Aes256GcmCipher::new("pg-sh-k1", [0x66; AES_256_KEY_LEN]).unwrap());
        let make_privacy =
            || AuditPrivacy::new(Arc::clone(&cipher), "pg-hmac", [0x99; HMAC_KEY_LEN]).unwrap();
        let r1 = Arc::new(
            AuditLog::new(Arc::clone(&audit_store) as _)
                .with_privacy(make_privacy())
                .unwrap()
                .with_replica_id("r1")
                .unwrap(),
        );
        let r2 = Arc::new(
            AuditLog::new(Arc::clone(&audit_store) as _)
                .with_privacy(make_privacy())
                .unwrap()
                .with_replica_id("r2")
                .unwrap(),
        );
        let mut a1 = AuditRecord::new("acme", "call");
        a1.actor = Some(Actor::new(target, Some("bearer".into())));
        a1.detail
            .insert("reason".into(), "TARGET-PG-SHARD-REASON".into());
        r1.append(a1).await.unwrap();

        let mut approval = AuditRecord::new("acme", "approval");
        approval.actor = Some(Actor::new(bob, Some("bearer".into())));
        approval.detail.insert("requestedBy".into(), target.into());
        approval
            .detail
            .insert("approvedBy".into(), serde_json::json!([bob, target]));
        approval
            .detail
            .insert("reason".into(), "BOB-PG-SHARD-SECRET".into());
        r2.append(approval).await.unwrap();

        let mut bob_only = AuditRecord::new("acme", "call");
        bob_only.actor = Some(Actor::new(bob, Some("bearer".into())));
        r2.append(bob_only).await.unwrap();

        let aud_exported = r1.export_subject(target, Some(&["acme"])).await.unwrap();
        assert_eq!(aud_exported.len(), 2);
        let aud_json = serde_json::to_string(&aud_exported).unwrap();
        assert!(aud_json.contains("TARGET-PG-SHARD-REASON"));
        assert!(!aud_json.contains(bob));
        assert!(!aud_json.contains("BOB-PG-SHARD-SECRET"));
        let app = aud_exported.iter().find(|r| r.kind == "approval").unwrap();
        assert!(
            app.actor
                .as_ref()
                .unwrap()
                .subject
                .starts_with(SEALED_PREFIX)
        );
        assert_eq!(app.detail["approvedBy"][1].as_str(), Some(target));
        assert!(
            app.detail["approvedBy"][0]
                .as_str()
                .unwrap()
                .starts_with(SEALED_PREFIX)
        );

        // Legal hold on logical base "acme" blocks erasure even when audit_chain = "ops".
        r1.place_hold("acme", "pg sharded hold", "counsel")
            .await
            .unwrap();
        let held_controller = CallerDataController::new()
            .with_task_store(Arc::clone(&tasks) as Arc<dyn TaskStore>)
            .with_audit(Arc::clone(&r1));
        assert_eq!(
            held_controller
                .erase_caller(target, "dpo", "ops")
                .await
                .unwrap_err()
                .code,
            ErrorCode::InvalidParams
        );
        assert_eq!(
            tasks.export_caller(target).await.unwrap().len(),
            total_target
        );

        // Release hold and erase all 530 rows per store cleanly.
        r1.release_hold("acme", "counsel").await.unwrap();
        let report = controller.erase_caller(target, "dpo", "ops").await.unwrap();
        assert_eq!(report.tasks.rows, total_target as u64);
        assert_eq!(report.push_configs.rows, total_target as u64);
        assert_eq!(report.push_configs.partitions, 2);
        assert_eq!(report.outbox_rows, total_target as u64);
        assert_eq!(report.delegation_rows, total_target as u64);
        assert_eq!(report.step_journal_rows, total_target as u64);
        assert_eq!(report.lease_rows, (total_target * 2) as u64);
        assert_eq!(report.claim_and_steering_rows, (total_target * 2) as u64);

        drop(held_controller);
        drop(controller);
        drop(r2);
        drop(r1);
        drop(audit_store);
        drop(claims);
        drop(step_journal);
        drop(leases);
        drop(delegations);
        drop(outbox);
        drop(configs);
        drop(tasks);
        drop(plain_cfgs);
        drop(plain_tasks);
        pool.close().await;
        db.drop_db().await;
    }
}
