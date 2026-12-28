// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Store- and handler-level tests for A2A v1.1 `Task.generation` optimistic
//! concurrency (`if_generation_match`), coherent `Task.timeline` & artifact
//! generation spans, immutable `Task.created_at` pagination, SQLite Migration
//! 16 rolling upgrade, and long-poll tenant isolation + shutdown wakeups.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use a2a_protocol_server::error::ServerError;
use a2a_protocol_server::handler::HandlerLimits;
use a2a_protocol_server::store::tenant::TenantContext;
use a2a_protocol_server::store::{InMemoryTaskStore, TaskRepository, TaskStore};
use a2a_protocol_server::tenant_resolver::HeaderTenantResolver;
use a2a_protocol_server::{EventEmitter, RequestHandlerBuilder, agent_executor};
use a2a_protocol_types::error::ErrorCode;
use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
use a2a_protocol_types::message::{Message, MessageRole, Part};
use a2a_protocol_types::params::{
    ListTasksParams, MessageSendParams, SendMessageConfiguration, TaskQueryParams,
};
use a2a_protocol_types::responses::SendMessageResponse;
use a2a_protocol_types::task::{
    ContextId, Task, TaskId, TaskState, TaskStatus, TimelineEntryContent,
};
use a2a_protocol_types::{A2A_VERSION_HEADER, ProtocolVersion};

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

/// First turn parks at `InputRequired` with a single-chunk artifact and the
/// first chunk of a multi-chunk artifact; second turn appends the final chunk
/// and completes.
struct MultiTurnArtifactExecutor;
agent_executor!(MultiTurnArtifactExecutor, |ctx, queue| async {
    let emitter = EventEmitter::new(ctx, queue);
    let is_continuation = ctx.stored_task.is_some();
    if !is_continuation {
        emitter.status(TaskState::Working).await?;
        emitter
            .artifact(
                "art-single",
                vec![Part::text("chunk-0")],
                Some(false),
                Some(true),
            )
            .await?;
        emitter
            .artifact(
                "art-multi",
                vec![Part::text("part-a")],
                Some(false),
                Some(false),
            )
            .await?;
        emit_status_msg(ctx, queue, TaskState::InputRequired, "need follow-up").await?;
    } else {
        emitter.status(TaskState::Working).await?;
        emitter
            .artifact(
                "art-multi",
                vec![Part::text("part-b")],
                Some(true),
                Some(true),
            )
            .await?;
        emit_status_msg(ctx, queue, TaskState::Completed, "all done").await?;
    }
    Ok(())
});

/// First turn parks at `InputRequired`; continuation completes.
struct ParkThenCompleteExecutor;
agent_executor!(ParkThenCompleteExecutor, |ctx, queue| async {
    let emitter = EventEmitter::new(ctx, queue);
    if ctx.stored_task.is_none() {
        emitter.status(TaskState::Working).await?;
        emit_status_msg(ctx, queue, TaskState::InputRequired, "waiting for winner").await?;
    } else {
        emitter.status(TaskState::Working).await?;
        emit_status_msg(ctx, queue, TaskState::Completed, "winner finished").await?;
    }
    Ok(())
});

