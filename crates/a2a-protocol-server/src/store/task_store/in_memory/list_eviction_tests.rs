// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Unit tests for cursor pagination, TTL eviction, capacity eviction, and defaults.

use std::time::Duration;

use a2a_protocol_types::task::{TaskState, TaskStatus};

use super::core_tests::{make_task, make_task_with_ctx};
use super::*;

// ── list with pagination ─────────────────────────────────────────────

#[tokio::test]
async fn list_empty_store_returns_empty() {
    let store = InMemoryTaskStore::new();
    let params = ListTasksParams::default();
    let response = store.list(&params).await.unwrap();
    assert_eq!(response.tasks, [] as [a2a_protocol_types::Task; 0]);
    assert_eq!(response.next_page_token, "");
}

#[tokio::test]
async fn list_returns_all_tasks_most_recently_updated_first() {
    let store = InMemoryTaskStore::new();
    // Saved in the order c, a, b — the spec (§3.1.4) requires the most
    // recently updated task first, so the result order is the reverse of
    // insertion (b, a, c), independent of the lexical ID order.
    store
        .save(&make_task("c", TaskState::Submitted))
        .await
        .unwrap();
    store
        .save(&make_task("a", TaskState::Working))
        .await
        .unwrap();
    store
        .save(&make_task("b", TaskState::Completed))
        .await
        .unwrap();

    let params = ListTasksParams::default();
    let response = store.list(&params).await.unwrap();
    let ids: Vec<&str> = response.tasks.iter().map(|t| t.id.0.as_str()).collect();
    assert_eq!(
        ids,
        vec!["b", "a", "c"],
        "tasks should be ordered most-recently-updated first"
    );
}

#[tokio::test]
async fn list_reorders_on_update() {
    // Updating a task must move it to the front of the update order, even
    // though its position in the store map is unchanged (spec §3.1.4).
    let store = InMemoryTaskStore::new();
    store
        .save(&make_task("t1", TaskState::Submitted))
        .await
        .unwrap();
    store
        .save(&make_task("t2", TaskState::Submitted))
        .await
        .unwrap();
    store
        .save(&make_task("t3", TaskState::Submitted))
        .await
        .unwrap();

    // Re-save t1 — it should jump to the front.
    store
        .save(&make_task("t1", TaskState::Working))
        .await
        .unwrap();

    let response = store.list(&ListTasksParams::default()).await.unwrap();
    let ids: Vec<&str> = response.tasks.iter().map(|t| t.id.0.as_str()).collect();
    assert_eq!(
        ids,
        vec!["t1", "t3", "t2"],
        "an updated task must move to the front of the update order"
    );
}

#[tokio::test]
async fn list_pagination_is_stable_across_pages() {
    // Walking every page with a cursor must visit each task exactly once,
    // in strict most-recently-updated-first order, with no gaps or repeats.
    let store = InMemoryTaskStore::new();
    for i in 0..10 {
        store
            .save(&make_task(&format!("t{i:02}"), TaskState::Submitted))
            .await
            .unwrap();
    }

    let mut seen: Vec<String> = Vec::new();
    let mut token: Option<String> = None;
    loop {
        let params = {
            let mut built = ListTasksParams::new().with_page_size(3);
            built.page_token = token.clone();
            built
        };
        let page = store.list(&params).await.unwrap();
        for t in &page.tasks {
            seen.push(t.id.0.clone());
        }
        if page.next_page_token.is_empty() {
            break;
        }
        token = Some(page.next_page_token);
    }

    // Insertion order t00..t09 → most-recent-first is t09..t00.
    let expected: Vec<String> = (0..10).rev().map(|i| format!("t{i:02}")).collect();
    assert_eq!(
        seen, expected,
        "cursor walk must yield every task once in update-order"
    );
}

