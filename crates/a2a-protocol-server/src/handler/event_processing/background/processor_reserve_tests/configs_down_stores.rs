// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A push-config store that cannot be read, under `DurableProduction`
//! (X4-5), over the real stores on one SQLite file and one PostgreSQL schema:
//! an event waits for its configs, as for the outbox, with nothing stored
//! and nothing reserved; a shutdown during the wait ends it the same way; a
//! canceled ending, on the replica that takes over, waits too, and once the
//! configs can be read it is stored and delivered once.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};

use a2a_protocol_types::error::{A2aError, A2aResult};

use super::*;

type Fut<'a, T> = Pin<Box<dyn Future<Output = A2aResult<T>> + Send + 'a>>;

/// The real config store, unreadable (`list` fails) while `down` is set.
struct Down {
    inner: Arc<dyn PushConfigStore>,
    down: AtomicBool,
}

impl PushConfigStore for Down {
    fn is_process_local(&self) -> bool {
        self.inner.is_process_local()
    }
    fn durability(&self) -> crate::store::Durability {
        self.inner.durability()
    }
    fn set(&self, c: TaskPushNotificationConfig) -> Fut<'_, TaskPushNotificationConfig> {
        self.inner.set(c)
    }
    fn get<'a>(&'a self, t: &'a str, i: &'a str) -> Fut<'a, Option<TaskPushNotificationConfig>> {
        self.inner.get(t, i)
    }
    fn list<'a>(&'a self, t: &'a str) -> Fut<'a, Vec<TaskPushNotificationConfig>> {
        if self.down.load(Ordering::SeqCst) {
            return Box::pin(async { Err(A2aError::internal("the config store is down")) });
        }
        self.inner.list(t)
    }
    fn delete<'a>(&'a self, t: &'a str, i: &'a str) -> Fut<'a, ()> {
        self.inner.delete(t, i)
    }
    fn isolates_tenants(&self) -> bool {
        self.inner.isolates_tenants()
    }
    fn count(&self) -> Fut<'_, Option<usize>> {
        self.inner.count()
    }
}

/// Nothing of task `t` is stored past `Working`, reserved, or owed.
async fn nothing_kept(tasks: &Arc<dyn TaskStore>, outbox: &Arc<dyn PushOutbox>, what: &str) {
    assert_eq!(stored_state(tasks).await, TaskState::Working, "{what}");
    let held = outbox.held_for_task("", None, "t").await.unwrap();
    assert!(held.is_empty(), "{what}: reserved {held:?}");
    assert_eq!(outbox.pending().await.unwrap(), 0, "{what}: rows owed");
}

async fn configs_down_on(
    tasks: Arc<dyn TaskStore>,
    configs: Arc<dyn PushConfigStore>,
    outbox: Arc<dyn PushOutbox>,
) {
    // One deadline for the whole call, not one per wait.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let configs = Arc::new(Down {
        inner: configs,
        down: AtomicBool::new(false),
    });
    configs
        .set(TaskPushNotificationConfig::new("t", "https://example.com/hook").with_id("cfg"))
        .await
        .expect("config");
    tasks.save(&task(TaskState::Working)).await.expect("seed");
    let flaky = Arc::new(Flaky::new(Arc::clone(&outbox)));
    let limits = HandlerLimits::default().with_store_write_retry(Duration::from_millis(200));
    let (seen_tx, mut seen) = mpsc::unbounded_channel();
    let lanes_until = |stops: &CancellationToken| {
        let as_dyn = Arc::clone(&configs) as Arc<dyn PushConfigStore>;
        durable_lanes(&tasks, as_dyn, &flaky, seen_tx.clone(), stops, &limits)
    };
    configs.down.store(true, Ordering::SeqCst);

    // An event waits for its configs; a shutdown ends the wait.
    let stops = CancellationToken::new();
    let lanes = lanes_until(&stops);
    let first = spawn_processor(&tasks, &lanes, &limits, status(1, TaskState::InputRequired));
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!first.is_finished(), "did not wait for its configs");
    nothing_kept(&tasks, &outbox, "while the configs are down").await;
    stops.cancel();
    tokio::time::timeout_at(deadline, first)
        .await
        .expect("went on waiting after the shutdown")
        .unwrap();
    nothing_kept(&tasks, &outbox, "at the shutdown").await;

    // The replica that takes over: a canceled ending waits too.
    let stops = CancellationToken::new();
    let lanes = lanes_until(&stops);
    let ending = spawn_processor(&tasks, &lanes, &limits, status(2, TaskState::Canceled));
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(
        !ending.is_finished(),
        "the ending did not wait for its configs"
    );
    nothing_kept(&tasks, &outbox, "the ending, while the configs are down").await;
    configs.down.store(false, Ordering::SeqCst);
    tokio::time::timeout_at(deadline, ending)
        .await
        .expect("the ending was never stored once the configs could be read")
        .unwrap();
    assert_eq!(stored_state(&tasks).await, TaskState::Canceled);
    let delivered = tokio::time::timeout_at(deadline, seen.recv())
        .await
        .expect("the ending was never delivered")
        .unwrap();
    assert_eq!(delivered.state, Some(TaskState::Canceled));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        seen.try_recv().is_err(),
        "delivered more than once, or the first event"
    );
    assert_eq!(outbox.pending().await.unwrap(), 0, "rows left owed");
    stops.cancel();
}

#[tokio::test]
async fn sqlite_under_durable_production_a_config_store_down_holds_events_and_endings() {
    let path = std::env::temp_dir().join(format!("a2a-x45c-{}.db", uuid::Uuid::new_v4()));
    let url = format!("sqlite:{}?mode=rwc", path.display());
    let tasks = Arc::new(crate::store::SqliteTaskStore::new(&url).await.unwrap());
    let configs = Arc::new(crate::push::SqlitePushConfigStore::new(&url).await.unwrap());
    let outbox = Arc::new(crate::push::SqlitePushOutbox::new(&url).await.unwrap());
    configs_down_on(tasks, configs, outbox).await;
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_under_durable_production_a_config_store_down_holds_events_and_endings() {
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let schema = format!("a2a_x45c_{}", uuid::Uuid::new_v4().simple());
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
    configs_down_on(tasks, configs, outbox).await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&admin)
        .await
        .unwrap();
}
