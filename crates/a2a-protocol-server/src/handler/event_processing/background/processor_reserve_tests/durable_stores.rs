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
/// own.
fn spawn_processor(
    tasks: &Arc<dyn TaskStore>,
    lanes: &crate::handler::PushLanes,
    limits: &HandlerLimits,
    event: StreamEvent,
) -> tokio::task::JoinHandle<()> {
    let (tasks, lanes, limits) = (Arc::clone(tasks), lanes.clone(), limits.clone());
    tokio::spawn(async move {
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
    })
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
    tokio::time::timeout(Duration::from_secs(30), first)
        .await
        .expect("never stored once the outbox was back")
        .unwrap();
    assert_eq!(stored().await, TaskState::InputRequired);
    let delivered = tokio::time::timeout(Duration::from_secs(30), seen.recv())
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
    tokio::time::timeout(Duration::from_secs(30), second)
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