#[tokio::test]
async fn list_same_instant_updates_have_stable_order() {
    // Even if two saves land in the same wall-clock instant, the monotonic
    // `seq` gives a total order, so pagination never drops or duplicates a
    // task. Save many tasks as fast as possible (no sleeps).
    let store = InMemoryTaskStore::new();
    for i in 0..100 {
        store
            .save(&make_task(&format!("t{i:03}"), TaskState::Submitted))
            .await
            .unwrap();
    }

    let mut seen = std::collections::HashSet::new();
    let mut token: Option<String> = None;
    let mut last_key: Option<super::OrderKey> = None;
    loop {
        let params = {
            let mut built = ListTasksParams::new().with_page_size(7);
            built.page_token = token.clone();
            built
        };
        let page = store.list(&params).await.unwrap();
        for t in &page.tasks {
            assert!(seen.insert(t.id.0.clone()), "task {} seen twice", t.id.0);
        }
        if page.next_page_token.is_empty() {
            break;
        }
        // The cursor (an order key) must strictly decrease as we page
        // downward.
        let tok_key = super::decode_order_key(&page.next_page_token)
            .expect("cursor must be a valid millis:seq order key");
        if let Some(prev) = last_key {
            assert!(tok_key < prev, "cursor must strictly decrease");
        }
        last_key = Some(tok_key);
        token = Some(page.next_page_token);
    }
    assert_eq!(seen.len(), 100, "every task must be visited exactly once");
}

/// Helper: a task whose status carries an explicit ISO 8601 timestamp.
fn make_task_with_ts(id: &str, state: TaskState, ts: &str) -> Task {
    let mut task = make_task(id, state);
    task.status = TaskStatus::new(state).at(ts.to_owned());
    task
}

/// §3.1.4: list is sorted by status timestamp descending — NOT by write
/// order. Tasks saved out of chronological order must come back in
/// timestamp order.
#[tokio::test]
async fn list_orders_by_status_timestamp_not_write_order() {
    let store = InMemoryTaskStore::new();
    // Write order: middle, newest, oldest.
    store
        .save(&make_task_with_ts(
            "middle",
            TaskState::Working,
            "2026-01-02T00:00:00.000Z",
        ))
        .await
        .unwrap();
    store
        .save(&make_task_with_ts(
            "newest",
            TaskState::Working,
            "2026-01-03T00:00:00.000Z",
        ))
        .await
        .unwrap();
    store
        .save(&make_task_with_ts(
            "oldest",
            TaskState::Working,
            "2026-01-01T00:00:00.000Z",
        ))
        .await
        .unwrap();

    let page = store.list(&ListTasksParams::default()).await.unwrap();
    let ids: Vec<&str> = page.tasks.iter().map(|t| t.id.0.as_str()).collect();
    assert_eq!(
        ids,
        vec!["newest", "middle", "oldest"],
        "list must sort by status timestamp descending"
    );
}

/// A re-save that does not change the status timestamp (e.g. an artifact
/// append) must NOT bump the task to the front of the list.
#[tokio::test]
async fn list_resave_without_status_change_keeps_position() {
    let store = InMemoryTaskStore::new();
    store
        .save(&make_task_with_ts(
            "older",
            TaskState::Working,
            "2026-01-01T00:00:00.000Z",
        ))
        .await
        .unwrap();
    store
        .save(&make_task_with_ts(
            "newer",
            TaskState::Working,
            "2026-01-02T00:00:00.000Z",
        ))
        .await
        .unwrap();

    // Re-save "older" (same status timestamp, e.g. artifact update).
    store
        .save(&make_task_with_ts(
            "older",
            TaskState::Working,
            "2026-01-01T00:00:00.000Z",
        ))
        .await
        .unwrap();

    let page = store.list(&ListTasksParams::default()).await.unwrap();
    let ids: Vec<&str> = page.tasks.iter().map(|t| t.id.0.as_str()).collect();
    assert_eq!(
        ids,
        vec!["newer", "older"],
        "a status-preserving re-save must not reorder the list"
    );
}

