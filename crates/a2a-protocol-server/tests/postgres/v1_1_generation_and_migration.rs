// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Live PostgreSQL integration tests for A2A v1.1:
//! - Migration 16 rolling upgrade from v15 inside an isolated non-`public`
//!   schema (`search_path`), verifying `generation` backfill from JSON and
//!   `idx_tenant_tasks_created_at` creation with zero `'public.'` references;
//! - 16-way concurrent `if_generation_match` optimistic concurrency race
//!   (strictly 1 winner, 15 `TaskGenerationMismatch` rejections);
//! - Coherent `Task.timeline`, immutable `Task.created_at`, monotonic
//!   `Task.updated_at`, and `ListTasks` `created_at DESC` cursor pagination
//!   stability under concurrent task updates.

use std::collections::HashMap;
use std::str::FromStr as _;
use std::sync::Arc;

use a2a_protocol_server::error::ServerError;
use a2a_protocol_server::store::{
    BUILTIN_PG_MIGRATIONS, PgMigrationRunner, PostgresTaskStore, TaskRepository, TaskStore,
};
use a2a_protocol_server::{EventEmitter, RequestHandlerBuilder, agent_executor};
use a2a_protocol_types::error::ErrorCode;
use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
use a2a_protocol_types::message::{Message, MessageRole, Part};
use a2a_protocol_types::params::{ListTasksParams, MessageSendParams, SendMessageConfiguration};
use a2a_protocol_types::responses::SendMessageResponse;
use a2a_protocol_types::task::{
    ContextId, Task, TaskId, TaskState, TaskStatus, TimelineEntryContent,
};
use a2a_protocol_types::{A2A_VERSION_HEADER, ProtocolVersion};
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};

const URL_ENV: &str = "A2A_TEST_POSTGRES_URL";

fn v11_headers() -> HashMap<String, String> {
    HashMap::from([(
        A2A_VERSION_HEADER.to_owned(),
        ProtocolVersion::V1_1.as_str().to_owned(),
    )])
}

fn v10_headers() -> HashMap<String, String> {
    HashMap::from([(
        A2A_VERSION_HEADER.to_owned(),
        ProtocolVersion::V1_0.as_str().to_owned(),
    )])
}

async fn emit_status_msg(
    ctx: &a2a_protocol_server::RequestContext,
    queue: &dyn a2a_protocol_server::streaming::EventQueueWriter,
    state: TaskState,
    text: &str,
) -> a2a_protocol_types::error::A2aResult<()> {
    let mut msg = Message::agent_text(uuid::Uuid::new_v4().to_string(), text);
    msg.task_id = Some(ctx.task_id.clone());
    msg.context_id = Some(ctx.context_id.clone());
    queue
        .write(StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
            ctx.task_id.clone(),
            ctx.context_id.clone(),
            TaskStatus::new(state).with_message(msg),
        )))
        .await
}

async fn create_isolated_schema(prefix: &str) -> (PgPool, PgPool, String) {
    let url = std::env::var(URL_ENV).expect("A2A_TEST_POSTGRES_URL must be set");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let schema = format!("{prefix}_{}_{nanos}", std::process::id());
    let admin = PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("connect admin");
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA \"{schema}\"")))
        .execute(&admin)
        .await
        .expect("create isolated schema");
    // Deliberately exclude `public` from `search_path` so any hardcoded
    // `'public.'` reference in Migration 16 or store queries fails immediately.
    let options = PgConnectOptions::from_str(&url)
        .expect("parse pg url")
        .options([("search_path", schema.as_str())]);
    let pool = PgPoolOptions::new()
        .max_connections(16)
        .connect_with(options)
        .await
        .expect("connect isolated schema pool");
    (admin, pool, schema)
}

async fn drop_isolated_schema(admin: PgPool, pool: PgPool, schema: &str) {
    pool.close().await;
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"
    )))
    .execute(&admin)
    .await;
    admin.close().await;
}

