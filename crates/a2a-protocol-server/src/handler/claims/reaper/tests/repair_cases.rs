// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The cases of `repair.rs`, each on SQLite and on PostgreSQL (the latter
//! `#[ignore]`d behind `A2A_TEST_POSTGRES_URL`): a repair that fails keeps
//! its marker, and the next look completes the ending.

#![cfg(feature = "sqlite")]

#[cfg(feature = "postgres")]
use std::sync::Arc;
use std::sync::atomic::Ordering;

use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::task::TaskState;

use super::remove_sqlite;
#[cfg(feature = "postgres")]
use super::repair::rig_on;
use super::repair::{Fault, Rig, rig, rig_from};

/// [`rig_with`] over a PostgreSQL store in a schema of its own, which the
/// caller drops with [`drop_pg_schema`] (`A2A_TEST_POSTGRES_URL`).
#[cfg(feature = "postgres")]
pub(super) async fn pg_rig_with(state: TaskState, left_claim: bool) -> (Rig, String) {
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let schema = format!("a2a_repair_{}", uuid::Uuid::new_v4().simple());
    let admin = sqlx::PgPool::connect(&url).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .unwrap();
    let sep = if url.contains('?') { '&' } else { '?' };
    let store = crate::store::PostgresTaskStore::new(&format!(
        "{url}{sep}options=-c%20search_path%3D{schema}"
    ))
    .await
    .unwrap();
    let path = std::env::temp_dir().join(format!("a2a-unused-{schema}"));
    (
        rig_on(Arc::new(store), path, state, left_claim).await,
        schema,
    )
}

/// Drops a schema [`pg_rig_with`] made.
#[cfg(feature = "postgres")]
pub(super) async fn drop_pg_schema(schema: &str) {
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let admin = sqlx::PgPool::connect(&url).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&admin)
        .await
        .unwrap();
}

async fn a_repair_that_cannot_read_the_task_keeps_its_marker_on(rig: Rig) {
    *rig.store.fault.lock().unwrap() = Some(Fault::TaskRead);
    rig.reaper.look().await;
    rig.repaired_on_the_next_look().await;
}