/// a2a.proto `status_timestamp_after`: only tasks whose status timestamp
/// is "greater than or equal to" the given instant are returned. Until
/// 2026-10-13 this pinned strictly-after.
#[tokio::test]
async fn list_filters_by_status_timestamp_after() {
    let store = InMemoryTaskStore::new();
    store
        .save(&make_task_with_ts(
            "old",
            TaskState::Completed,
            "2026-01-01T00:00:00.000Z",
        ))
        .await
        .unwrap();
    store
        .save(&make_task_with_ts(
            "boundary",
            TaskState::Working,
            "2026-01-02T00:00:00.000Z",
        ))
        .await
        .unwrap();
    store
        .save(&make_task_with_ts(
            "new",
            TaskState::Working,
            "2026-01-03T00:00:00.000Z",
        ))
        .await
        .unwrap();

    let params = ListTasksParams::new().with_status_timestamp_after("2026-01-02T00:00:00.000Z");
    let page = store.list(&params).await.unwrap();
    let ids: Vec<&str> = page.tasks.iter().map(|t| t.id.0.as_str()).collect();
    assert_eq!(ids, vec!["new", "boundary"], "the boundary is included");

    // Filter combined with context filter.
    let params = ListTasksParams::new()
        .with_context_id("ctx-default")
        .with_status_timestamp_after("2025-12-31T00:00:00.000Z");
    let page = store.list(&params).await.unwrap();
    assert_eq!(page.tasks.len(), 3, "all three are after 2025-12-31");
}

/// Pagination remains stable when statusTimestampAfter is combined with a
/// cursor.
#[tokio::test]
async fn list_status_timestamp_after_with_pagination() {
    let store = InMemoryTaskStore::new();
    for i in 0..10 {
        store
            .save(&make_task_with_ts(
                &format!("t{i}"),
                TaskState::Working,
                &format!("2026-01-01T00:00:{i:02}.000Z"),
            ))
            .await
            .unwrap();
    }

    let mut seen = Vec::new();
    let mut token: Option<String> = None;
    loop {
        let params = {
            let mut built = ListTasksParams::new()
                .with_page_size(2)
                .with_status_timestamp_after("2026-01-01T00:00:04.000Z");
            built.page_token = token;
            built
        };
        let page = store.list(&params).await.unwrap();
        seen.extend(page.tasks.iter().map(|t| t.id.0.clone()));
        if page.next_page_token.is_empty() {
            break;
        }
        token = Some(page.next_page_token);
    }
    assert_eq!(
        seen,
        vec!["t9", "t8", "t7", "t6", "t5", "t4"],
        "filtered pagination must visit exactly the tasks at or after the bound, in order"
    );
}

#[tokio::test]
async fn list_filters_by_context_id() {
    let store = InMemoryTaskStore::new();
    store
        .save(&make_task_with_ctx("t1", "ctx-a", TaskState::Submitted))
        .await
        .unwrap();
    store
        .save(&make_task_with_ctx("t2", "ctx-b", TaskState::Submitted))
        .await
        .unwrap();
    store
        .save(&make_task_with_ctx("t3", "ctx-a", TaskState::Working))
        .await
        .unwrap();

    let params = ListTasksParams::new().with_context_id("ctx-a".to_string());
    let response = store.list(&params).await.unwrap();
    assert_eq!(response.tasks.len(), 2);
    assert!(response.tasks.iter().all(|t| t.context_id.0 == "ctx-a"));
}

#[tokio::test]
async fn list_filters_by_status() {
    let store = InMemoryTaskStore::new();
    store
        .save(&make_task("t1", TaskState::Submitted))
        .await
        .unwrap();
    store
        .save(&make_task("t2", TaskState::Working))
        .await
        .unwrap();
    store
        .save(&make_task("t3", TaskState::Submitted))
        .await
        .unwrap();

    let params = ListTasksParams::new().with_status(TaskState::Submitted);
    let response = store.list(&params).await.unwrap();
    assert_eq!(response.tasks.len(), 2);
}