struct ParkThenCompleteExecutor;
agent_executor!(ParkThenCompleteExecutor, |ctx, queue| async {
    let emitter = EventEmitter::new(ctx, queue);
    if ctx.stored_task.is_none() {
        emitter.status(TaskState::Working).await?;
        emitter
            .artifact("pg-art", vec![Part::text("v1")], Some(false), Some(false))
            .await?;
        emit_status_msg(ctx, queue, TaskState::InputRequired, "need answer").await?;
    } else {
        emitter.status(TaskState::Working).await?;
        emitter
            .artifact("pg-art", vec![Part::text("v2")], Some(true), Some(true))
            .await?;
        emit_status_msg(ctx, queue, TaskState::Completed, "pg done").await?;
    }
    Ok(())
});

#[tokio::test]
#[ignore = "requires a live PostgreSQL server (set A2A_TEST_POSTGRES_URL)"]
async fn postgres_migration_16_non_public_schema_rolling_upgrade_and_backfill() {
    let (admin, pool, schema) = create_isolated_schema("a2a_v11_mig16").await;

    // 1. Seed a genuine pre-Migration-16 (v15) schema inside the non-`public` schema.
    let through_v15 =
        PgMigrationRunner::with_migrations(pool.clone(), &BUILTIN_PG_MIGRATIONS[..15]);
    let applied_v15 = through_v15.run_pending().await.expect("apply v1..=v15");
    assert_eq!(applied_v15, (1..=15).collect::<Vec<u32>>());

    // 2. Seed pre-Migration-16 rows in `a2a_tenant_tasks` with embedded JSON generation.
    let legacy_zero = Task::new(
        TaskId::new("pg-legacy-0"),
        ContextId::new("ctx-pg-mig"),
        TaskStatus::new(TaskState::Working),
    )
    .with_created_at("2026-01-01T00:00:01Z");
    let legacy_five = Task::new(
        TaskId::new("pg-legacy-5"),
        ContextId::new("ctx-pg-mig"),
        TaskStatus::new(TaskState::Completed),
    )
    .with_generation(5)
    .with_created_at("2026-01-01T00:00:02Z");

    for task in [&legacy_zero, &legacy_five] {
        let json = serde_json::to_value(task).unwrap();
        sqlx::query(
            "INSERT INTO tenant_tasks (tenant_id, id, context_id, state, data, created_at, updated_at)
             VALUES ('', $1, $2, $3, $4, $5::timestamptz, $5::timestamptz)",
        )
        .bind(&task.id.0)
        .bind(&task.context_id.0)
        .bind(task.status.state.to_string())
        .bind(&json)
        .bind(task.created_at.as_deref().unwrap())
        .execute(&pool)
        .await
        .expect("insert v15 row");
    }

    // 3. Upgrade v15 -> v16 inside the isolated schema (zero `public` in search_path).
    let runner = PgMigrationRunner::new(pool.clone());
    let upgraded = runner.run_pending().await.expect("upgrade v15 -> v16");
    assert_eq!(upgraded, vec![16]);
    assert!(
        runner.run_pending().await.expect("idempotent").is_empty(),
        "re-running migrations after v16 must be a no-op"
    );

    // 4. Verify `generation` backfilled accurately from JSON and index created in isolated schema.
    let gen0: i64 = sqlx::query_scalar(
        "SELECT generation FROM tenant_tasks WHERE tenant_id = '' AND id = 'pg-legacy-0'",
    )
    .fetch_one(&pool)
    .await
    .expect("gen0");
    let gen5: i64 = sqlx::query_scalar(
        "SELECT generation FROM tenant_tasks WHERE tenant_id = '' AND id = 'pg-legacy-5'",
    )
    .fetch_one(&pool)
    .await
    .expect("gen5");
    assert_eq!(gen0, 0);
    assert_eq!(gen5, 5);

    let has_idx: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pg_indexes WHERE schemaname = $1 AND indexname = 'idx_tenant_tasks_created_at'",
    )
    .bind(&schema)
    .fetch_one(&pool)
    .await
    .expect("pg_indexes query");
    assert_eq!(
        has_idx, 1,
        "idx_tenant_tasks_created_at must exist in isolated schema {schema}"
    );

    // 5. Verify PostgresTaskStore reads upgraded rows cleanly.
    let store = PostgresTaskStore::from_pool(pool.clone())
        .await
        .expect("PostgresTaskStore from upgraded isolated pool");
    let loaded = store
        .get(&TaskId::new("pg-legacy-5"))
        .await
        .expect("get pg-legacy-5")
        .expect("exists");
    assert_eq!(loaded.generation_value(), 5);
    assert_eq!(loaded.created_at.as_deref(), Some("2026-01-01T00:00:02Z"));

    drop_isolated_schema(admin, pool, &schema).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires a live PostgreSQL server (set A2A_TEST_POSTGRES_URL)"]
