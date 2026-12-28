// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Unit tests for `save_status_delta`, CRUD basics, `insert_if_absent`, and `count`.

use super::*;
use a2a_protocol_types::task::{ContextId, TaskState, TaskStatus};
use std::time::Duration;

/// Helper to create a task with the given ID and state.
pub(super) fn make_task(id: &str, state: TaskState) -> Task {
    Task::new(
        TaskId::new(id),
        ContextId::new("ctx-default"),
        TaskStatus::new(state),
    )
}

/// Helper to create a task with a specific context ID.
pub(super) fn make_task_with_ctx(id: &str, ctx: &str, state: TaskState) -> Task {
    Task::new(TaskId::new(id), ContextId::new(ctx), TaskStatus::new(state))
}

// ── save_status_delta ────────────────────────────────────────────────
//
// The contract in `TaskStore::save_status_delta` is that the store ends
// up holding exactly what `save` would have left it holding. Each of
// these names one way an in-place edit could fail to and does not.

/// The status moves and nothing else does.
///
/// The whole reason the method exists is that history is expensive to
/// carry, so a delta that silently dropped it would be fast and wrong.
#[tokio::test]
async fn a_status_delta_moves_the_status_and_keeps_the_rest() {
    let store = InMemoryTaskStore::new();
    let mut task = make_task("t-delta", TaskState::Working);
    task.history = Some(vec![
        a2a_protocol_types::message::Message::user_text("m-1", "first"),
        a2a_protocol_types::message::Message::user_text("m-2", "second"),
    ]);
    task.metadata = Some(serde_json::json!({"keep": true}));
    store.save(&task).await.expect("seed");

    let mut next = task.clone();
    next.status = TaskStatus::with_timestamp(TaskState::Completed);
    // Deliberately not carrying the rest: the delta must read it from
    // what is stored, not from what the caller happened to pass.
    next.history = None;
    next.metadata = None;
    store.save_status_delta(&next).await.expect("delta");

    let stored = store
        .get(&TaskId::new("t-delta"))
        .await
        .expect("get")
        .expect("present");
    assert_eq!(
        stored.status.state,
        TaskState::Completed,
        "the status is the one field a status delta must move"
    );
    assert_eq!(
        stored.history.as_ref().map(Vec::len),
        Some(2),
        "history is what `save` would have kept, so the delta must keep it"
    );
    assert_eq!(
        stored.metadata,
        Some(serde_json::json!({"keep": true})),
        "metadata is not the caller's to drop by omitting it"
    );
}

/// The record moves in the ordering, because §3.1.4 orders by status
/// timestamp and a status delta changes exactly that.
///
/// An in-place edit that skipped the re-key would leave `list` — and so
/// `find_task_by_context`, which every send calls — answering with a
/// stale order.
#[tokio::test]
async fn a_status_delta_re_keys_the_ordering() {
    let store = InMemoryTaskStore::new();
    store
        .save(&make_task_with_ctx(
            "older",
            "ctx-order",
            TaskState::Working,
        ))
        .await
        .expect("seed older");
    store
        .save(&make_task_with_ctx(
            "newer",
            "ctx-order",
            TaskState::Working,
        ))
        .await
        .expect("seed newer");

    let params = ListTasksParams::new().with_context_id("ctx-order".to_owned());
    let before = store.list(&params).await.expect("list");
    assert_eq!(
        before.tasks.first().map(|t| t.id.0.as_str()),
        Some("newer"),
        "most recently updated first, before any delta"
    );

    let mut moved = make_task_with_ctx("older", "ctx-order", TaskState::Working);
    moved.status = TaskStatus::with_timestamp(TaskState::Completed);
    store.save_status_delta(&moved).await.expect("delta");

    let after = store.list(&params).await.expect("list");
    assert_eq!(
        after.tasks.first().map(|t| t.id.0.as_str()),
        Some("older"),
        "a status delta changes the status timestamp, so the record has to \
         move to the front exactly as a full save would have moved it"
    );
    assert_eq!(
        after.tasks.len(),
        2,
        "re-keying must not lose or duplicate the record"
    );
}

/// A status delta paces the TTL sweep exactly as a save does.
///
/// `should_evict` advances a write counter, and the TTL pass fires every
/// `eviction_interval` writes. Both of this store's memory bounds run off
/// that counter, so a delta that skipped it would make every transition it
/// replaces invisible to eviction — and a deployment whose writes are
/// mostly transitions would sweep expired tasks more and more rarely the
/// better this method worked.
#[tokio::test]
async fn a_status_delta_still_paces_the_eviction_sweep() {
    let store = InMemoryTaskStore::with_config(TaskStoreConfig {
        max_capacity: None,
        task_ttl: Some(Duration::from_millis(1)),
        parked_task_ttl: None,
        eviction_interval: 1,
        max_page_size: 100,
        max_events_per_task: Some(8),
        idempotency_key_ttl: None,
        max_idempotency_keys: None,
        max_held_events_factor: None,
    });
    store
        .save(&make_task("expired", TaskState::Completed))
        .await
        .expect("seed the task that should be swept");
    let live = make_task("live", TaskState::Working);
    store.save(&live).await.expect("seed the live task");

    tokio::time::sleep(Duration::from_millis(10)).await;

    // The only write from here on is a status delta. If it does not pace
    // the sweep, nothing ever collects the expired task.
    let mut moved = live.clone();
    moved.status = TaskStatus::with_timestamp(TaskState::Working);
    store.save_status_delta(&moved).await.expect("delta");
    // The sweep runs outside the write lock, so give it a turn.
    tokio::time::sleep(Duration::from_millis(50)).await;

    assert!(
        store
            .get(&TaskId::new("expired"))
            .await
            .expect("get")
            .is_none(),
        "a status delta must advance the eviction counter as a save does; \
         the expired terminal task is still here, so it did not"
    );
    assert!(
        store
            .get(&TaskId::new("live"))
            .await
            .expect("get")
            .is_some(),
        "the sweep must take the expired task and leave the live one"
    );
}

