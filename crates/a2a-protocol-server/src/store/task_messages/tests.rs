// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Normalized SQL history tests: exact `HistoryLimit` parity,
//! pre-Migration-12 lazy migration, terminal/fence rollback, cross-tenant
//! isolation, orphan cleanup, and flat O(1) 1,400-post continuation latency.

use super::*;
use crate::store::{
    ClaimLost, HistoryLimit, TaskRepository, TaskStore, TenantContext, TerminalStateConflict,
};
use a2a_protocol_types::params::ListTasksParams;
use a2a_protocol_types::task::{Task, TaskId, TaskState, TaskStatus};

fn msg(id: &str, len: usize) -> Message {
    Message::user_text(id, "a".repeat(len))
}

fn ids(task: &Task) -> Vec<String> {
    task.history
        .iter()
        .flatten()
        .map(|m| m.id.0.clone())
        .collect()
}

async fn stored_ids(store: &dyn TaskStore, id: &str) -> Vec<String> {
    ids(&store.get(&TaskId::new(id)).await.unwrap().unwrap())
}

fn working_task(id: &str) -> Task {
    Task::new(id, "ctx-1", TaskStatus::new(TaskState::Working))
}

#[test]
fn prepare_append_matches_history_limit_no_gap_rule() {
    let incoming = vec![msg("m0", 10), msg("big", 500), msg("m2", 10)];
    let newest_len = serde_json::to_string(&incoming[2]).unwrap().len();
    let oldest_len = serde_json::to_string(&incoming[0]).unwrap().len();
    let limit = HistoryLimit::new(10, newest_len + oldest_len + 10);

    let prepared = prepare_append(&incoming, limit).unwrap();
    assert!(prepared.clear_existing);
    assert_eq!(prepared.messages.len(), 1);
    let kept: Message = serde_json::from_str(&prepared.messages[0].json).unwrap();
    assert_eq!(kept.id.0, "m2");
}

#[test]
fn prepare_append_zero_max_messages_clears_existing() {
    let incoming = vec![msg("m0", 10)];
    let prepared = prepare_append(&incoming, HistoryLimit::new(0, usize::MAX)).unwrap();
    assert!(prepared.clear_existing);
    assert!(prepared.messages.is_empty());
}

#[test]
fn task_envelope_serializes_generation_as_canonical_protojson_string() {
    for gen_val in [0_i64, -1, 42, i64::MIN, i64::MAX] {
        let mut task = working_task("t-gen");
        task.generation = Some(gen_val);
        let expected = serde_json::Value::String(gen_val.to_string());
        #[cfg(feature = "sqlite")]
        {
            let (raw, _) = serialize_task_for_save_string(&task).unwrap();
            let val: serde_json::Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(
                val["generation"], expected,
                "SQLite save TaskEnvelope must serialize generation as ProtoJSON string: {val}"
            );
            let roundtrip: Task = serde_json::from_str(&raw).unwrap();
            assert_eq!(roundtrip.generation, Some(gen_val));

            let raw_append = serialize_task_for_append_string(&task).unwrap();
            let val_append: serde_json::Value = serde_json::from_str(&raw_append).unwrap();
            assert_eq!(val_append["generation"], expected);
        }
        #[cfg(feature = "postgres")]
        {
            let (val, _) = serialize_task_for_save_value(&task).unwrap();
            assert_eq!(
                val["generation"], expected,
                "Postgres save TaskEnvelope must serialize generation as ProtoJSON string: {val}"
            );
            let roundtrip: Task = serde_json::from_value(val).unwrap();
            assert_eq!(roundtrip.generation, Some(gen_val));

            let val_append = serialize_task_for_append_value(&task).unwrap();
            assert_eq!(val_append["generation"], expected);
        }
    }
}

/// Shared behavioral suite verifying exact `HistoryLimit::trim` parity,
/// `list(history_length)`, terminal refusal rollback, and fence rollback.
async fn verify_history_contract(store: &dyn TaskStore, prefix: &str) {
    verify_byte_bounds(store, prefix).await;
    verify_no_gap_and_zero_cap(store, prefix).await;
    verify_refusal_rollback(store, prefix).await;
}

