// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What a run does when the store did not take one of its writes (register
//! X-10): an update it does not hold stops the run and fails the task, and an
//! ending nothing stored is left owed, so the turn's claim stays for the
//! reaper. `outage_tests`' store, split out for length.

use std::time::Duration;

use a2a_protocol_types::task::{TaskId, TaskState};
use tokio_util::sync::CancellationToken;

use super::outage_tests::{Outage, RETRY, limits, processor};
use super::tests::{Fixture, artifact, status};
use crate::handler::event_processing::end_status::NOT_STORED;
use crate::handler::event_processing::owing_ending;
#[cfg(any(feature = "sqlite", feature = "postgres"))]
use crate::store::TaskStore;

/// An update the store did not take, after the whole budget: what the executor
/// emits next would build on a task the store does not hold, so the executor
/// is stopped, nothing after it is written (an ending included), and the task
/// is failed once the store returns. Until 2026-12-03 the run went on without
/// the update, and a later `completed` was stored over a task that lacked it.
#[tokio::test(start_paused = true)]
async fn a_lost_update_stops_the_run_and_fails_the_task() {
    let f = Fixture::new(TaskState::Working).await;
    let store = Outage::new().await;
    let (limits, down) = limits();
    let shutdown = CancellationToken::new();
    let id = TaskId::new("t");
    let mut run = processor(&id, &store, &f, &limits, &down, &shutdown);

    store.set_down(true);
    run.handle(Ok(artifact(1))).await;
    assert!(f.cancel.is_cancelled(), "the executor is stopped");

    store.set_down(false);
    run.handle(Ok(artifact(2))).await;
    run.handle(Ok(status(3, TaskState::Completed))).await;
    let ((), owed) = owing_ending(run.close_out()).await;

    let stored = store.inner.get(&id).await.expect("read").expect("stored");
    assert_eq!(stored.status.state, TaskState::Failed, "not `completed`");
    let note = stored.status.message.expect("a message on the failure");
    assert!(
        note.text().is_some_and(|t| t.contains(NOT_STORED)),
        "{:?}",
        note.text()
    );
    assert!(
        stored.artifacts.is_none_or(|a| a.is_empty()),
        "nothing after the lost update was written"
    );
    let logged = store.logged().await;
    assert_eq!(
        logged,
        vec![4],
        "nothing after it is logged, and the failure is past every position \
         a subscriber saw"
    );
    assert!(
        !owed,
        "the failure was stored: nothing is left to the reaper"
    );
    assert_eq!(f.pushed().await, vec![TaskState::Failed], "and told, once");
}

/// The store is still down when the run closes out: the `failed` status is
/// not stored either, and the ending is left owed rather than the claim
/// released over a task that nothing will end.
#[tokio::test(start_paused = true)]
async fn a_lost_update_whose_failure_cannot_be_stored_leaves_the_ending_owed() {
    let f = Fixture::new(TaskState::Working).await;
    let store = Outage::new().await;
    let (limits, down) = limits();
    let shutdown = CancellationToken::new();
    let id = TaskId::new("t");
    let mut run = processor(&id, &store, &f, &limits, &down, &shutdown);

    store.set_down(true);
    run.handle(Ok(artifact(1))).await;
    shutdown.cancel();
    let ((), owed) = tokio::time::timeout(10 * RETRY, owing_ending(run.close_out()))
        .await
        .expect("the close-out returns");

    assert!(owed, "the ending is the reaper's");
    assert_eq!(store.state().await, TaskState::Working);
    assert_eq!(
        f.pushed().await,
        vec![],
        "nobody is told of an unstored ending"
    );
}

/// An ending the store answered with an error (it is up, and did not take
/// it) is left owed: it is not written again (that would spin), and until
/// 2026-12-03 the turn's claim was released with the task still running.
#[tokio::test(start_paused = true)]
async fn an_ending_the_store_answered_with_an_error_is_left_owed() {
    let f = Fixture::new(TaskState::Working).await;
    let store = Outage::new().await;
    let (limits, down) = limits();
    let shutdown = CancellationToken::new();
    let id = TaskId::new("t");
    let mut run = processor(&id, &store, &f, &limits, &down, &shutdown);

    store
        .answers
        .store(true, std::sync::atomic::Ordering::SeqCst);
    store.set_down(true);
    let ((), owed) = owing_ending(Box::pin(async {
        run.handle(Ok(status(1, TaskState::Completed))).await;
        tokio::time::timeout(10 * RETRY, run.close_out())
            .await
            .expect("the close-out returns");
    }))
    .await;

    assert!(owed, "the ending is the reaper's");
    assert_eq!(store.state().await, TaskState::Working);
}

