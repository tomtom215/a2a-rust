// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The outbox's quota (X4-4) under `DurableProduction` (X4-5), over the real
//! stores on one SQLite file and one PostgreSQL schema: an event whose rows
//! do not fit is not stored, nor dropped, but waits, with backoff, until room
//! comes back, and is then stored and delivered once; an ending fits in the
//! headroom while ordinary rows fill the quota, so the task is not stranded.
//! The rig is `durable_stores`'s; `Flaky` only holds the worker's claims, so
//! the row filling the quota stays until the test removes it.
//!
//! An event no room will ever be made for (X4-4), larger than the quota allows
//! when the outbox holds nothing, is not stored and not waited for: the run
//! stops, and the task is failed, its ending in the headroom and delivered.

use std::sync::atomic::Ordering;

use super::*;
use a2a_protocol_extensions::TaskFailureExt as _;
use a2a_protocol_types::task::ContextId;

use crate::push::outbox::{NewDelivery, OutboxQuota};

/// A row of another task of the same tenant, which fills a quota of one.
fn filler() -> NewDelivery {
    let event = StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
        TaskId::new("other"),
        ContextId::new("c"),
        TaskStatus::new(TaskState::Working),
    ));
    NewDelivery {
        delivery_id: uuid::Uuid::new_v4().to_string(),
        tenant: crate::store::tenant::TenantContext::current(),
        caller: None,
        task_id: "other".to_owned(),
        config_id: "x".to_owned(),
        ends_turn: false,
        event,
    }
}

async fn quota_on(
    tasks: Arc<dyn TaskStore>,
    configs: Arc<dyn PushConfigStore>,
    outbox: Arc<dyn PushOutbox>,
) {
    // One deadline for the whole call, not one per wait.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    assert_eq!(outbox.quota(), Some(quota()));
    configs
        .set(TaskPushNotificationConfig::new("t", "https://example.com/hook").with_id("cfg"))
        .await
        .expect("config");
    tasks.save(&task(TaskState::Working)).await.expect("seed");
    outbox
        .record(vec![filler()], usize::MAX)
        .await
        .expect("filler");
    let flaky = Arc::new(Flaky::new(Arc::clone(&outbox)));
    flaky.hold_claims.store(true, Ordering::SeqCst);
    let (seen_tx, mut seen) = mpsc::unbounded_channel();
    let stops = CancellationToken::new();
    let limits = HandlerLimits::default().with_store_write_retry(Duration::from_millis(200));
    let lanes = durable_lanes(&tasks, configs, &flaky, seen_tx, &stops, &limits);
    let run = |event| spawn_processor(&tasks, &lanes, &limits, event);

    // An ordinary event past the quota: not stored, and nothing of it kept.
    let first = run(status(1, TaskState::Working));
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!first.is_finished(), "an event past the quota was not held");
    assert_eq!(outbox.pending().await.unwrap(), 1, "only the filler");
    let filler_seq = outbox
        .claim("test", 10, Duration::from_secs(3600))
        .await
        .unwrap()[0]
        .seq;
    outbox.complete(filler_seq).await.unwrap();
    tokio::time::timeout_at(deadline, first)
        .await
        .expect("never stored once there was room")
        .unwrap();

    // Ordinary rows fill the quota again; the task's ending uses the headroom.
    outbox
        .record(vec![filler()], usize::MAX)
        .await
        .expect_err("full");
    let ending = run(status(2, TaskState::Completed));
    tokio::time::timeout_at(deadline, ending)
        .await
        .expect("the ending was held at the quota")
        .unwrap();
    assert_eq!(stored_state(&tasks).await, TaskState::Completed);
    flaky.hold_claims.store(false, Ordering::SeqCst);
    delivered_once(&mut seen, deadline).await;
    stops.cancel();
}