async fn verify_byte_bounds(store: &dyn TaskStore, prefix: &str) {
    // 1. Exact byte bound: 3 * each keeps all 3; 3 * each - 1 drops oldest.
    let id = format!("{prefix}-bytes");
    let m0 = msg("m0", 80);
    let m1 = msg("m1", 80);
    let m2 = msg("m2", 80);
    let each = serde_json::to_string(&m0).unwrap().len();
    let mut t = working_task(&id);
    t.history = Some(vec![m0.clone(), m1.clone()]);
    store.save(&t).await.unwrap();

    store
        .save_appending_history(
            &t,
            std::slice::from_ref(&m2),
            HistoryLimit::new(10, 3 * each),
        )
        .await
        .unwrap();
    assert_eq!(stored_ids(store, &id).await, ["m0", "m1", "m2"]);

    // Tighter byte bound on empty append still trims oldest.
    store
        .save_appending_history(&t, &[], HistoryLimit::new(10, 3 * each - 1))
        .await
        .unwrap();
    assert_eq!(stored_ids(store, &id).await, ["m1", "m2"]);

    // 2. Newest message larger than max_bytes is kept alone.
    let huge = msg("huge", 4000);
    store
        .save_appending_history(&t, &[huge], HistoryLimit::new(10, 100))
        .await
        .unwrap();
    assert_eq!(stored_ids(store, &id).await, ["huge"]);
}

async fn verify_no_gap_and_zero_cap(store: &dyn TaskStore, prefix: &str) {
    // 3. No-gap invariant across stored + incoming batches.
    let gap_id = format!("{prefix}-gap");
    let mut gt = working_task(&gap_id);
    let small_old = msg("small-old", 10);
    let big = msg("big", 500);
    let small_new = msg("small-new", 10);
    let budget = serde_json::to_string(&small_old).unwrap().len()
        + serde_json::to_string(&small_new).unwrap().len()
        + 10;
    gt.history = Some(vec![small_old]);
    store.save(&gt).await.unwrap();
    store
        .save_appending_history(&gt, &[big, small_new], HistoryLimit::new(10, budget))
        .await
        .unwrap();
    assert_eq!(stored_ids(store, &gap_id).await, ["small-new"]);

    // 4. max_messages == 0 clears history completely.
    store
        .save_appending_history(&gt, &[msg("drop", 10)], HistoryLimit::new(0, usize::MAX))
        .await
        .unwrap();
    assert_eq!(stored_ids(store, &gap_id).await, Vec::<String>::new());
}