#[tokio::test]
async fn a_repair_that_cannot_read_the_task_keeps_its_marker() {
    let rig = rig().await;
    let path = rig.path.clone();
    a_repair_that_cannot_read_the_task_keeps_its_marker_on(rig).await;
    remove_sqlite(&path);
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_repair_that_cannot_read_the_task_keeps_its_marker() {
    let (rig, schema) = pg_rig_with(TaskState::Canceled, true).await;
    a_repair_that_cannot_read_the_task_keeps_its_marker_on(rig).await;
    drop_pg_schema(&schema).await;
}

async fn a_repair_that_cannot_read_the_log_keeps_its_marker_on(rig: Rig) {
    *rig.store.fault.lock().unwrap() = Some(Fault::LogRead);
    rig.reaper.look().await;
    rig.repaired_on_the_next_look().await;
}

#[tokio::test]
async fn a_repair_that_cannot_read_the_log_keeps_its_marker() {
    let rig = rig().await;
    let path = rig.path.clone();
    a_repair_that_cannot_read_the_log_keeps_its_marker_on(rig).await;
    remove_sqlite(&path);
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_repair_that_cannot_read_the_log_keeps_its_marker() {
    let (rig, schema) = pg_rig_with(TaskState::Canceled, true).await;
    a_repair_that_cannot_read_the_log_keeps_its_marker_on(rig).await;
    drop_pg_schema(&schema).await;
}

async fn a_repair_whose_append_fails_keeps_its_marker_on(rig: Rig) {
    *rig.store.fault.lock().unwrap() = Some(Fault::Append);
    rig.reaper.look().await;
    rig.repaired_on_the_next_look().await;
}

#[tokio::test]
async fn a_repair_whose_append_fails_keeps_its_marker() {
    let rig = rig().await;
    let path = rig.path.clone();
    a_repair_whose_append_fails_keeps_its_marker_on(rig).await;
    remove_sqlite(&path);
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_repair_whose_append_fails_keeps_its_marker() {
    let (rig, schema) = pg_rig_with(TaskState::Canceled, true).await;
    a_repair_whose_append_fails_keeps_its_marker_on(rig).await;
    drop_pg_schema(&schema).await;
}

/// N06: the configs are unreadable past their retries, so no outbox row is
/// written; the ending is not logged and the marker is kept, and the webhook
/// is told once they can be read.
async fn a_repair_whose_deliveries_are_not_durably_queued_keeps_its_marker_on(rig: Rig) {
    rig.configs.down.store(true, Ordering::SeqCst);
    rig.reaper.look().await;
    assert!(
        rig.configs.reads.load(Ordering::SeqCst) >= 1,
        "the configs were not asked"
    );
    assert_eq!(rig.sent.0.lock().unwrap().len(), 0);
    rig.configs.down.store(false, Ordering::SeqCst);
    rig.repaired_on_the_next_look().await;
}

#[tokio::test]
async fn a_repair_whose_deliveries_are_not_durably_queued_keeps_its_marker() {
    let rig = rig().await;
    let path = rig.path.clone();
    a_repair_whose_deliveries_are_not_durably_queued_keeps_its_marker_on(rig).await;
    remove_sqlite(&path);
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_repair_whose_deliveries_are_not_durably_queued_keeps_its_marker() {
    let (rig, schema) = pg_rig_with(TaskState::Canceled, true).await;
    a_repair_whose_deliveries_are_not_durably_queued_keeps_its_marker_on(rig).await;
    drop_pg_schema(&schema).await;
}

/// A task its replica left running is failed by the reaper, which then
/// releases its own claim: nothing is owed once the ending is logged and its
/// webhook queued.
async fn a_task_left_running_and_failed_cleanly_releases_the_claim_on(rig: Rig) {
    rig.reaper.look().await;
    let logged = rig.ending().await;
    assert_eq!(logged.len(), 1, "the ending is appended once: {logged:?}");
    assert!(matches!(
        &logged[0].event,
        StreamResponse::StatusUpdate(e) if e.status.state == TaskState::Failed
    ));
    assert!(
        rig.claim_free().await,
        "an ending that is logged and queued keeps no claim"
    );
}

#[tokio::test]
async fn a_task_left_running_and_failed_cleanly_releases_the_claim() {
    let rig = rig_from(TaskState::Working).await;
    let path = rig.path.clone();
    a_task_left_running_and_failed_cleanly_releases_the_claim_on(rig).await;
    remove_sqlite(&path);
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_task_left_running_and_failed_cleanly_releases_the_claim() {
    let (rig, schema) = pg_rig_with(TaskState::Working, true).await;
    a_task_left_running_and_failed_cleanly_releases_the_claim_on(rig).await;
    drop_pg_schema(&schema).await;
}

/// The same, with the ending's append failing: the task is stored `failed`
/// but its ending is owed, so the claim is kept, and the next look completes
/// the ending of the now finished task.
async fn a_task_left_running_whose_ending_append_fails_keeps_the_claim_on(rig: Rig) {
    *rig.store.fault.lock().unwrap() = Some(Fault::Append);
    rig.reaper.look().await;
    rig.repaired_on_the_next_look().await;
}

#[tokio::test]
async fn a_task_left_running_whose_ending_append_fails_keeps_the_claim() {
    let rig = rig_from(TaskState::Working).await;
    let path = rig.path.clone();
    a_task_left_running_whose_ending_append_fails_keeps_the_claim_on(rig).await;
    remove_sqlite(&path);
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_task_left_running_whose_ending_append_fails_keeps_the_claim() {
    let (rig, schema) = pg_rig_with(TaskState::Working, true).await;
    a_task_left_running_whose_ending_append_fails_keeps_the_claim_on(rig).await;
    drop_pg_schema(&schema).await;
}
