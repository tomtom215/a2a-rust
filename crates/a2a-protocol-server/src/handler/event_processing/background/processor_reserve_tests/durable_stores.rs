// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! `durable`'s promise (R-005) over the real persistent stores together: a
//! task store, a push-config store and a push outbox on one SQLite file, and
//! on one PostgreSQL schema. The outbox is the real one behind `Flaky`, which
//! refuses while it is down; the clock is real, since the stores do I/O.

#![cfg(feature = "sqlite")]

use std::sync::atomic::Ordering;

use super::*;

/// Lanes as `DurableProduction` builds them, over `flaky` and `tasks`,
/// delivering to `seen` and shut down by `stops`.
fn durable_lanes(
    tasks: &Arc<dyn TaskStore>,
    configs: Arc<dyn PushConfigStore>,
    flaky: &Arc<Flaky>,
    seen: mpsc::UnboundedSender<Seen>,
    stops: &CancellationToken,
    limits: &HandlerLimits,
) -> crate::handler::PushLanes {
    let lanes = crate::handler::PushLanes::with_reservations(
        configs,
        Some(Arc::new(Sender::new("a", seen)) as Arc<dyn PushSender>),
        limits.clone(),
        Arc::new(crate::metrics::NoopMetrics) as Arc<dyn Metrics>,
        TaskTracker::new(),
        Some((Arc::clone(flaky) as Arc<dyn PushOutbox>, stops.clone())),
        Some(Arc::clone(tasks)),
    );
    lanes.keep_unrecorded();
    lanes
}

/// The state `tasks` holds task `t` in.
async fn stored_state(tasks: &Arc<dyn TaskStore>) -> TaskState {
    tasks
        .get(&TaskId::new("t"))
        .await
        .expect("read")
        .expect("the task")
        .status
        .state
}

/// A processor of task `t` over `lanes` handling `event`, on a task of its
/// own, in the caller's tenant.
fn spawn_processor(
    tasks: &Arc<dyn TaskStore>,
    lanes: &crate::handler::PushLanes,
    limits: &HandlerLimits,
    event: StreamEvent,
) -> tokio::task::JoinHandle<()> {
    let (tasks, lanes, limits) = (Arc::clone(tasks), lanes.clone(), limits.clone());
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
            CancellationToken::new(),
            None,
            None,
        );
        processor.handle(Ok(event)).await;
    }))
}

/// An event under `DurableProduction`, while the outbox takes nothing and
/// after: not stored while it is down, then stored, its row in the real
/// outbox, and delivered from it once. A second event, under a shutdown
/// while the outbox is down again, is not stored.
async fn an_event_waits_for_the_outbox_on(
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
    let down = |is: bool| {
        flaky.fail_reserve.store(is, Ordering::SeqCst);
        flaky.fail_record.store(is, Ordering::SeqCst);
    };
    let (seen_tx, mut seen) = mpsc::unbounded_channel();
    let stops = CancellationToken::new();
    let limits = HandlerLimits::default().with_store_write_retry(Duration::from_millis(200));
    let lanes = durable_lanes(&tasks, configs, &flaky, seen_tx, &stops, &limits);
    let stored = || stored_state(&tasks);
    let run = |event| spawn_processor(&tasks, &lanes, &limits, event);

    down(true);
    let first = run(status(1, TaskState::InputRequired));
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        stored().await,
        TaskState::Working,
        "stored with no row in the outbox"
    );
    down(false);
    tokio::time::timeout_at(deadline, first)
        .await
        .expect("never stored once the outbox was back")
        .unwrap();
    assert_eq!(stored().await, TaskState::InputRequired);
    let delivered = tokio::time::timeout_at(deadline, seen.recv())
        .await
        .expect("never delivered from the outbox")
        .unwrap();
    assert_eq!(delivered.state, Some(TaskState::InputRequired));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(seen.try_recv().is_err(), "delivered more than once");

    down(true);
    let second = run(status(2, TaskState::Working));
    tokio::time::sleep(Duration::from_millis(500)).await;
    stops.cancel();
    tokio::time::timeout_at(deadline, second)
        .await
        .expect("went on waiting after the shutdown")
        .unwrap();
    assert_eq!(
        stored().await,
        TaskState::InputRequired,
        "stored at shutdown"
    );
}

#[tokio::test]
async fn sqlite_under_durable_production_an_event_waits_for_the_outbox() {
    let path = std::env::temp_dir().join(format!("a2a-r005-{}.db", uuid::Uuid::new_v4()));
    let url = format!("sqlite:{}?mode=rwc", path.display());
    let tasks = Arc::new(crate::store::SqliteTaskStore::new(&url).await.unwrap());
    let configs = Arc::new(crate::push::SqlitePushConfigStore::new(&url).await.unwrap());
    let outbox = Arc::new(crate::push::SqlitePushOutbox::new(&url).await.unwrap());
    an_event_waits_for_the_outbox_on(tasks, configs, outbox).await;
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_under_durable_production_an_event_waits_for_the_outbox() {
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let schema = format!("a2a_r005_{}", uuid::Uuid::new_v4().simple());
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
    let outbox = Arc::new(crate::push::PostgresPushOutbox::new(&scoped).await.unwrap());
    an_event_waits_for_the_outbox_on(tasks, configs, outbox).await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&admin)
        .await
        .unwrap();
}