async fn verify_refusal_rollback(store: &dyn TaskStore, prefix: &str) {
    // 5. list() respects history_length == Some(0) and Some(2).
    let list_id = format!("{prefix}-list");
    let mut lt = working_task(&list_id);
    lt.history = Some(vec![msg("l0", 10), msg("l1", 10), msg("l2", 10)]);
    store.save(&lt).await.unwrap();

    let mut params0 = ListTasksParams::default();
    params0.history_length = Some(0);
    let page0 = store.list(&params0).await.unwrap();
    let found0 = page0.tasks.iter().find(|x| x.id.0 == list_id).unwrap();
    assert_eq!(found0.history, None);

    let mut params2 = ListTasksParams::default();
    params2.history_length = Some(2);
    let page2 = store.list(&params2).await.unwrap();
    let found2 = page2.tasks.iter().find(|x| x.id.0 == list_id).unwrap();
    assert_eq!(ids(found2), ["l1", "l2"]);

    // 6. Terminal-state refusal leaves normalized history untouched.
    let term_id = format!("{prefix}-term");
    let mut done = Task::new(
        term_id.as_str(),
        "ctx-1",
        TaskStatus::new(TaskState::Completed),
    );
    done.history = Some(vec![msg("t0", 10)]);
    store.save(&done).await.unwrap();
    let attempt = working_task(&term_id);
    let err = store
        .save_appending_history(
            &attempt,
            &[msg("t1", 10)],
            HistoryLimit::new(10, usize::MAX),
        )
        .await
        .expect_err("terminal task must refuse append");
    assert!(TerminalStateConflict::from_error(&err).is_some(), "{err:?}");
    assert_eq!(stored_ids(store, &term_id).await, ["t0"]);

    // 7. Lost turn-claim fence leaves normalized history untouched.
    let fenced_id = format!("{prefix}-fence");
    let mut ft = working_task(&fenced_id);
    ft.history = Some(vec![msg("f0", 10)]);
    store.save(&ft).await.unwrap();
    let partition = TenantContext::partition();
    let err = TenantContext::scope_partition(
        &partition,
        "expired-token",
        store.save_appending_history(&ft, &[msg("f1", 10)], HistoryLimit::new(10, usize::MAX)),
    )
    .await
    .expect_err("stale fence must refuse append");
    assert!(ClaimLost::from_error(&err).is_some(), "{err:?}");
    assert_eq!(stored_ids(store, &fenced_id).await, ["f0"]);
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_plain_and_tenant_satisfy_normalized_history_contract() {
    let plain = crate::store::SqliteTaskStore::new("sqlite::memory:")
        .await
        .unwrap();
    verify_history_contract(&plain, "plain").await;

    let tenant = crate::store::SqliteTaskStore::new("sqlite::memory:")
        .await
        .unwrap();
    TenantContext::scope("acme", verify_history_contract(&tenant, "tenant")).await;
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_legacy_embedded_history_reads_and_migrates_lazily() {
    use sqlx::sqlite::SqlitePoolOptions;

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    let store = crate::store::SqliteTaskStore::from_pool(pool.clone())
        .await
        .unwrap();

    // Seed a pre-Migration-12 row with embedded `history` in `tasks.data`.
    let mut legacy = working_task("legacy-1");
    legacy.history = Some(vec![msg("old1", 10), msg("old2", 10), msg("old3", 10)]);
    let raw_json = serde_json::to_string(&legacy).unwrap();
    sqlx::query(
        "INSERT INTO tenant_tasks (tenant_id, id, context_id, state, data) VALUES ('', ?1, ?2, ?3, ?4)",
    )
        .bind("legacy-1")
        .bind("ctx-1")
        .bind("working")
        .bind(&raw_json)
        .execute(&pool)
        .await
        .unwrap();

    // Reads preserve legacy embedded history transparently.
    let read = store.get(&TaskId::new("legacy-1")).await.unwrap().unwrap();
    assert_eq!(ids(&read), ["old1", "old2", "old3"]);

    // First `save_appending_history` migrates legacy messages, trims, and strips `tasks.data`.
    let next = working_task("legacy-1");
    store
        .save_appending_history(&next, &[msg("new4", 10)], HistoryLimit::new(3, usize::MAX))
        .await
        .unwrap();
    let after = store.get(&TaskId::new("legacy-1")).await.unwrap().unwrap();
    assert_eq!(ids(&after), ["old2", "old3", "new4"]);

    let (embedded_len,): (i64,) = sqlx::query_as(
        "SELECT COALESCE(json_array_length(data, '$.history'), 0) FROM tenant_tasks WHERE tenant_id = '' AND id = 'legacy-1'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        embedded_len, 0,
        "tenant_tasks.data must no longer carry legacy history"
    );

    let (row_count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM a2a_tenant_task_messages WHERE tenant_id = '' AND task_id = 'legacy-1'",
    )
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row_count, 3);
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_tenant_history_is_strictly_isolated_across_tenants() {
    let store = crate::store::SqliteTaskStore::new("sqlite::memory:")
        .await
        .unwrap();
    let id = TaskId::new("same-task-id");

    TenantContext::scope("tenant-a", async {
        let mut t = working_task("same-task-id");
        t.history = Some(vec![msg("a-1", 10)]);
        store.save(&t).await.unwrap();
        store
            .save_appending_history(&t, &[msg("a-2", 10)], HistoryLimit::new(10, usize::MAX))
            .await
            .unwrap();
    })
    .await;

    TenantContext::scope("tenant-b", async {
        let mut t = working_task("same-task-id");
        t.history = Some(vec![msg("b-1", 10)]);
        store.save(&t).await.unwrap();
        let read = store.get(&id).await.unwrap().unwrap();
        assert_eq!(ids(&read), ["b-1"]);
        store.delete(&id).await.unwrap();
    })
    .await;

    TenantContext::scope("tenant-a", async {
        let read = store.get(&id).await.unwrap().unwrap();
        assert_eq!(ids(&read), ["a-1", "a-2"]);
    })
    .await;
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_orphan_messages_are_reclaimed_when_foreign_keys_off() {
    use crate::store::RetentionPolicy;
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
    use std::str::FromStr;

    let opts = SqliteConnectOptions::from_str("sqlite::memory:")
        .unwrap()
        .pragma("foreign_keys", "OFF")
        .create_if_missing(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .unwrap();
    let store = crate::store::SqliteTaskStore::from_pool(pool.clone())
        .await
        .unwrap();

    sqlx::query(
        "INSERT INTO a2a_tenant_task_messages (tenant_id, task_id, seq, byte_len, cum_bytes, message_json) \
         VALUES ('', 'ghost', 1, 2, 2, '{}')",
    )
    .execute(&pool)
    .await
    .unwrap();

    let report = store
        .purge_expired(&RetentionPolicy::new(std::time::Duration::from_secs(3600)))
        .await
        .unwrap();
    assert_eq!(report.orphan_rows_deleted, 1);
    let (left,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM a2a_tenant_task_messages")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_1400_post_continuation_stays_flat_and_compact() {
    use sqlx::sqlite::SqlitePoolOptions;

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    let store = crate::store::SqliteTaskStore::from_pool(pool.clone())
        .await
        .unwrap();

    let limit = crate::store::task_store::TASK_HISTORY_LIMIT;
    let task = working_task("aged-channel");
    let mut times_us = Vec::with_capacity(1400);

    for i in 0..1400usize {
        let m = msg(&format!("m{i:04}"), 1024);
        let start = std::time::Instant::now();
        store
            .save_appending_history(&task, &[m], limit)
            .await
            .unwrap();
        times_us.push(start.elapsed().as_micros());
    }

    let read = store.get(&task.id).await.unwrap().unwrap();
    let got_ids = ids(&read);
    assert_eq!(got_ids.len(), 1024);
    assert_eq!(got_ids.first().map(String::as_str), Some("m0376"));
    assert_eq!(got_ids.last().map(String::as_str), Some("m1399"));

    let (blob_len,): (i64,) = sqlx::query_as(
        "SELECT length(data) FROM tenant_tasks WHERE tenant_id = '' AND id = 'aged-channel'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        blob_len < 512,
        "tasks.data must stay compact (O(1)), got {blob_len} bytes"
    );

    let median = |slice: &[u128]| {
        let mut v = slice.to_vec();
        v.sort_unstable();
        v[v.len() / 2]
    };
    let early = median(&times_us[10..110]);
    let mid = median(&times_us[250..350]);
    let late = median(&times_us[1300..1400]);
    eprintln!(
        "F-014 SQLite 1400-post median latency: early(10..110)={early}us mid(250..350)={mid}us late(1300..1400)={late}us blob={blob_len}B"
    );
    assert!(
        late < 2_000,
        "post 1300..1400 median {late}us exceeded 2ms O(1) bound"
    );
}

#[cfg(feature = "postgres")]
async fn verify_pg_legacy_and_aged(pool: &sqlx::PgPool, plain: &crate::store::PostgresTaskStore) {
    let mut legacy = working_task("pg-legacy");
    legacy.history = Some(vec![msg("p1", 10), msg("p2", 10), msg("p3", 10)]);
    let raw = serde_json::to_value(&legacy).unwrap();
    sqlx::query(
        "INSERT INTO tenant_tasks (tenant_id, id, context_id, state, data) \
         VALUES ('', $1, $2, $3, $4)",
    )
    .bind("pg-legacy")
    .bind("ctx-1")
    .bind("working")
    .bind(&raw)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        ids(&plain.get(&TaskId::new("pg-legacy")).await.unwrap().unwrap()),
        ["p1", "p2", "p3"]
    );
    plain
        .save_appending_history(
            &working_task("pg-legacy"),
            &[msg("p4", 10)],
            HistoryLimit::new(3, usize::MAX),
        )
        .await
        .unwrap();
    assert_eq!(
        ids(&plain.get(&TaskId::new("pg-legacy")).await.unwrap().unwrap()),
        ["p2", "p3", "p4"]
    );
    let (embedded_len,): (i32,) = sqlx::query_as(
        "SELECT COALESCE(jsonb_array_length(data->'history'), 0) \
         FROM tenant_tasks WHERE tenant_id = '' AND id = 'pg-legacy'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(embedded_len, 0);

    let aged = working_task("pg-aged");
    let limit = crate::store::task_store::TASK_HISTORY_LIMIT;
    for i in 0..300usize {
        plain
            .save_appending_history(&aged, &[msg(&format!("pm{i:04}"), 1024)], limit)
            .await
            .unwrap();
    }
    let read = plain.get(&aged.id).await.unwrap().unwrap();
    assert_eq!(ids(&read).len(), 300);
    let (blob_len,): (i32,) = sqlx::query_as(
        "SELECT octet_length(data::text) FROM tenant_tasks WHERE tenant_id = '' AND id = 'pg-aged'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(
        blob_len < 512,
        "PG tasks.data must stay O(1), got {blob_len}B"
    );
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_plain_and_tenant_normalized_history_and_legacy_migration() {
    let admin_url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let (base, _) = admin_url.rsplit_once('/').expect("db path");
    let name = format!("a2a_test_msg_{}", uuid::Uuid::new_v4().simple());
    let admin = sqlx::PgPool::connect(&admin_url).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
        .execute(&admin)
        .await
        .unwrap();
    let url = format!("{base}/{name}");

    let pool = crate::store::PostgresTaskStore::pool_options()
        .max_connections(4)
        .connect(&url)
        .await
        .unwrap();
    let plain = crate::store::PostgresTaskStore::from_pool(pool.clone())
        .await
        .unwrap();
    verify_history_contract(&plain, "pg-plain").await;
    verify_pg_legacy_and_aged(&pool, &plain).await;

    let tenant = crate::store::PostgresTaskStore::from_pool(pool.clone())
        .await
        .unwrap();
    TenantContext::scope("acme", verify_history_contract(&tenant, "pg-tenant")).await;

    pool.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"
    )))
    .execute(&admin)
    .await
    .unwrap();
}