async fn run_concurrent_if_generation_match_race(store: Arc<dyn TaskStore>) {
    let handler = Arc::new(
        RequestHandlerBuilder::new(ParkThenCompleteExecutor)
            .with_task_store_arc(Arc::clone(&store))
            .without_agent_card()
            .build()
            .unwrap(),
    );

    // Turn 1: create task with `if_generation_match` set (MUST be ignored on new task).
    let mut create_params = MessageSendParams::new(Message::user_text("m-init", "start"));
    create_params.configuration =
        Some(SendMessageConfiguration::new().with_if_generation_match(999));
    let created = match handler
        .on_send_message(create_params, false, Some(&v11_headers()))
        .await
        .expect("new task ignores if_generation_match")
    {
        a2a_protocol_server::handler::SendMessageResult::Response(SendMessageResponse::Task(t)) => {
            t
        }
        other => panic!("expected Task response, got {other:?}"),
    };
    assert_eq!(created.status.state, TaskState::InputRequired);
    let expected_generation = created.generation_value();
    assert!(
        expected_generation >= 3,
        "expected >= 3 mutations (create + working + input_required), got {expected_generation}"
    );

    // Spawn 16 concurrent continuations all targeting the same `(task_id, expected_generation)`.
    let barrier = Arc::new(tokio::sync::Barrier::new(16));
    let mut handles = Vec::with_capacity(16);
    for idx in 0..16_usize {
        let handler = Arc::clone(&handler);
        let barrier = Arc::clone(&barrier);
        let task_id = created.id.clone();
        let context_id = created.context_id.clone();
        handles.push(tokio::spawn(async move {
            barrier.wait().await;
            let mut msg = Message::user_text(format!("m-race-{idx}"), format!("cont-{idx}"));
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
    let mut other_errors = Vec::new();
    for handle in handles {
        match handle.await.expect("join") {
            Ok(_) => wins += 1,
            Err(ServerError::Protocol(err)) if err.code == ErrorCode::TaskGenerationMismatch => {
                mismatches += 1;
            }
            Err(err) => other_errors.push(format!("{err:?}")),
        }
    }

    assert_eq!(
        wins, 1,
        "strictly 1 writer may win per generation (mismatches={mismatches}, other={other_errors:?})"
    );
    assert_eq!(
        mismatches, 15,
        "all 15 losers must fail with TaskGenerationMismatch (other={other_errors:?})"
    );

    let final_task = store
        .get(&created.id)
        .await
        .expect("get final")
        .expect("task exists");
    assert_eq!(final_task.status.state, TaskState::Completed);
    // Expected: expected_generation + 1 (continuation user msg) + 1 (working) + 1 (completed).
    assert_eq!(final_task.generation_value(), expected_generation + 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_if_generation_match_race_in_memory() {
    let store: Arc<dyn TaskStore> = Arc::new(InMemoryTaskStore::new());
    run_concurrent_if_generation_match_race(store).await;
}

#[cfg(feature = "sqlite")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_if_generation_match_race_sqlite() {
    let path = std::env::temp_dir().join(format!(
        "a2a-v11-race-{}-{}.db",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let url = format!("sqlite://{}", path.display());
    let store: Arc<dyn TaskStore> = Arc::new(
        a2a_protocol_server::store::SqliteTaskStore::new(&url)
            .await
            .expect("sqlite store"),
    );
    run_concurrent_if_generation_match_race(store).await;
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

async fn assert_timeline_and_timestamps_coherent(store: Arc<dyn TaskStore>) {
    let handler = RequestHandlerBuilder::new(MultiTurnArtifactExecutor)
        .with_task_store_arc(Arc::clone(&store))
        .without_agent_card()
        .build()
        .unwrap();

    // Turn 1.
    let mut p1 = MessageSendParams::new(Message::user_text("m-1", "turn one"));
    p1.configuration = Some(SendMessageConfiguration::new().with_history_length(20));
    let t1 = match handler
        .on_send_message(p1, false, Some(&v11_headers()))
        .await
        .expect("turn 1")
    {
        a2a_protocol_server::handler::SendMessageResult::Response(SendMessageResponse::Task(t)) => {
            t
        }
        other => panic!("expected Task, got {other:?}"),
    };
    assert_eq!(t1.status.state, TaskState::InputRequired);
    let created_at = t1.created_at.clone().expect("created_at set on creation");
    let updated_at_1 = t1.updated_at.clone().expect("updated_at set");
    assert!(
        updated_at_1 >= created_at,
        "updated_at ({updated_at_1}) must be >= created_at ({created_at})"
    );
    let gen_1 = t1.generation_value();
    assert!(gen_1 >= 5, "expected >= 5 mutations in turn 1, got {gen_1}");

    // Turn 2 continuation with matching `if_generation_match`.
    let mut m2 = Message::user_text("m-2", "turn two");
    m2.task_id = Some(t1.id.clone());
    m2.context_id = Some(t1.context_id.clone());
    let mut p2 = MessageSendParams::new(m2);
    p2.configuration = Some(
        SendMessageConfiguration::new()
            .with_history_length(20)
            .with_if_generation_match(gen_1),
    );
    let t2 = match handler
        .on_send_message(p2, false, Some(&v11_headers()))
        .await
        .expect("turn 2")
    {
        a2a_protocol_server::handler::SendMessageResult::Response(SendMessageResponse::Task(t)) => {
            t
        }
        other => panic!("expected Task, got {other:?}"),
    };
    assert_eq!(t2.status.state, TaskState::Completed);

    // Reload from store to verify persistence coherence (including delta saves).
    let stored = store
        .get(&t1.id)
        .await
        .expect("get stored")
        .expect("stored exists");

    // 1. Immutable `created_at` and monotonic non-decreasing `updated_at`.
    assert_eq!(
        stored.created_at.as_deref(),
        Some(created_at.as_str()),
        "Task.created_at must remain immutable across continuations and updates"
    );
    let updated_at_2 = stored.updated_at.clone().expect("updated_at");
    assert!(
        updated_at_2 >= updated_at_1,
        "Task.updated_at must be monotonic non-decreasing ({updated_at_2} < {updated_at_1})"
    );
    assert!(stored.generation_value() > gen_1);

    // 2. Coherent `Task.timeline`: strictly increasing generations, timestamps
    //    present, and ZERO `ROLE_AGENT` message entries.
    let timeline = stored.timeline.as_ref().expect("timeline populated");
    assert!(
        timeline.len() >= 6,
        "expected >= 6 timeline entries across 2 turns, got {}",
        timeline.len()
    );
    let mut prev_gen = 0_i64;
    let mut user_msg_count = 0_usize;
    let mut status_count = 0_usize;
    for entry in timeline {
        let g = entry.generation.expect("timeline entry generation");
        assert!(
            g > prev_gen,
            "timeline entry generations must strictly increase ({g} <= {prev_gen})"
        );
        prev_gen = g;
        assert!(
            entry.timestamp.as_deref().is_some_and(|t| !t.is_empty()),
            "timeline entry timestamp must be set"
        );
        match entry.entry.as_ref() {
            Some(TimelineEntryContent::Message(msg)) => {
                assert_ne!(
                    msg.role,
                    MessageRole::Agent,
                    "timeline message entry must never have ROLE_AGENT"
                );
                user_msg_count += 1;
            }
            Some(TimelineEntryContent::Status(_)) => {
                status_count += 1;
            }
            other => panic!("unexpected timeline entry: {other:?}"),
        }
    }
    assert_eq!(user_msg_count, 2, "both user messages must be in timeline");
    assert!(status_count >= 4, "status transitions must be in timeline");
    assert_eq!(
        prev_gen,
        stored.generation_value(),
        "final timeline entry generation must equal final task generation"
    );

    // 3. Last status timeline entry timestamp matches `Task.status.timestamp`.
    if let Some(TimelineEntryContent::Status(last_status)) =
        timeline.last().and_then(|e| e.entry.as_ref())
    {
        assert_eq!(last_status.timestamp, stored.status.timestamp);
        assert_eq!(
            timeline.last().and_then(|e| e.timestamp.as_deref()),
            stored.status.timestamp.as_deref()
        );
    } else {
        panic!("expected final timeline entry to be Completed TaskStatus");
    }

    // 4. Artifact `start_generation`, `end_generation`, `role`, and `updated_at`.
    let artifacts = stored.artifacts.as_ref().expect("artifacts populated");
    let single = artifacts
        .iter()
        .find(|a| a.id.0 == "art-single")
        .expect("art-single");
    assert!(single.start_generation.is_some());
    assert_eq!(
        single.start_generation, single.end_generation,
        "single-chunk artifact must have start_generation == end_generation"
    );
    assert_eq!(single.role, Some(MessageRole::Agent));
    assert!(single.updated_at.is_some());

    let multi = artifacts
        .iter()
        .find(|a| a.id.0 == "art-multi")
        .expect("art-multi");
    let multi_start = multi.start_generation.expect("multi start_generation");
    let multi_end = multi.end_generation.expect("multi end_generation");
    assert!(
        multi_end > multi_start,
        "multi-chunk appended artifact must advance end_generation ({multi_end} <= {multi_start})"
    );
    assert_eq!(multi.role, Some(MessageRole::Agent));
    assert!(multi.updated_at.is_some());
}

#[tokio::test]
async fn timeline_and_artifacts_coherence_in_memory() {
    let store: Arc<dyn TaskStore> = Arc::new(InMemoryTaskStore::new());
    assert_timeline_and_timestamps_coherent(store).await;
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn timeline_and_artifacts_coherence_sqlite_and_encrypted() {
    let path = std::env::temp_dir().join(format!(
        "a2a-v11-timeline-{}-{}.db",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let url = format!("sqlite://{}", path.display());
    let plain_store: Arc<dyn TaskStore> = Arc::new(
        a2a_protocol_server::store::SqliteTaskStore::new(&url)
            .await
            .expect("sqlite store"),
    );
    assert_timeline_and_timestamps_coherent(plain_store).await;

    #[cfg(feature = "encryption")]
    {
        let enc_path = std::env::temp_dir().join(format!(
            "a2a-v11-timeline-enc-{}-{}.db",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let enc_url = format!("sqlite://{}", enc_path.display());
        let raw_sqlite = a2a_protocol_server::store::SqliteTaskStore::new(&enc_url)
            .await
            .expect("encrypted sqlite inner");
        let cipher =
            a2a_protocol_server::store::encrypted::Aes256GcmCipher::new("v11-enc-key", [0x5A; 32])
                .expect("cipher")
                .into_arc();
        let enc_store: Arc<dyn TaskStore> = Arc::new(
            a2a_protocol_server::store::encrypted::EncryptedTaskStore::new(raw_sqlite, cipher),
        );
        assert_timeline_and_timestamps_coherent(enc_store).await;

        // Verify raw SQLite storage contains ZERO plaintext timeline/message text.
        let inspect_pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect(&enc_url)
            .await
            .expect("inspect pool");
        let raw_jsons: Vec<String> = sqlx::query_scalar("SELECT data FROM tenant_tasks")
            .fetch_all(&inspect_pool)
            .await
            .expect("read raw data");
        assert!(!raw_jsons.is_empty());
        for raw in &raw_jsons {
            assert!(
                !raw.contains("need follow-up")
                    && !raw.contains("all done")
                    && !raw.contains("turn one"),
                "EncryptedTaskStore leaked plaintext timeline/status in SQLite: {raw}"
            );
        }
        inspect_pool.close().await;
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", enc_path.display()));
        }
    }

    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_migration_16_rolling_upgrade_backfills_generation_and_created_at_index() {
    use a2a_protocol_server::store::migration::{BUILTIN_MIGRATIONS, MigrationRunner};

    let path = std::env::temp_dir().join(format!(
        "a2a-v11-mig16-{}-{}.db",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let url = format!("sqlite://{}?mode=rwc", path.display());
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("connect sqlite");

    // 1. Seed a genuine pre-Migration-16 (v15) schema.
    let through_v15 = MigrationRunner::with_migrations(pool.clone(), &BUILTIN_MIGRATIONS[..15]);
    let applied_v15 = through_v15.run_pending().await.expect("apply v1..=v15");
    assert_eq!(applied_v15, (1..=15).collect::<Vec<u32>>());

    // 2. Insert legacy v15 rows in `a2a_tenant_tasks` with embedded JSON generation (0 and 7).
    let legacy_zero = Task::new(
        TaskId::new("legacy-0"),
        ContextId::new("ctx-mig"),
        TaskStatus::new(TaskState::Working),
    )
    .with_created_at("2026-01-01T00:00:01Z");
    let legacy_seven = Task::new(
        TaskId::new("legacy-7"),
        ContextId::new("ctx-mig"),
        TaskStatus::new(TaskState::Completed),
    )
    .with_generation(7)
    .with_created_at("2026-01-01T00:00:02Z");

    for task in [&legacy_zero, &legacy_seven] {
        let json = serde_json::to_string(task).unwrap();
        sqlx::query(
            "INSERT INTO tenant_tasks (tenant_id, id, context_id, state, data, created_at, updated_at)
             VALUES ('', ?1, ?2, ?3, ?4, ?5, ?5)",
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

    // 3. Upgrade v15 -> v16.
    let runner = MigrationRunner::new(pool.clone());
    let upgraded = runner.run_pending().await.expect("apply migration 16");
    assert_eq!(upgraded, vec![16]);
    assert!(
        runner.run_pending().await.expect("idempotent").is_empty(),
        "re-running migrations after v16 must be a no-op"
    );

    // 4. Verify `generation` column backfilled accurately and `idx_tenant_tasks_created_at` created.
    let gen0: i64 = sqlx::query_scalar(
        "SELECT generation FROM tenant_tasks WHERE tenant_id = '' AND id = 'legacy-0'",
    )
    .fetch_one(&pool)
    .await
    .expect("query gen0");
    let gen7: i64 = sqlx::query_scalar(
        "SELECT generation FROM tenant_tasks WHERE tenant_id = '' AND id = 'legacy-7'",
    )
    .fetch_one(&pool)
    .await
    .expect("query gen7");
    assert_eq!(gen0, 0);
    assert_eq!(gen7, 7);

    let has_idx: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_tenant_tasks_created_at'",
    )
    .fetch_one(&pool)
    .await
    .expect("check index");
    assert_eq!(
        has_idx, 1,
        "idx_tenant_tasks_created_at must exist after migration 16"
    );

    // 5. Open SqliteTaskStore against upgraded DB and verify reads + writes work.
    let store = a2a_protocol_server::store::SqliteTaskStore::from_pool(pool.clone())
        .await
        .expect("store from upgraded pool");
    let loaded = store
        .get(&TaskId::new("legacy-7"))
        .await
        .expect("get legacy-7")
        .expect("present");
    assert_eq!(loaded.generation_value(), 7);
    assert_eq!(loaded.created_at.as_deref(), Some("2026-01-01T00:00:02Z"));

    pool.close().await;
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

async fn assert_created_at_pagination_stability(store: Arc<dyn TaskStore>) {
    // Seed 5 tasks with distinct `created_at` timestamps T1 < T2 < T3 < T4 < T5.
    for i in 1..=5_u8 {
        let ts = format!("2026-03-01T00:00:0{i}.000Z");
        let mut status = TaskStatus::new(TaskState::Working);
        status.timestamp = Some(ts.clone());
        let task = Task::new(
            TaskId::new(format!("task-{i}")),
            ContextId::new("ctx-page"),
            status,
        )
        .with_generation(1)
        .with_created_at(ts.clone())
        .with_updated_at(ts);
        store.save(&task).await.expect("seed task");
    }

    // Mutate `task-1` (oldest `created_at`) so its `updated_at` becomes the NEWEST!
    let mut t1 = store.get(&TaskId::new("task-1")).await.unwrap().unwrap();
    let mut done_status = TaskStatus::new(TaskState::Completed);
    done_status.timestamp = Some("2026-03-01T01:00:00.000Z".to_owned());
    t1.status = done_status;
    t1.updated_at = Some("2026-03-01T01:00:00.000Z".to_owned());
    t1.generation = Some(2);
    store.save(&t1).await.expect("update task-1");

    let handler = RequestHandlerBuilder::new(ParkThenCompleteExecutor)
        .with_task_store_arc(Arc::clone(&store))
        .without_agent_card()
        .build()
        .unwrap();

    // Under A2A-Version: 1.1, ListTasks paginates by immutable `created_at DESC`:
    // task-5, task-4, task-3, task-2, task-1 — unaffected by task-1's newer `updated_at`.
    let mut v11_ids = Vec::new();
    let mut token: Option<String> = None;
    loop {
        let mut params = ListTasksParams::new().with_page_size(2);
        params.page_token = token;
        let page = handler
            .on_list_tasks(params, Some(&v11_headers()))
            .await
            .expect("v1.1 list page");
        for t in &page.tasks {
            v11_ids.push(t.id.0.clone());
        }
        if page.next_page_token.is_empty() {
            break;
        }
        token = Some(page.next_page_token);
    }
    assert_eq!(
        v11_ids,
        vec!["task-5", "task-4", "task-3", "task-2", "task-1"],
        "v1.1 ListTasks must paginate stably by created_at DESC"
    );

    // Under A2A-Version: 1.0, ListTasks preserves `updated_at DESC` (task-1 first).
    let page_v10 = handler
        .on_list_tasks(
            ListTasksParams::new().with_page_size(5),
            Some(&v10_headers()),
        )
        .await
        .expect("v1.0 list");
    let v10_ids: Vec<&str> = page_v10.tasks.iter().map(|t| t.id.0.as_str()).collect();
    assert_eq!(
        v10_ids,
        vec!["task-1", "task-5", "task-4", "task-3", "task-2"],
        "v1.0 ListTasks must preserve updated_at DESC compatibility ordering"
    );
}

#[tokio::test]
async fn list_tasks_v1_1_created_at_pagination_stable_in_memory() {
    let store: Arc<dyn TaskStore> = Arc::new(InMemoryTaskStore::new());
    assert_created_at_pagination_stability(store).await;
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn list_tasks_v1_1_created_at_pagination_stable_sqlite() {
    let path = std::env::temp_dir().join(format!(
        "a2a-v11-page-{}-{}.db",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let url = format!("sqlite://{}", path.display());
    let store: Arc<dyn TaskStore> = Arc::new(
        a2a_protocol_server::store::SqliteTaskStore::new(&url)
            .await
            .expect("sqlite store"),
    );
    assert_created_at_pagination_stability(store).await;
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

#[tokio::test]
async fn long_poll_tenant_isolation_and_shutdown_wakeup() {
    let store = Arc::new(InMemoryTaskStore::new());
    let shared_id = TaskId::new("shared-task-id");

    // Seed identical TaskId in Tenant A (gen 2) and Tenant B (gen 2).
    for (tenant, text) in [("tenant-a", "alpha-secret"), ("tenant-b", "beta-secret")] {
        let t = Task::new(
            shared_id.clone(),
            ContextId::new(format!("ctx-{tenant}")),
            TaskStatus::new(TaskState::Working).with_message(Message::agent_text("m", text)),
        )
        .with_generation(2);
        TenantContext::scope(tenant, async { store.save(&t).await.unwrap() }).await;
    }

    let handler = Arc::new(
        RequestHandlerBuilder::new(ParkThenCompleteExecutor)
            .with_task_store_arc(store.clone())
            .with_tenant_resolver(HeaderTenantResolver::new("x-tenant-id"))
            .with_handler_limits(
                HandlerLimits::default().with_long_poll_timeout(Duration::from_millis(250)),
            )
            .without_agent_card()
            .build()
            .unwrap(),
    );

    // Tenant A long-polls at currentGeneration=2.
    let mut headers_a = v11_headers();
    headers_a.insert("x-tenant-id".to_owned(), "tenant-a".to_owned());
    let h_poll = Arc::clone(&handler);
    let poll_start = Instant::now();
    let poll_handle = tokio::spawn(async move {
        let params = TaskQueryParams::new("shared-task-id").with_current_generation(2);
        h_poll.on_get_task(params, Some(&headers_a)).await
    });

    // Give Tenant A's waiter time to register, then mutate Tenant B's same TaskId!
    tokio::time::sleep(Duration::from_millis(40)).await;
    let mut headers_b = v11_headers();
    headers_b.insert("x-tenant-id".to_owned(), "tenant-b".to_owned());
    let _ = handler
        .on_cancel_task(
            a2a_protocol_types::params::CancelTaskParams::new("shared-task-id"),
            Some(&headers_b),
        )
        .await
        .expect("cancel tenant-b task");

    // Tenant A MUST NOT wake up early from Tenant B's mutation and MUST still see Tenant A's task!
    let task_a = poll_handle.await.unwrap().expect("tenant-a poll result");
    let elapsed = poll_start.elapsed();
    assert!(
        elapsed >= Duration::from_millis(200),
        "Tenant B's mutation woke Tenant A's long-poll early ({elapsed:?})!"
    );
    assert_eq!(task_a.context_id.0, "ctx-tenant-a");
    assert_eq!(task_a.status.state, TaskState::Working);
    assert_eq!(task_a.generation_value(), 2);

    // Shutdown wakeup test: a 30s long-poll wakes immediately when shutdown begins.
    let shutdown_handler = Arc::new(
        RequestHandlerBuilder::new(ParkThenCompleteExecutor)
            .with_task_store_arc(store)
            .with_tenant_resolver(HeaderTenantResolver::new("x-tenant-id"))
            .with_handler_limits(
                HandlerLimits::default().with_long_poll_timeout(Duration::from_secs(30)),
            )
            .without_agent_card()
            .build()
            .unwrap(),
    );
    let mut headers_s = v11_headers();
    headers_s.insert("x-tenant-id".to_owned(), "tenant-a".to_owned());
    let h_shut = Arc::clone(&shutdown_handler);
    let shut_start = Instant::now();
    let shut_poll = tokio::spawn(async move {
        let params = TaskQueryParams::new("shared-task-id").with_current_generation(2);
        h_shut.on_get_task(params, Some(&headers_s)).await
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    let _ = shutdown_handler.shutdown().await;
    let res = shut_poll.await.unwrap().expect("shutdown woke long-poll");
    assert_eq!(res.generation_value(), 2);
    assert!(
        shut_start.elapsed() < Duration::from_secs(2),
        "shutdown must wake long-poll immediately (elapsed={:?})",
        shut_start.elapsed()
    );
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_partial_one_part_artifact_delta_preserves_v1_1_fields_and_encrypted_fallback() {
    use a2a_protocol_server::store::ArtifactDelta;
    use a2a_protocol_types::artifact::{Artifact, ArtifactId};

    let path = std::env::temp_dir().join(format!(
        "a2a-v11-partial-delta-{}-{}.db",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let url = format!("sqlite://{}", path.display());
    let store = a2a_protocol_server::store::SqliteTaskStore::new(&url)
        .await
        .expect("sqlite store");

    let mut art = Artifact::new(ArtifactId::new("a1"), vec![Part::text("part-1")]);
    art.start_generation = Some(1);
    art.end_generation = Some(1);
    art.role = Some(MessageRole::Agent);
    let mut task = Task::new(
        TaskId::new("partial-delta-task"),
        ContextId::new("ctx-partial"),
        TaskStatus::new(TaskState::Working),
    )
    .with_generation(1);
    task.artifacts = Some(vec![art]);
    store.save(&task).await.expect("save initial");

    // Append 1 part where `task.updated_at` is `None` while `task.generation`,
    // `artifact.end_generation`, and `artifact.updated_at` are `Some(...)`.
    // Previously `TENANT_APPEND_ONE_PART_SQL`'s CASE dropped all JSON v1.1 fields!
    {
        let a = &mut task.artifacts.as_mut().unwrap()[0];
        a.parts.push(Part::text("part-2"));
        a.end_generation = Some(2);
        a.updated_at = Some("2026-04-02T00:00:02.000Z".to_owned());
    }
    task.generation = Some(2);
    task.updated_at = None;
    store
        .save_artifact_delta(&task, ArtifactDelta::AppendedParts { index: 0, count: 1 })
        .await
        .expect("partial one-part delta");

    let loaded = store
        .get(&TaskId::new("partial-delta-task"))
        .await
        .expect("get")
        .expect("exists");
    assert_eq!(loaded.generation, Some(2));
    let loaded_art = &loaded.artifacts.as_ref().unwrap()[0];
    assert_eq!(loaded_art.parts.len(), 2);
    assert_eq!(loaded_art.start_generation, Some(1));
    assert_eq!(loaded_art.end_generation, Some(2));
    assert_eq!(
        loaded_art.updated_at.as_deref(),
        Some("2026-04-02T00:00:02.000Z")
    );

    // Same-length timeline status delta on EncryptedTaskStore<SqliteTaskStore>
    // must fall back cleanly to full save without losing or corrupting ciphertext.
    #[cfg(feature = "encryption")]
    {
        use a2a_protocol_types::task::TimelineEntry;

        let cipher =
            a2a_protocol_server::store::encrypted::Aes256GcmCipher::new("v11-fb", [0x22; 32])
                .expect("cipher")
                .into_arc();
        let enc = a2a_protocol_server::store::encrypted::EncryptedTaskStore::new(store, cipher);
        let mut t = Task::new(
            TaskId::new("enc-fb-task"),
            ContextId::new("ctx-fb"),
            TaskStatus::new(TaskState::Working).at("2026-04-02T00:00:01.000Z"),
        )
        .with_generation(1)
        .with_updated_at("2026-04-02T00:00:01.000Z");
        t.timeline = Some(vec![
            TimelineEntry::message(
                Message::user_text("m1", "first secret"),
                1,
                "2026-04-02T00:00:01.000Z",
            ),
            TimelineEntry::status(
                TaskStatus::new(TaskState::Working).at("2026-04-02T00:00:01.000Z"),
                2,
                "2026-04-02T00:00:01.000Z",
            ),
        ]);
        t.generation = Some(2);
        enc.save(&t).await.expect("save enc");

        // Replace timeline with 1-element truncated timeline on status delta -> triggers fallback.
        let done = TaskStatus::new(TaskState::Completed)
            .with_message(Message::agent_text("m2", "done secret"))
            .at("2026-04-02T00:00:03.000Z");
        t.status = done.clone();
        t.generation = Some(3);
        t.updated_at = Some("2026-04-02T00:00:03.000Z".to_owned());
        t.timeline = Some(vec![TimelineEntry::status(
            done,
            3,
            "2026-04-02T00:00:03.000Z",
        )]);
        enc.save_status_delta(&t)
            .await
            .expect("status delta fallback");
        let got = enc
            .get(&TaskId::new("enc-fb-task"))
            .await
            .expect("decrypt")
            .expect("exists");
        assert_eq!(got.generation, Some(3));
        assert_eq!(got.status.state, TaskState::Completed);
        assert_eq!(got.timeline.as_ref().unwrap().len(), 1);
        assert_eq!(got.timeline.as_ref().unwrap()[0].generation, Some(3));
    }

    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

/// Executor whose Turn 2 waits briefly after Turn 2 is committed so a
/// `SubscribeToTask` call can inspect `get_with_position` right after
/// `MessageUpdate` is persisted.
struct SlowTurn2Executor;
agent_executor!(SlowTurn2Executor, |ctx, queue| async {
    let emitter = EventEmitter::new(ctx, queue);
    if ctx.stored_task.is_none() {
        emitter.status(TaskState::Working).await?;
        emit_status_msg(ctx, queue, TaskState::InputRequired, "ready for turn 2").await?;
    } else {
        tokio::time::sleep(Duration::from_millis(80)).await;
        emitter.status(TaskState::Working).await?;
        emit_status_msg(ctx, queue, TaskState::Completed, "turn 2 complete").await?;
    }
    Ok(())
});

#[tokio::test]
async fn subscribe_after_v1_1_continuation_never_duplicates_message_update_generation() {
    use a2a_protocol_server::streaming::EventQueueReader as _;
    use a2a_protocol_types::params::TaskIdParams;

    let store = Arc::new(InMemoryTaskStore::new());
    let handler = Arc::new(
        RequestHandlerBuilder::new(SlowTurn2Executor)
            .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>)
            .without_agent_card()
            .build()
            .unwrap(),
    );

    // Turn 1 -> InputRequired.
    let turn1 = match handler
        .on_send_message(
            MessageSendParams::new(Message::user_text("s1", "start")),
            false,
            Some(&v11_headers()),
        )
        .await
        .expect("turn 1")
    {
        a2a_protocol_server::handler::SendMessageResult::Response(SendMessageResponse::Task(t)) => {
            t
        }
        other => panic!("expected Task, got {other:?}"),
    };
    let g1 = turn1.generation_value();

    // Start Turn 2 non-blocking (v1.1) so `save_turn` + `MessageUpdate` commit
    // while Turn 2's executor sleeps for 80ms before emitting `Working`.
    let mut cont = Message::user_text("s2", "turn 2 input");
    cont.task_id = Some(turn1.id.clone());
    cont.context_id = Some(turn1.context_id.clone());
    let mut params = MessageSendParams::new(cont);
    params.configuration = Some(SendMessageConfiguration::new().with_return_immediately(true));
    let turn2_snap = match handler
        .on_send_message(params, false, Some(&v11_headers()))
        .await
        .expect("turn 2 non-blocking")
    {
        a2a_protocol_server::handler::SendMessageResult::Response(SendMessageResponse::Task(t)) => {
            t
        }
        other => panic!("expected Task, got {other:?}"),
    };
    assert_eq!(turn2_snap.generation_value(), g1 + 1);

    // Verify `get_with_position` already reflects the `MessageUpdate` log seq
    // (applied_seq == last_event_seq) so a non-live replica never replays it!
    let (stored_now, applied_seq) = store
        .get_with_position(&turn1.id)
        .await
        .expect("get_with_position")
        .expect("exists");
    let log_last = store
        .event_log()
        .expect("event log")
        .last_event_seq(&turn1.id)
        .await
        .expect("last_event_seq");
    assert_eq!(
        applied_seq,
        Some(log_last),
        "stored applied_seq must include MessageUpdate seq so subscribers never duplicate gen {}",
        stored_now.generation_value()
    );

    // Subscribe immediately via v1.1 and confirm every event after opening Task
    // has a STRICTLY GREATER generation (zero duplicate generations!).
    let mut reader = handler
        .on_subscribe_to_task(TaskIdParams::new(turn1.id.0.clone()), Some(&v11_headers()))
        .await
        .expect("subscribe");
    let mut prev_gen = 0_i64;
    let mut count = 0_usize;
    while let Some(ev) = reader.read().await {
        let ev = ev.expect("stream event");
        let g = ev.event.generation().expect("event must carry generation");
        assert!(
            g > prev_gen,
            "subscriber saw duplicate or decreasing generation: prev={prev_gen}, got={g}, event={ev:?}"
        );
        prev_gen = g;
        count += 1;
    }
    assert!(
        count >= 3,
        "expected Task + Working + Completed, got {count}"
    );
}

/// Executor emitting a `StreamResponse::Task` snapshot (with `generation: None`)
/// followed by a `StatusUpdate` carrying an explicit `timestamp` and
/// `status.timestamp: None`.
struct SnapshotAndExplicitTsExecutor;
agent_executor!(SnapshotAndExplicitTsExecutor, |ctx, queue| async {
    let snap = Task::new(
        ctx.task_id.clone(),
        ctx.context_id.clone(),
        TaskStatus::new(TaskState::Working),
    );
    queue.write(StreamResponse::Task(snap)).await?;

    let mut done_ev = TaskStatusUpdateEvent::new(
        ctx.task_id.clone(),
        ctx.context_id.clone(),
        TaskStatus::new(TaskState::Completed),
    );
    done_ev.timestamp = Some("2099-05-01T12:00:00.000Z".to_owned());
    queue.write(StreamResponse::StatusUpdate(done_ev)).await?;
    Ok(())
});

#[tokio::test]
async fn executor_emitted_task_snapshot_and_explicit_status_timestamp_coherence() {
    use a2a_protocol_server::streaming::EventQueueReader as _;

    let store = Arc::new(InMemoryTaskStore::new());
    let handler = RequestHandlerBuilder::new(SnapshotAndExplicitTsExecutor)
        .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>)
        .without_agent_card()
        .build()
        .unwrap();

    let mut reader = match handler
        .on_send_message(
            MessageSendParams::new(Message::user_text("snap-m1", "go")),
            true,
            Some(&v11_headers()),
        )
        .await
        .expect("stream")
    {
        a2a_protocol_server::handler::SendMessageResult::Stream(r) => r,
        other => panic!("expected Stream, got {other:?}"),
    };

    let mut gens = Vec::new();
    let mut final_ev_ts = None;
    let mut final_status_ts = None;
    let mut initial_created_at = None;
    while let Some(ev) = reader.read().await {
        let ev = ev.expect("ok event");
        if let Some(g) = ev.event.generation() {
            gens.push(g);
        }
        match ev.event {
            StreamResponse::Task(t) => {
                if initial_created_at.is_none() {
                    initial_created_at = t.created_at.clone();
                } else {
                    assert_eq!(
                        t.created_at, initial_created_at,
                        "executor-emitted Task snapshot must preserve immutable created_at"
                    );
                }
            }
            StreamResponse::StatusUpdate(u) if u.status.state == TaskState::Completed => {
                final_ev_ts = u.timestamp;
                final_status_ts = u.status.timestamp;
            }
            _ => {}
        }
    }
    assert_eq!(
        gens,
        vec![1, 2, 3],
        "Task snapshot + StatusUpdate must advance generation strictly contiguously"
    );
    assert_eq!(final_ev_ts.as_deref(), Some("2099-05-01T12:00:00.000Z"));
    assert_eq!(
        final_status_ts, final_ev_ts,
        "explicit StatusUpdate.timestamp must be preserved and equal status.timestamp"
    );
}

#[tokio::test]
async fn cancel_task_preserves_sub_millisecond_monotonic_floor_and_advances_generation() {
    let store = Arc::new(InMemoryTaskStore::new());
    let task = Task::new(
        TaskId::new("cancel-subms-1"),
        ContextId::new("ctx-cancel-subms"),
        TaskStatus::new(TaskState::Working).at("2099-01-01T00:00:00.500500Z"),
    )
    .with_generation(4)
    .with_created_at("2026-01-01T00:00:00.000Z")
    .with_updated_at("2099-01-01T00:00:00.500500Z");
    store.save(&task).await.expect("seed task");

    let handler = RequestHandlerBuilder::new(ParkThenCompleteExecutor)
        .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>)
        .without_agent_card()
        .build()
        .unwrap();

    let canceled = handler
        .on_cancel_task(
            a2a_protocol_types::params::CancelTaskParams::new("cancel-subms-1"),
            Some(&v11_headers()),
        )
        .await
        .expect("cancel task");
    assert_eq!(canceled.status.state, TaskState::Canceled);
    assert_eq!(canceled.generation, Some(5));
    assert_eq!(
        canceled.updated_at.as_deref(),
        Some("2099-01-01T00:00:00.500500Z")
    );
    assert_eq!(canceled.status.timestamp, canceled.updated_at);
    assert_eq!(
        canceled.created_at.as_deref(),
        Some("2026-01-01T00:00:00.000Z")
    );
    let tl = canceled.timeline.as_ref().expect("timeline");
    assert_eq!(tl.len(), 1);
    assert_eq!(tl[0].generation, Some(5));
    assert_eq!(tl[0].timestamp, canceled.updated_at);
}

/// Serving the same persisted task to 1.0 and 1.1 must preserve the latter's
/// generation, timeline and artifact spans without leaking them to 1.0.
#[tokio::test]
async fn task_fields_follow_the_reader_version_without_changing_storage() {
    fn assert_v10(task: &Task) {
        let json = serde_json::to_value(task).unwrap();
        for field in ["generation", "timeline", "updatedAt", "createdAt"] {
            assert!(json.get(field).is_none(), "{field} in {json}");
        }
        let artifacts = json["artifacts"].as_array().unwrap();
        assert_eq!(artifacts.len(), 2);
        for artifact in artifacts {
            for field in ["startGeneration", "endGeneration", "role", "updatedAt"] {
                assert!(artifact.get(field).is_none(), "{field} in {artifact}");
            }
        }
        assert!(json["status"]["timestamp"].is_string());
    }

    let handler = RequestHandlerBuilder::new(MultiTurnArtifactExecutor)
        .without_agent_card()
        .build()
        .unwrap();
    let params = MessageSendParams::new(Message::user_text("v10", "start"));
    let sent = handler
        .on_send_message(params, false, Some(&v10_headers()))
        .await
        .unwrap();
    let a2a_protocol_server::handler::SendMessageResult::Response(SendMessageResponse::Task(task)) =
        sent
    else {
        panic!("expected task")
    };
    assert_v10(&task);
    let query = TaskQueryParams::new(task.id.0.clone());
    let full = handler
        .on_get_task(query.clone(), Some(&v11_headers()))
        .await
        .unwrap();
    assert!(full.generation_value() > 0);
    assert!(full.timeline.is_some());
    assert!(full.created_at.is_some() && full.updated_at.is_some());
    let artifact = &full.artifacts.as_ref().unwrap()[0];
    assert!(artifact.start_generation.is_some() && artifact.end_generation.is_some());
    assert!(artifact.role.is_some() && artifact.updated_at.is_some());
    assert_v10(
        &handler
            .on_get_task(query.clone(), Some(&v10_headers()))
            .await
            .unwrap(),
    );
    let list = ListTasksParams::new().with_include_artifacts(true);
    let page = handler
        .on_list_tasks(list, Some(&v10_headers()))
        .await
        .unwrap();
    assert_v10(&page.tasks[0]);
    assert_eq!(
        handler
            .on_get_task(query, Some(&v11_headers()))
            .await
            .unwrap(),
        full
    );
}