/// Each tenant's states, in order: turns interrupted twice, then ended.
fn two_tenants_turns() -> [(&'static str, [TaskState; 6]); 2] {
    use TaskState::{AuthRequired, Completed, Failed, InputRequired, Working};
    [
        (
            "",
            [
                Working,
                InputRequired,
                Working,
                InputRequired,
                Working,
                Completed,
            ],
        ),
        (
            "u",
            [
                Working,
                AuthRequired,
                Working,
                AuthRequired,
                Working,
                Failed,
            ],
        ),
    ]
}

/// Task `t`'s turns in `tenant`, one processor per event, each awaited and
/// its state found stored.
async fn run_turns(
    tenant: &str,
    states: &[TaskState],
    tasks: &Arc<dyn TaskStore>,
    configs: &Arc<dyn PushConfigStore>,
    lanes: &crate::handler::PushLanes,
    limits: &HandlerLimits,
) {
    crate::store::tenant::TenantContext::scope(tenant, async {
        configs
            .set(TaskPushNotificationConfig::new("t", "https://example.com/hook").with_id("cfg"))
            .await
            .expect("config");
        tasks.save(&task(TaskState::Working)).await.expect("seed");
        for (seq, state) in (1..).zip(states) {
            spawn_processor(tasks, lanes, limits, status(seq, *state))
                .await
                .unwrap();
            assert_eq!(stored_state(tasks).await, *state, "stored");
        }
    })
    .await;
}

/// Two tenants' turns of one task id, on stores that partition by tenant,
/// each past the bound of rows per webhook, while the
/// webhook takes nothing (R-004): under `DurableProduction` every row is a
/// delivery owed for an event already stored, so the bound displaces none of
/// them, and each partition's webhook is told every event, in order, once
/// it takes deliveries again. Until R-004 the bound dropped the oldest row
/// that did not end a turn and the lanes counted the record durable.
async fn the_bound_displaces_no_owed_row_on(
    tasks: Arc<dyn TaskStore>,
    configs: Arc<dyn PushConfigStore>,
    outbox: Arc<dyn PushOutbox>,
) {
    let turns = two_tenants_turns();
    let flaky = Arc::new(Flaky::new(Arc::clone(&outbox)));
    flaky.hold_claims.store(true, Ordering::SeqCst);
    let (seen_tx, mut seen) = mpsc::unbounded_channel();
    let stops = CancellationToken::new();
    let limits = HandlerLimits::default()
        .with_store_write_retry(Duration::from_millis(200))
        .with_push_queue_capacity(2);
    let lanes = durable_lanes(
        &tasks,
        Arc::clone(&configs),
        &flaky,
        seen_tx,
        &stops,
        &limits,
    );
    for (tenant, states) in &turns {
        run_turns(tenant, states, &tasks, &configs, &lanes, &limits).await;
    }
    let owed = turns.iter().map(|(_, states)| states.len()).sum::<usize>();
    assert_eq!(
        outbox.pending().await.unwrap(),
        owed,
        "a row owed was displaced"
    );

    flaky.hold_claims.store(false, Ordering::SeqCst);
    let mut told = Vec::new();
    while told.len() < owed {
        let one = tokio::time::timeout(Duration::from_secs(30), seen.recv())
            .await
            .expect("a delivery owed never came")
            .unwrap();
        told.push(one.state.expect("a status"));
    }
    for (_, states) in &turns {
        let endings: Vec<_> = states
            .iter()
            .filter(|s| **s != TaskState::Working)
            .collect();
        let heard: Vec<_> = told.iter().filter(|s| endings.contains(s)).collect();
        assert_eq!(heard, endings, "each partition's turns, in order");
    }
    let working = turns
        .iter()
        .flat_map(|(_, s)| s)
        .filter(|s| **s == TaskState::Working);
    assert_eq!(
        told.iter().filter(|s| **s == TaskState::Working).count(),
        working.count(),
        "every event that ends no turn"
    );
    stops.cancel();
}

#[tokio::test]
async fn sqlite_under_durable_production_the_bound_displaces_no_owed_row() {
    let path = std::env::temp_dir().join(format!("a2a-r004-{}.db", uuid::Uuid::new_v4()));
    let url = format!("sqlite:{}?mode=rwc", path.display());
    let tasks = Arc::new(
        crate::store::TenantAwareSqliteTaskStore::new(&url)
            .await
            .unwrap(),
    );
    let configs = Arc::new(
        crate::push::TenantAwareSqlitePushConfigStore::new(&url)
            .await
            .unwrap(),
    );
    let outbox = Arc::new(crate::push::SqlitePushOutbox::new(&url).await.unwrap());
    the_bound_displaces_no_owed_row_on(tasks, configs, outbox).await;
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_under_durable_production_the_bound_displaces_no_owed_row() {
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let schema = format!("a2a_r004_{}", uuid::Uuid::new_v4().simple());
    let admin = sqlx::PgPool::connect(&url).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .unwrap();
    let sep = if url.contains('?') { '&' } else { '?' };
    let scoped = format!("{url}{sep}options=-c%20search_path%3D{schema}");
    let tasks = Arc::new(
        crate::store::TenantAwarePostgresTaskStore::new(&scoped)
            .await
            .unwrap(),
    );
    let configs = Arc::new(
        crate::push::TenantAwarePostgresPushConfigStore::new(&scoped)
            .await
            .unwrap(),
    );
    let outbox = Arc::new(crate::push::PostgresPushOutbox::new(&scoped).await.unwrap());
    the_bound_displaces_no_owed_row_on(tasks, configs, outbox).await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&admin)
        .await
        .unwrap();
}

#[cfg(test)]
#[path = "configs_down_stores.rs"]
mod configs_down_stores;
#[path = "quota_stores.rs"]
mod quota_stores;

#[cfg(unix)]
#[cfg(test)]
#[path = "killed_process.rs"]
mod killed_process;