async fn postgres_concurrent_if_generation_match_race_timeline_and_created_at_pagination() {
    let (admin, pool, schema) = create_isolated_schema("a2a_v11_race").await;

    let store: Arc<dyn TaskStore> = Arc::new(
        PostgresTaskStore::from_pool(pool.clone())
            .await
            .expect("PostgresTaskStore"),
    );
    let handler = Arc::new(
        RequestHandlerBuilder::new(ParkThenCompleteExecutor)
            .with_task_store_arc(Arc::clone(&store))
            .without_agent_card()
            .build()
            .unwrap(),
    );

    // Turn 1: new task ignores `if_generation_match`.
    let mut create_params = MessageSendParams::new(Message::user_text("pg-m1", "start pg"));
    create_params.configuration =
        Some(SendMessageConfiguration::new().with_if_generation_match(42));
    let created = match handler
        .on_send_message(create_params, false, Some(&v11_headers()))
        .await
        .expect("create task")
    {
        a2a_protocol_server::handler::SendMessageResult::Response(SendMessageResponse::Task(t)) => {
            t
        }
        other => panic!("expected Task, got {other:?}"),
    };
    assert_eq!(created.status.state, TaskState::InputRequired);
    let created_at = created.created_at.clone().expect("created_at");
    let updated_1 = created.updated_at.clone().expect("updated_at");
    let expected_generation = created.generation_value();
    assert!(expected_generation >= 4);

    // 16 concurrent continuations racing on `expected_generation` against live PostgreSQL 18.
    let barrier = Arc::new(tokio::sync::Barrier::new(16));
    let mut handles = Vec::with_capacity(16);
    for idx in 0..16_usize {
        let handler = Arc::clone(&handler);
        let barrier = Arc::clone(&barrier);
        let task_id = created.id.clone();
        let context_id = created.context_id.clone();
        handles.push(tokio::spawn(async move {
            barrier.wait().await;
            let mut msg = Message::user_text(format!("pg-race-{idx}"), format!("cont-{idx}"));
            msg.task_id = Some(task_id);
            msg.context_id = Some(context_id);
            let mut params = MessageSendParams::new(msg);
            params.configuration =
                Some(SendMessageConfiguration::new().with_if_generation_match(expected_generation));
            handler
                .on_send_message(params, false, Some(&v11_headers()))
                .await
        }));
    }

    let mut wins = 0_usize;
    let mut mismatches = 0_usize;
    let mut other = Vec::new();
    for handle in handles {
        match handle.await.expect("join") {
            Ok(_) => wins += 1,
            Err(ServerError::Protocol(err)) if err.code == ErrorCode::TaskGenerationMismatch => {
                mismatches += 1;
            }
            Err(e) => other.push(format!("{e:?}")),
        }
    }
    assert_eq!(
        wins, 1,
        "strictly 1 writer may win per generation on Postgres (mismatches={mismatches}, other={other:?})"
    );
    assert_eq!(
        mismatches, 15,
        "all 15 losers must get TaskGenerationMismatch on Postgres (other={other:?})"
    );

    // Verify stored Task coherence on Postgres: immutable `created_at`, monotonic `updated_at`,
    // coherent `timeline`, and artifact span.
    let final_task = store
        .get(&created.id)
        .await
        .expect("get final")
        .expect("exists");
    assert_eq!(final_task.status.state, TaskState::Completed);
    assert_eq!(final_task.created_at.as_deref(), Some(created_at.as_str()));
    assert!(
        final_task.updated_at.as_deref().unwrap() >= updated_1.as_str(),
        "updated_at must be monotonic non-decreasing"
    );
    let timeline = final_task.timeline.as_ref().expect("timeline");
    let mut prev_gen = 0_i64;
    for entry in timeline {
        let g = entry.generation.expect("timeline gen");
        assert!(g > prev_gen);
        prev_gen = g;
        if let Some(TimelineEntryContent::Message(m)) = entry.entry.as_ref() {
            assert_ne!(m.role, MessageRole::Agent);
        }
    }
    assert_eq!(prev_gen, final_task.generation_value());
    let art = final_task
        .artifacts
        .as_ref()
        .expect("artifacts")
        .iter()
        .find(|a| a.id.0 == "pg-art")
        .expect("pg-art");
    assert!(
        art.end_generation.unwrap() > art.start_generation.unwrap(),
        "appended artifact must advance end_generation"
    );

    // Verify `ListTasks` cursor pagination ordered by `created_at DESC` under v1.1
    // (and `updated_at DESC` under v1.0) on PostgreSQL 18.
    for i in 1..=5_u8 {
        let ts = format!("2026-04-01T00:00:0{i}.000Z");
        let mut status = TaskStatus::new(TaskState::Working);
        status.timestamp = Some(ts.clone());
        let t = Task::new(
            TaskId::new(format!("pg-page-{i}")),
            ContextId::new("ctx-pg-page"),
            status,
        )
        .with_generation(1)
        .with_created_at(ts.clone())
        .with_updated_at(ts);
        store.save(&t).await.expect("seed page task");
    }
    let mut oldest = store.get(&TaskId::new("pg-page-1")).await.unwrap().unwrap();
    let mut done_status = TaskStatus::new(TaskState::Completed);
    done_status.timestamp = Some("2026-04-01T02:00:00.000Z".to_owned());
    oldest.status = done_status;
    oldest.updated_at = Some("2026-04-01T02:00:00.000Z".to_owned());
    oldest.generation = Some(2);
    store.save(&oldest).await.expect("update oldest");

    let mut v11_ids = Vec::new();
    let mut page_token = None;
    loop {
        let mut p = ListTasksParams::new()
            .with_context_id("ctx-pg-page")
            .with_page_size(2);
        p.page_token = page_token;
        let page = handler
            .on_list_tasks(p, Some(&v11_headers()))
            .await
            .expect("v1.1 pg list");
        for t in &page.tasks {
            v11_ids.push(t.id.0.clone());
        }
        if page.next_page_token.is_empty() {
            break;
        }
        page_token = Some(page.next_page_token);
    }
    assert_eq!(
        v11_ids,
        vec![
            "pg-page-5",
            "pg-page-4",
            "pg-page-3",
            "pg-page-2",
            "pg-page-1"
        ]
    );

    let v10_page = handler
        .on_list_tasks(
            ListTasksParams::new()
                .with_context_id("ctx-pg-page")
                .with_page_size(5),
            Some(&v10_headers()),
        )
        .await
        .expect("v1.0 pg list");
    let v10_ids: Vec<&str> = v10_page.tasks.iter().map(|t| t.id.0.as_str()).collect();
    assert_eq!(
        v10_ids,
        vec![
            "pg-page-1",
            "pg-page-5",
            "pg-page-4",
            "pg-page-3",
            "pg-page-2"
        ]
    );

    drop_isolated_schema(admin, pool, &schema).await;
}