#[tokio::test]
async fn list_pagination_page_size() {
    let store = InMemoryTaskStore::new();
    for i in 0..5 {
        store
            .save(&make_task(&format!("t{i:02}"), TaskState::Submitted))
            .await
            .unwrap();
    }

    let params = ListTasksParams::new().with_page_size(2);
    let page1 = store.list(&params).await.unwrap();
    assert_eq!(page1.tasks.len(), 2, "first page should have 2 tasks");
    assert!(
        !page1.next_page_token.is_empty(),
        "should have next_page_token when more results exist"
    );

    // Fetch second page using the cursor.
    let params2 = ListTasksParams::new()
        .with_page_size(2)
        .with_page_token(page1.next_page_token);
    let page2 = store.list(&params2).await.unwrap();
    assert_eq!(page2.tasks.len(), 2, "second page should have 2 tasks");

    // Fetch third page (should have 1 remaining task).
    let params3 = ListTasksParams::new()
        .with_page_size(2)
        .with_page_token(page2.next_page_token);
    let page3 = store.list(&params3).await.unwrap();
    assert_eq!(page3.tasks.len(), 1, "third page should have 1 task");
    assert!(
        page3.next_page_token.is_empty(),
        "no more pages after the last task"
    );
}

/// A token this store did not issue is `InvalidParams`, not an empty
/// page (which reads as the end of the listing).
#[tokio::test]
async fn list_invalid_page_token_is_invalid_params() {
    let store = InMemoryTaskStore::new();
    store
        .save(&make_task("t1", TaskState::Submitted))
        .await
        .unwrap();

    for token in [
        "nonexistent-cursor",
        "12",
        "12:x",
        "x:3",
        ":",
        "12:3:4",
        "-",
    ] {
        let params = ListTasksParams::new().with_page_token(token.to_string());
        let err = store.list(&params).await.unwrap_err();
        assert_eq!(
            err.code,
            a2a_protocol_types::error::ErrorCode::InvalidParams,
            "{token}"
        );
    }
}

#[tokio::test]
async fn list_page_size_zero_uses_default() {
    let store = InMemoryTaskStore::new();
    for i in 0..60 {
        store
            .save(&make_task(&format!("t{i:03}"), TaskState::Submitted))
            .await
            .unwrap();
    }

    let params = ListTasksParams::new().with_page_size(0);
    let response = store.list(&params).await.unwrap();
    // Default page size is 50.
    assert_eq!(
        response.tasks.len(),
        50,
        "page_size=0 should use the default of 50"
    );
}

// ── TTL eviction ─────────────────────────────────────────────────────

#[tokio::test]
async fn ttl_eviction_removes_expired_terminal_tasks() {
    let config = TaskStoreConfig {
        max_capacity: None,
        task_ttl: Some(Duration::from_millis(1)),
        parked_task_ttl: None,
        eviction_interval: 1,
        max_page_size: 100,
        max_events_per_task: Some(8),
        idempotency_key_ttl: None,
        max_idempotency_keys: None,
        max_held_events_factor: None,
    };
    let store = InMemoryTaskStore::with_config(config);

    // Save a completed (terminal) task.
    store
        .save(&make_task("terminal", TaskState::Completed))
        .await
        .unwrap();
    // Save a non-terminal task.
    store
        .save(&make_task("active", TaskState::Working))
        .await
        .unwrap();

    // Wait for TTL to expire.
    tokio::time::sleep(Duration::from_millis(10)).await;

    // Trigger eviction via run_eviction.
    store.run_eviction().await;

    assert!(
        store.get(&TaskId::new("terminal")).await.unwrap().is_none(),
        "expired terminal task should be evicted"
    );
    assert!(
        store.get(&TaskId::new("active")).await.unwrap().is_some(),
        "non-terminal task should survive TTL eviction"
    );
}

#[tokio::test]
async fn ttl_eviction_keeps_fresh_terminal_tasks() {
    let config = TaskStoreConfig {
        max_capacity: None,
        task_ttl: Some(Duration::from_secs(3600)),
        parked_task_ttl: None,
        eviction_interval: 1,
        max_page_size: 100,
        max_events_per_task: Some(8),
        idempotency_key_ttl: None,
        max_idempotency_keys: None,
        max_held_events_factor: None,
    };
    let store = InMemoryTaskStore::with_config(config);

    store
        .save(&make_task("t1", TaskState::Completed))
        .await
        .unwrap();
    store.run_eviction().await;

    assert!(
        store.get(&TaskId::new("t1")).await.unwrap().is_some(),
        "fresh terminal task should not be evicted"
    );
}