/// Both events reach the webhook, in order, and nothing more does.
async fn delivered_once(seen: &mut mpsc::UnboundedReceiver<Seen>, deadline: tokio::time::Instant) {
    let mut states = Vec::new();
    while states.len() < 2 {
        let got = tokio::time::timeout_at(deadline, seen.recv())
            .await
            .expect("never delivered from the outbox")
            .unwrap();
        states.push(got.state);
    }
    assert_eq!(
        states,
        [Some(TaskState::Working), Some(TaskState::Completed)]
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(seen.try_recv().is_err(), "delivered more than once");
}

/// Under `DurableProduction`, an ordinary event larger than the tenant's
/// quota allows when nothing is held: refused for good, not retried, not
/// stored; the run stops and the close-out fails the task, `budget_exhausted`,
/// and the failure, in the ending headroom, is the one delivery.
async fn oversized_on(
    tasks: Arc<dyn TaskStore>,
    configs: Arc<dyn PushConfigStore>,
    outbox: Arc<dyn PushOutbox>,
) {
    // One deadline for the whole call, not one per wait.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    configs
        .set(TaskPushNotificationConfig::new("t", "https://example.com/hook").with_id("cfg"))
        .await
        .expect("config");
    tasks.save(&task(TaskState::Working)).await.expect("seed");
    let flaky = Arc::new(Flaky::new(Arc::clone(&outbox)));
    let (seen_tx, mut seen) = mpsc::unbounded_channel();
    let stops = CancellationToken::new();
    let limits = HandlerLimits::default().with_store_write_retry(Duration::from_millis(200));
    let lanes = durable_lanes(&tasks, configs, &flaky, seen_tx, &stops, &limits);
    let cancel = CancellationToken::new();
    let run = one_artifact_then_close_out(&tasks, &lanes, &limits, &cancel);
    tokio::time::timeout_at(deadline, run)
        .await
        .expect("an event no room will be made for was waited for")
        .unwrap();
    assert!(cancel.is_cancelled(), "the executor was not stopped");
    let stored = tasks
        .get(&TaskId::new("t"))
        .await
        .expect("read")
        .expect("the task");
    assert_eq!(stored.status.state, TaskState::Failed);
    assert!(
        stored.artifacts.as_ref().is_none_or(Vec::is_empty),
        "the refused artifact was stored: {stored:?}"
    );
    assert_eq!(
        stored.failure_class(),
        Some(a2a_protocol_extensions::failure::FailureClass::BudgetExhausted)
    );
    let text = stored
        .status
        .message
        .as_ref()
        .and_then(a2a_protocol_types::message::Message::text)
        .unwrap_or_default();
    assert!(
        text.contains(crate::handler::event_processing::end_status::PUSH_OVERSIZED),
        "{text}"
    );
    let got = tokio::time::timeout_at(deadline, seen.recv())
        .await
        .expect("the failure was never delivered")
        .unwrap();
    assert_eq!(got.state, Some(TaskState::Failed));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(seen.try_recv().is_err(), "more than the failure delivered");
    stops.cancel();
}

/// Ten bytes for an ordinary event, which no event fits, and a megabyte of
/// headroom for an ending.
fn tiny() -> OutboxQuota {
    OutboxQuota::new(1, 10).with_ending_headroom(1, 1 << 20)
}

fn quota() -> OutboxQuota {
    OutboxQuota::new(1, 1 << 20).with_ending_headroom(1, 1 << 20)
}

#[tokio::test]
async fn sqlite_under_durable_production_the_quota_holds_and_strands_nothing() {
    let path = std::env::temp_dir().join(format!("a2a-x44-{}.db", uuid::Uuid::new_v4()));
    let url = format!("sqlite:{}?mode=rwc", path.display());
    let tasks = Arc::new(crate::store::SqliteTaskStore::new(&url).await.unwrap());
    let configs = Arc::new(crate::push::SqlitePushConfigStore::new(&url).await.unwrap());
    let outbox = crate::push::SqlitePushOutbox::new(&url).await.unwrap();
    quota_on(tasks, configs, Arc::new(outbox.with_quota(quota()))).await;
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_under_durable_production_the_quota_holds_and_strands_nothing() {
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let schema = format!("a2a_x44_{}", uuid::Uuid::new_v4().simple());
    let admin = sqlx::PgPool::connect(&url).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .unwrap();
    let sep = if url.contains('?') { '&' } else { '?' };
    let scoped = format!("{url}{sep}options=-c%20search_path%3D{schema}");
    let tasks = Arc::new(crate::store::PostgresTaskStore::new(&scoped).await.unwrap());
    let configs = Arc::new(
        crate::push::PostgresPushConfigStore::new(&scoped)
            .await
            .unwrap(),
    );
    let outbox = crate::push::PostgresPushOutbox::new(&scoped).await.unwrap();
    quota_on(tasks, configs, Arc::new(outbox.with_quota(quota()))).await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&admin)
        .await
        .unwrap();
}

#[tokio::test]
async fn sqlite_under_durable_production_an_event_no_room_could_hold_fails_the_task() {
    let path = std::env::temp_dir().join(format!("a2a-x44o-{}.db", uuid::Uuid::new_v4()));
    let url = format!("sqlite:{}?mode=rwc", path.display());
    let tasks = Arc::new(crate::store::SqliteTaskStore::new(&url).await.unwrap());
    let configs = Arc::new(crate::push::SqlitePushConfigStore::new(&url).await.unwrap());
    let outbox = crate::push::SqlitePushOutbox::new(&url).await.unwrap();
    oversized_on(tasks, configs, Arc::new(outbox.with_quota(tiny()))).await;
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_under_durable_production_an_event_no_room_could_hold_fails_the_task() {
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let schema = format!("a2a_x44o_{}", uuid::Uuid::new_v4().simple());
    let admin = sqlx::PgPool::connect(&url).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .unwrap();
    let sep = if url.contains('?') { '&' } else { '?' };
    let scoped = format!("{url}{sep}options=-c%20search_path%3D{schema}");
    let tasks = Arc::new(crate::store::PostgresTaskStore::new(&scoped).await.unwrap());
    let configs = Arc::new(
        crate::push::PostgresPushConfigStore::new(&scoped)
            .await
            .unwrap(),
    );
    let outbox = crate::push::PostgresPushOutbox::new(&scoped).await.unwrap();
    oversized_on(tasks, configs, Arc::new(outbox.with_quota(tiny()))).await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&admin)
        .await
        .unwrap();
}

/// A processor of task `t` over `lanes`, spawned in the caller's tenant: it
/// folds one artifact, then closes out.
fn one_artifact_then_close_out(
    tasks: &Arc<dyn TaskStore>,
    lanes: &crate::handler::PushLanes,
    limits: &HandlerLimits,
    cancel: &CancellationToken,
) -> tokio::task::JoinHandle<()> {
    let (tasks, lanes, limits, cancel) = (
        Arc::clone(tasks),
        lanes.clone(),
        limits.clone(),
        cancel.clone(),
    );
    let tenant = crate::store::tenant::TenantContext::capture();
    tokio::spawn(tenant.scope(async move {
        let id = TaskId::new("t");
        let mut processor = Processor::new(
            &id,
            BackgroundDeps {
                task_store: &*tasks,
                push: &lanes,
                limits: &limits,
                metrics: &crate::metrics::NoopMetrics,
            },
            task(TaskState::Working),
            cancel,
            None,
            None,
        );
        processor.handle(Ok(artifact(1))).await;
        processor.close_out().await;
    }))
}