/// Executor that parks at `InputRequired` on every turn so cross-replica
/// long-poll wakeup can be verified for *non-terminal* mutations before testing
/// terminal `CancelTask` wakeup.
struct AlwaysParkExecutor;
agent_executor!(AlwaysParkExecutor, |ctx, queue| async {
    let emitter = EventEmitter::new(ctx, queue);
    emitter.status(TaskState::Working).await?;
    emit_status_msg(ctx, queue, TaskState::InputRequired, "still waiting").await?;
    Ok(())
});

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires a live PostgreSQL server (set A2A_TEST_POSTGRES_URL)"]
async fn postgres_cross_replica_long_poll_wakeup_non_terminal_and_terminal() {
    use std::time::{Duration, Instant};

    use a2a_protocol_server::handler::HandlerLimits;
    use a2a_protocol_server::store::LogListen;
    use a2a_protocol_types::params::{CancelTaskParams, TaskQueryParams};

    let (admin, pool_a, schema) = create_isolated_schema("a2a_v11_xrep").await;
    let url = std::env::var(URL_ENV).expect("A2A_TEST_POSTGRES_URL must be set");
    let opts_b = PgConnectOptions::from_str(&url)
        .expect("parse pg url")
        .options([("search_path", schema.as_str())]);
    let pool_b = PgPoolOptions::new()
        .max_connections(8)
        .connect_with(opts_b)
        .await
        .expect("connect replica b pool");

    // Two independent replicas with separate PostgresTaskStore + LogNotify instances.
    let store_a = PostgresTaskStore::from_pool(pool_a.clone())
        .await
        .expect("store a")
        .with_log_notifications(LogListen::Pool);
    let store_b = PostgresTaskStore::from_pool(pool_b.clone())
        .await
        .expect("store b")
        .with_log_notifications(LogListen::Pool);

    let limits = HandlerLimits::default().with_long_poll_timeout(Duration::from_secs(10));
    let replica_a = Arc::new(
        RequestHandlerBuilder::new(AlwaysParkExecutor)
            .with_task_store(store_a)
            .with_handler_limits(limits.clone())
            .without_agent_card()
            .build()
            .unwrap(),
    );
    let replica_b = Arc::new(
        RequestHandlerBuilder::new(AlwaysParkExecutor)
            .with_task_store(store_b)
            .with_handler_limits(limits)
            .without_agent_card()
            .build()
            .unwrap(),
    );

    // Turn 1 on Replica A -> parks in `InputRequired` at generation G1.
    let created = match replica_a
        .on_send_message(
            MessageSendParams::new(Message::user_text("xrep-m1", "turn 1")),
            false,
            Some(&v11_headers()),
        )
        .await
        .expect("turn 1 on replica A")
    {
        a2a_protocol_server::handler::SendMessageResult::Response(SendMessageResponse::Task(t)) => {
            t
        }
        other => panic!("expected Task, got {other:?}"),
    };
    let g1 = created.generation_value();
    assert_eq!(created.status.state, TaskState::InputRequired);
    assert!(g1 >= 3);

    // Hold a 10-second long-poll on Replica A, then mutate NON-TERMINALLY via Replica B!
    let ra = Arc::clone(&replica_a);
    let tid = created.id.clone();
    let start_non_term = Instant::now();
    let poll_non_term = tokio::spawn(async move {
        ra.on_get_task(
            TaskQueryParams::new(tid.0).with_current_generation(g1),
            Some(&v11_headers()),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut cont = Message::user_text("xrep-m2", "non-terminal turn 2 on replica B");
    cont.task_id = Some(created.id.clone());
    cont.context_id = Some(created.context_id.clone());
    let after_b = match replica_b
        .on_send_message(MessageSendParams::new(cont), false, Some(&v10_headers()))
        .await
        .expect("turn 2 on replica B")
    {
        a2a_protocol_server::handler::SendMessageResult::Response(SendMessageResponse::Task(t)) => {
            t
        }
        other => panic!("expected Task, got {other:?}"),
    };
    assert_eq!(after_b.status.state, TaskState::InputRequired);

    let woke_non_term = poll_non_term
        .await
        .unwrap()
        .expect("replica A long-poll must wake on non-terminal mutation from replica B");
    let elapsed_non_term = start_non_term.elapsed();
    assert!(
        woke_non_term.generation_value() > g1,
        "expected generation > {g1}, got {}",
        woke_non_term.generation_value()
    );
    assert!(
        elapsed_non_term < Duration::from_secs(4),
        "cross-replica non-terminal wakeup should happen via LISTEN/NOTIFY, not 10s timeout (elapsed={elapsed_non_term:?})"
    );

    // Now hold a second 10-second long-poll on Replica A at the latest generation
    // and trigger a terminal `CancelTask` on Replica B.
    let g2 = replica_b
        .on_get_task(
            TaskQueryParams::new(created.id.0.clone()),
            Some(&v11_headers()),
        )
        .await
        .expect("read g2")
        .generation_value();
    let ra2 = Arc::clone(&replica_a);
    let tid2 = created.id.clone();
    let start_term = Instant::now();
    let poll_term = tokio::spawn(async move {
        ra2.on_get_task(
            TaskQueryParams::new(tid2.0).with_current_generation(g2),
            Some(&v11_headers()),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let _ = replica_b
        .on_cancel_task(
            CancelTaskParams::new(created.id.0.clone()),
            Some(&v11_headers()),
        )
        .await
        .expect("cancel on replica B");

    let woke_term = poll_term
        .await
        .unwrap()
        .expect("replica A long-poll must wake on CancelTask from replica B");
    let elapsed_term = start_term.elapsed();
    assert_eq!(woke_term.status.state, TaskState::Canceled);
    assert!(woke_term.generation_value() > g2);
    assert!(
        elapsed_term < Duration::from_secs(4),
        "cross-replica terminal wakeup should happen via LISTEN/NOTIFY, not 10s timeout (elapsed={elapsed_term:?})"
    );

    drop(replica_a);
    drop(replica_b);
    pool_b.close().await;
    drop_isolated_schema(admin, pool_a, &schema).await;
}

#[cfg(feature = "encryption")]
#[tokio::test]
#[ignore = "requires a live PostgreSQL server (set A2A_TEST_POSTGRES_URL)"]
async fn postgres_encrypted_delta_save_and_timeline_fallback() {
    use a2a_protocol_server::store::ArtifactDelta;
    use a2a_protocol_server::store::encrypted::{Aes256GcmCipher, EncryptedTaskStore};
    use a2a_protocol_types::artifact::{Artifact, ArtifactId};
    use a2a_protocol_types::task::TimelineEntry;

    let (admin, pool, schema) = create_isolated_schema("a2a_v11_enc_delta").await;
    let raw_store = PostgresTaskStore::from_pool(pool.clone())
        .await
        .expect("pg store");
    let cipher = Aes256GcmCipher::new("pg-v11-key", [0x3C; 32])
        .expect("cipher")
        .into_arc();
    let store = EncryptedTaskStore::new(raw_store, cipher);

    // 1. Seed initial task at gen 1 with 1 timeline entry.
    let mut task = Task::new(
        TaskId::new("pg-enc-delta-1"),
        ContextId::new("ctx-enc-delta"),
        TaskStatus::new(TaskState::Working).at("2026-04-01T10:00:00.000Z"),
    )
    .with_generation(1)
    .with_created_at("2026-04-01T10:00:00.000Z")
    .with_updated_at("2026-04-01T10:00:00.000Z");
    task.timeline = Some(vec![TimelineEntry::message(
        Message::user_text("em1", "secret client prompt"),
        1,
        "2026-04-01T10:00:00.000Z",
    )]);
    store
        .save(&task)
        .await
        .expect("save initial encrypted task");

    // 2. Artifact push delta (gen 2) + artifact append delta (gen 3) under encryption.
    let mut art = Artifact::new(
        ArtifactId::new("enc-art"),
        vec![Part::text("secret chunk 1")],
    );
    art.start_generation = Some(2);
    art.end_generation = Some(2);
    art.role = Some(MessageRole::Agent);
    art.updated_at = Some("2026-04-01T10:00:01.000Z".to_owned());
    task.artifacts = Some(vec![art]);
    task.generation = Some(2);
    task.updated_at = Some("2026-04-01T10:00:01.000Z".to_owned());
    store
        .save_artifact_delta(&task, ArtifactDelta::Pushed { index: 0 })
        .await
        .expect("encrypted push artifact delta");

    {
        let a = &mut task.artifacts.as_mut().unwrap()[0];
        a.parts.push(Part::text("secret chunk 2"));
        a.end_generation = Some(3);
        a.updated_at = Some("2026-04-01T10:00:02.000Z".to_owned());
    }
    task.generation = Some(3);
    task.updated_at = Some("2026-04-01T10:00:02.000Z".to_owned());
    store
        .save_artifact_delta(&task, ArtifactDelta::AppendedParts { index: 0, count: 1 })
        .await
        .expect("encrypted append artifact delta");

    // 3. Status delta with +1 timeline entry (gen 4).
    let st4 = TaskStatus::new(TaskState::InputRequired)
        .with_message(Message::agent_text("em2", "secret status note"))
        .at("2026-04-01T10:00:03.000Z");
    task.status = st4.clone();
    task.generation = Some(4);
    task.updated_at = Some("2026-04-01T10:00:03.000Z".to_owned());
    task.timeline
        .as_mut()
        .unwrap()
        .push(TimelineEntry::status(st4, 4, "2026-04-01T10:00:03.000Z"));
    store
        .save_status_delta(&task)
        .await
        .expect("encrypted status delta");

    // 4. Status delta fallback when timeline length mismatches (truncated timeline).
    let st5 = TaskStatus::new(TaskState::Completed)
        .with_message(Message::agent_text("em3", "secret completion"))
        .at("2026-04-01T10:00:04.000Z");
    task.status = st5.clone();
    task.generation = Some(5);
    task.updated_at = Some("2026-04-01T10:00:04.000Z".to_owned());
    task.timeline = Some(vec![TimelineEntry::status(
        st5,
        5,
        "2026-04-01T10:00:04.000Z",
    )]);
    store
        .save_status_delta(&task)
        .await
        .expect("encrypted status delta fallback to full save");

    // Verify full decrypted round-trip AND zero plaintext in PostgreSQL JSONB.
    let loaded = store
        .get(&TaskId::new("pg-enc-delta-1"))
        .await
        .expect("get decrypted")
        .expect("exists");
    assert_eq!(loaded.generation_value(), 5);
    assert_eq!(loaded.status.state, TaskState::Completed);
    assert_eq!(
        loaded.created_at.as_deref(),
        Some("2026-04-01T10:00:00.000Z")
    );
    assert_eq!(
        loaded.updated_at.as_deref(),
        Some("2026-04-01T10:00:04.000Z")
    );
    let art = &loaded.artifacts.as_ref().unwrap()[0];
    assert_eq!(art.start_generation, Some(2));
    assert_eq!(art.end_generation, Some(3));
    assert_eq!(art.role, Some(MessageRole::Agent));
    assert_eq!(art.updated_at.as_deref(), Some("2026-04-01T10:00:02.000Z"));
    assert_eq!(art.parts.len(), 2);
    assert_eq!(loaded.timeline.as_ref().unwrap().len(), 1);
    assert_eq!(loaded.timeline.as_ref().unwrap()[0].generation, Some(5));

    let raw_json: String = sqlx::query_scalar(
        "SELECT data::text FROM tenant_tasks WHERE tenant_id = '' AND id = 'pg-enc-delta-1'",
    )
    .fetch_one(&pool)
    .await
    .expect("raw data");
    for secret in [
        "secret client prompt",
        "secret chunk 1",
        "secret chunk 2",
        "secret status note",
        "secret completion",
    ] {
        assert!(
            !raw_json.contains(secret),
            "EncryptedTaskStore<PostgresTaskStore> leaked plaintext {secret:?}"
        );
    }

    drop_isolated_schema(admin, pool, &schema).await;
}