// ── max capacity eviction ────────────────────────────────────────────

/// `save` does not return with the store over capacity.
///
/// The sweep is awaited inside `save` — it is not spawned — and this is
/// the observable consequence. It is worth a test of its own because the
/// type's documentation asserted the opposite until 2026-08-19 ("runs as a
/// background task", "writers are not blocked"), and an operator sizing a
/// latency budget reads that paragraph, not this module.
///
/// The assertion is deliberately made with no intervening sleep or yield:
/// a spawned sweep would not have run yet.
#[tokio::test]
async fn save_does_not_return_with_the_store_over_capacity() {
    let store = InMemoryTaskStore::with_config(TaskStoreConfig {
        max_capacity: Some(4),
        task_ttl: None,
        parked_task_ttl: None,
        eviction_interval: 0,
        max_page_size: 100,
        max_events_per_task: Some(8),
        idempotency_key_ttl: None,
        max_idempotency_keys: None,
        max_held_events_factor: None,
    });

    for i in 0..4 {
        store
            .save(&make_task(&format!("t{i}"), TaskState::Completed))
            .await
            .unwrap();
    }
    assert_eq!(store.count().await.unwrap(), 4, "filled to capacity");

    store
        .save(&make_task("overflow", TaskState::Completed))
        .await
        .unwrap();
    assert_eq!(
        store.count().await.unwrap(),
        4,
        "the write that goes over capacity pays for the sweep before it returns"
    );
}

#[tokio::test]
async fn max_capacity_eviction_removes_oldest_terminal_tasks() {
    let config = TaskStoreConfig {
        max_capacity: Some(2),
        task_ttl: None,
        parked_task_ttl: None,
        eviction_interval: 1,
        max_page_size: 100,
        max_events_per_task: Some(8),
        idempotency_key_ttl: None,
        max_idempotency_keys: None,
        max_held_events_factor: None,
    };
    let store = InMemoryTaskStore::with_config(config);

    // Save 3 completed tasks; the oldest should be evicted when capacity is exceeded.
    store
        .save(&make_task("oldest", TaskState::Completed))
        .await
        .unwrap();
    // Small sleep to ensure ordering by last_updated.
    tokio::time::sleep(Duration::from_millis(2)).await;
    store
        .save(&make_task("middle", TaskState::Completed))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(2)).await;
    store
        .save(&make_task("newest", TaskState::Completed))
        .await
        .unwrap();

    // The third save triggers should_evict (over max_capacity). No sleep:
    // the sweep is awaited inside `save`, so it has already happened. The
    // 10ms sleep that used to be here, and the comment calling it "the
    // maybe_evict background task", described a design this store does not
    // have — see the type's docs. Removing it makes the test assert the
    // property that matters, which is that `save` does not return over
    // capacity.
    assert!(
        store.get(&TaskId::new("oldest")).await.unwrap().is_none(),
        "oldest terminal task should be evicted when over capacity"
    );
    assert_eq!(
        store.count().await.unwrap(),
        2,
        "store should be back at max capacity"
    );
}

#[tokio::test]
async fn capacity_eviction_prefers_terminal_tasks() {
    let config = TaskStoreConfig {
        max_capacity: Some(2),
        task_ttl: None,
        parked_task_ttl: None,
        eviction_interval: 1,
        max_page_size: 100,
        max_events_per_task: Some(8),
        idempotency_key_ttl: None,
        max_idempotency_keys: None,
        max_held_events_factor: None,
    };
    let store = InMemoryTaskStore::with_config(config);

    // 1 active + 1 terminal, then add a third.
    store
        .save(&make_task("active", TaskState::Working))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(2)).await;
    store
        .save(&make_task("done", TaskState::Completed))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(2)).await;
    store
        .save(&make_task("new", TaskState::Submitted))
        .await
        .unwrap();

    tokio::time::sleep(Duration::from_millis(10)).await;

    assert!(
        store.get(&TaskId::new("active")).await.unwrap().is_some(),
        "non-terminal task should survive capacity eviction"
    );
    assert!(
        store.get(&TaskId::new("done")).await.unwrap().is_none(),
        "terminal task should be evicted first"
    );
}