/// A panicked executor's `failed` status the store did not take leaves the
/// ending owed; until 2026-12-03 it left the task running and the claim
/// released.
#[tokio::test(start_paused = true)]
async fn a_panic_whose_failure_was_not_stored_leaves_the_ending_owed() {
    let f = Fixture::new(TaskState::Working).await;
    let store = Outage::new().await;
    let (limits, down) = limits();
    let shutdown = CancellationToken::new();
    let id = TaskId::new("t");
    let mut run = processor(&id, &store, &f, &limits, &down, &shutdown);

    store.set_down(true);
    let ((), owed) = owing_ending(async {
        // Boxed: the close-out it runs is too large a future to hold inline.
        tokio::time::timeout(Duration::from_secs(60), Box::pin(run.executor_panicked()))
            .await
            .expect("returns");
    })
    .await;

    assert!(owed, "the ending is the reaper's");
    assert_eq!(store.state().await, TaskState::Working);
}

#[cfg(any(feature = "sqlite", feature = "postgres"))]
/// [`a_lost_update_stops_the_run_and_fails_the_task`] on a real store: the
/// `failed` status, its message and the log as the database holds them.
async fn a_lost_update_fails_the_task_on(inner: std::sync::Arc<dyn TaskStore>) {
    let f = Fixture::new(TaskState::Working).await;
    let store = Outage::over(inner).await;
    let (limits, down) = limits();
    let shutdown = CancellationToken::new();
    let id = TaskId::new("t");
    let mut run = processor(&id, &store, &f, &limits, &down, &shutdown);

    store.set_down(true);
    run.handle(Ok(artifact(1))).await;
    assert!(f.cancel.is_cancelled(), "the executor is stopped");
    store.set_down(false);
    run.handle(Ok(status(2, TaskState::Completed))).await;
    let ((), owed) = owing_ending(run.close_out()).await;

    let stored = store.inner.get(&id).await.expect("read").expect("stored");
    assert_eq!(stored.status.state, TaskState::Failed);
    let note = stored.status.message.expect("a message on the failure");
    assert!(
        note.text().is_some_and(|t| t.contains(NOT_STORED)),
        "{:?}",
        note.text()
    );
    assert!(stored.artifacts.is_none_or(|a| a.is_empty()));
    let logged = store
        .inner
        .event_log()
        .expect("event log")
        .read_events(&id, 0, 100)
        .await
        .expect("log");
    assert!(
        logged.iter().all(|e| e.seq > 2),
        "neither the lost update nor the ending after it is logged, and the \
         failure is past every position a subscriber saw: {logged:?}"
    );
    assert_eq!(
        logged
            .iter()
            .filter(|e| matches!(&e.event, a2a_protocol_types::events::StreamResponse::StatusUpdate(u) if u.status.state == TaskState::Failed))
            .count(),
        1,
        "the failure is logged once"
    );
    assert!(!owed);
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_a_lost_update_fails_the_task() {
    let path = std::env::temp_dir().join(format!("a2a-x10-{}.db", uuid::Uuid::new_v4()));
    let url = format!("sqlite:{}?mode=rwc", path.display());
    let store = crate::store::SqliteTaskStore::new(&url).await.unwrap();
    Box::pin(a_lost_update_fails_the_task_on(std::sync::Arc::new(store))).await;
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_lost_update_fails_the_task() {
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let schema = format!("a2a_x10_{}", uuid::Uuid::new_v4().simple());
    let admin = sqlx::PgPool::connect(&url).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .unwrap();
    let sep = if url.contains('?') { '&' } else { '?' };
    let scoped = format!("{url}{sep}options=-c%20search_path%3D{schema}");
    let store = crate::store::PostgresTaskStore::new(&scoped).await.unwrap();
    Box::pin(a_lost_update_fails_the_task_on(std::sync::Arc::new(store))).await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&admin)
        .await
        .unwrap();
}