/// A delta for a task the store does not hold falls back to saving it.
///
/// The alternative is dropping a transition, which is the one outcome
/// worse than a slow one.
#[tokio::test]
async fn a_status_delta_for_an_absent_task_falls_back_to_a_save() {
    let store = InMemoryTaskStore::new();
    let task = make_task("t-absent", TaskState::Completed);

    store.save_status_delta(&task).await.expect("delta");

    let stored = store
        .get(&TaskId::new("t-absent"))
        .await
        .expect("get")
        .expect("the fallback must have inserted it");
    assert_eq!(stored.status.state, TaskState::Completed);
}

/// The task's event log survives a status delta.
///
/// `StoreData::insert` carries the log across a replace on purpose; an
/// in-place edit that rebuilt the entry would be the one path that did
/// not, and the log is what a resuming subscriber reads.
#[tokio::test]
async fn a_status_delta_keeps_the_event_log() {
    let store = InMemoryTaskStore::new();
    let task = make_task("t-log", TaskState::Working);
    store.save(&task).await.expect("seed");
    let event = a2a_protocol_types::events::StreamResponse::StatusUpdate(
        a2a_protocol_types::events::TaskStatusUpdateEvent::new(
            task.id.clone(),
            task.context_id.clone(),
            TaskStatus::new(TaskState::Working),
        ),
    );
    store
        .append_event(&task.id, 1, &event)
        .await
        .expect("append");

    let mut next = task.clone();
    next.status = TaskStatus::with_timestamp(TaskState::Completed);
    store.save_status_delta(&next).await.expect("delta");

    let read = store
        .read_events(&task.id, 0, 10)
        .await
        .expect("read events");
    assert_eq!(
        read.len(),
        1,
        "the log is the record of what the agent emitted; a status delta \
         is not an event and must not clear it"
    );
}

// ── CRUD basics ──────────────────────────────────────────────────────

#[tokio::test]
async fn save_and_get_returns_task() {
    let store = InMemoryTaskStore::new();
    let task = make_task("t1", TaskState::Submitted);
    store.save(&task).await.unwrap();

    let fetched = store.get(&TaskId::new("t1")).await.unwrap();
    assert!(fetched.is_some(), "saved task should be retrievable");
    assert_eq!(fetched.unwrap().id, task.id);
}

#[tokio::test]
async fn get_nonexistent_returns_none() {
    let store = InMemoryTaskStore::new();
    let result = store.get(&TaskId::new("no-such-task")).await.unwrap();
    assert!(result.is_none(), "missing task should return None");
}

#[tokio::test]
async fn save_overwrites_existing_task() {
    let store = InMemoryTaskStore::new();
    store
        .save(&make_task("t1", TaskState::Submitted))
        .await
        .unwrap();
    store
        .save(&make_task("t1", TaskState::Working))
        .await
        .unwrap();

    let fetched = store.get(&TaskId::new("t1")).await.unwrap().unwrap();
    assert_eq!(
        fetched.status.state,
        TaskState::Working,
        "save should overwrite existing task"
    );
}

#[tokio::test]
async fn delete_removes_task() {
    let store = InMemoryTaskStore::new();
    store
        .save(&make_task("t1", TaskState::Submitted))
        .await
        .unwrap();
    store.delete(&TaskId::new("t1")).await.unwrap();

    let result = store.get(&TaskId::new("t1")).await.unwrap();
    assert!(result.is_none(), "deleted task should no longer exist");
}

#[tokio::test]
async fn delete_nonexistent_is_ok() {
    let store = InMemoryTaskStore::new();
    // Should not error even though the task does not exist.
    store.delete(&TaskId::new("ghost")).await.unwrap();
}

// ── insert_if_absent ─────────────────────────────────────────────────

#[tokio::test]
async fn insert_if_absent_inserts_new_task() {
    let store = InMemoryTaskStore::new();
    let inserted = store
        .insert_if_absent(&make_task("t1", TaskState::Submitted))
        .await
        .unwrap();
    assert!(inserted, "first insert should succeed");

    let fetched = store.get(&TaskId::new("t1")).await.unwrap();
    assert!(fetched.is_some());
}

#[tokio::test]
async fn insert_if_absent_rejects_duplicate() {
    let store = InMemoryTaskStore::new();
    store
        .insert_if_absent(&make_task("t1", TaskState::Submitted))
        .await
        .unwrap();

    let second = store
        .insert_if_absent(&make_task("t1", TaskState::Working))
        .await
        .unwrap();
    assert!(!second, "duplicate insert should return false");

    // Original task should be unchanged.
    let fetched = store.get(&TaskId::new("t1")).await.unwrap().unwrap();
    assert_eq!(
        fetched.status.state,
        TaskState::Submitted,
        "original task should not be overwritten by insert_if_absent"
    );
}

// ── count ────────────────────────────────────────────────────────────

#[tokio::test]
async fn count_empty_store() {
    let store = InMemoryTaskStore::new();
    assert_eq!(store.count().await.unwrap(), 0);
}

#[tokio::test]
async fn count_reflects_saves_and_deletes() {
    let store = InMemoryTaskStore::new();
    store
        .save(&make_task("t1", TaskState::Submitted))
        .await
        .unwrap();
    store
        .save(&make_task("t2", TaskState::Working))
        .await
        .unwrap();
    assert_eq!(store.count().await.unwrap(), 2);

    store.delete(&TaskId::new("t1")).await.unwrap();
    assert_eq!(store.count().await.unwrap(), 1);
}