// ── capacity eviction fallback to non-terminal ────────────────────────

#[tokio::test]
async fn capacity_eviction_falls_back_to_non_terminal_when_needed() {
    let config = TaskStoreConfig {
        max_capacity: Some(2),
        task_ttl: None,
        parked_task_ttl: None,
        eviction_interval: 1,
        max_page_size: 100,
        max_events_per_task: Some(8),
        idempotency_key_ttl: None,
        max_idempotency_keys: None,
        max_held_events_factor: None,
    };
    let store = InMemoryTaskStore::with_config(config);

    // 3 non-terminal tasks — eviction must evict oldest non-terminal
    // to enforce the hard capacity limit.
    store
        .save(&make_task("oldest-active", TaskState::Working))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(2)).await;
    store
        .save(&make_task("middle-active", TaskState::Submitted))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(2)).await;
    store
        .save(&make_task("newest-active", TaskState::Working))
        .await
        .unwrap();

    tokio::time::sleep(Duration::from_millis(10)).await;

    assert!(
        store
            .get(&TaskId::new("oldest-active"))
            .await
            .unwrap()
            .is_none(),
        "oldest non-terminal task should be evicted as fallback"
    );
    assert_eq!(
        store.count().await.unwrap(),
        2,
        "store should be at max capacity after fallback eviction"
    );
}

// ── Config defaults ──────────────────────────────────────────────────

/// Covers lines 74-76 (`InMemoryTaskStore` Default impl).
#[test]
fn default_creates_new_store() {
    let store = InMemoryTaskStore::default();
    // Default should be equivalent to InMemoryTaskStore::new().
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let count = rt.block_on(store.count()).unwrap();
    assert_eq!(count, 0, "default store should be empty");
}

#[test]
fn default_config_has_expected_values() {
    let cfg = TaskStoreConfig::default();
    assert_eq!(cfg.max_capacity, Some(10_000));
    assert_eq!(cfg.task_ttl, Some(Duration::from_secs(3600)));
    assert_eq!(cfg.eviction_interval, 64);
    assert_eq!(cfg.max_page_size, 1000);
}

/// Kills `replace now_unix_millis -> i64` with `0`, `1` and `-1`.
///
/// This is the order-key fallback for tasks whose status carries no
/// parseable timestamp. A constant still produces a *usable* key — the
/// `seq` component keeps ordering stable — so pagination tests pass with
/// the clock stuck at the epoch, and every one of the three constants
/// survived. What a constant destroys is the key's meaning: two tasks
/// stored an hour apart become indistinguishable in time, and a key
/// minted now sorts before every task that already carries a real
/// timestamp.
///
/// Asserting the value is a plausible wall-clock reading is what
/// separates them. The lower bound is a fixed past instant rather than a
/// second `SystemTime::now()` call, so the test cannot pass by comparing
/// a mutated clock against itself.
#[test]
fn now_unix_millis_returns_a_real_wall_clock_reading() {
    /// 2023-01-01T00:00:00Z. Any date comfortably in the past works; this
    /// one predates the project and postdates 0, 1 and -1 by ~53 years.
    const JAN_2023: i64 = 1_672_531_200_000;
    /// 2100-01-01T00:00:00Z — guards against a wildly wrong unit (e.g.
    /// nanoseconds mistaken for millis) as well as against a constant.
    const JAN_2100: i64 = 4_102_444_800_000;

    let now = now_unix_millis();
    assert!(
        now > JAN_2023,
        "expected a current Unix-millis timestamp, got {now}; a value at \
         or near zero means the clock read was replaced by a constant"
    );
    assert!(
        now < JAN_2100,
        "expected a current Unix-millis timestamp, got {now}; a value \
         this large suggests the wrong time unit"
    );
}
