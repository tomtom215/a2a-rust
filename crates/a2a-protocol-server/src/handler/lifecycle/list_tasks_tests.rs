// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! `ListTasks` handler tests.

use a2a_protocol_types::params::ListTasksParams;
use a2a_protocol_types::responses::TaskListResponse;
use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};

use crate::agent_executor;
use crate::builder::RequestHandlerBuilder;

struct DummyExecutor;
agent_executor!(DummyExecutor, |_ctx, _queue| async { Ok(()) });

fn make_completed_task(id: &str) -> Task {
    Task::new(
        TaskId::new(id),
        ContextId::new("ctx-1"),
        TaskStatus::new(TaskState::Completed),
    )
}

/// A task carrying `len` history messages, oldest first, each identifiable
/// by its text as `message 0`, `message 1`, …
fn make_task_with_history(id: &str, len: usize) -> Task {
    use a2a_protocol_types::message::{Message, MessageId, MessageRole, Part};
    let mut task = make_completed_task(id);
    task.history = Some(
        (0..len)
            .map(|i| {
                Message::new(
                    MessageId::new(format!("{id}-m{i}")),
                    MessageRole::User,
                    vec![Part::text(format!("message {i}"))],
                )
            })
            .collect(),
    );
    task
}

/// The history texts of the listed task with `id`, or `None` if the task
/// came back with its history omitted.
///
/// Looks the task up by id rather than trusting the page order, so these
/// assertions cannot pass by accident when the store's ordering changes.
fn history_texts(resp: &TaskListResponse, id: &str) -> Option<Vec<String>> {
    let task = resp
        .tasks
        .iter()
        .find(|t| t.id.0 == id)
        .unwrap_or_else(|| panic!("task {id} missing from the listing"));
    task.history.as_ref().map(|msgs: &Vec<_>| {
        msgs.iter()
            .map(|m| {
                m.parts
                    .iter()
                    .find_map(a2a_protocol_types::message::Part::text_content)
                    .unwrap_or_default()
                    .to_owned()
            })
            .collect()
    })
}

#[tokio::test]
async fn list_tasks_empty_store_returns_empty() {
    let handler = RequestHandlerBuilder::new(DummyExecutor)
        .without_agent_card()
        .build()
        .unwrap();
    let params = ListTasksParams::default();
    let result = handler
        .on_list_tasks(params, None)
        .await
        .expect("list_tasks should succeed on empty store");
    assert!(
        result.tasks.is_empty(),
        "listing tasks on an empty store should return an empty list"
    );
}

#[tokio::test]
async fn list_tasks_returns_saved_task() {
    let handler = RequestHandlerBuilder::new(DummyExecutor)
        .without_agent_card()
        .build()
        .unwrap();
    let task = make_completed_task("t-list-1");
    handler.task_store.save(&task).await.unwrap();

    let params = ListTasksParams::default();
    let result = handler
        .on_list_tasks(params, None)
        .await
        .expect("list_tasks should succeed");
    assert_eq!(result.tasks.len(), 1, "should return the one saved task");
}

#[tokio::test]
async fn list_tasks_invalid_status_timestamp_after_is_invalid_params() {
    let handler = RequestHandlerBuilder::new(DummyExecutor)
        .without_agent_card()
        .build()
        .unwrap();
    let params = ListTasksParams::new().with_status_timestamp_after("not-a-timestamp");
    let err = handler
        .on_list_tasks(params, None)
        .await
        .expect_err("malformed statusTimestampAfter must be rejected");
    assert!(
        matches!(err, crate::error::ServerError::InvalidField { message: ref m, .. } if m.contains("statusTimestampAfter")),
        "expected InvalidParams naming the field, got {err:?}"
    );
}

#[tokio::test]
async fn list_tasks_status_timestamp_after_filters_results() {
    let handler = RequestHandlerBuilder::new(DummyExecutor)
        .without_agent_card()
        .build()
        .unwrap();
    let mut old_task = make_completed_task("t-old");
    old_task.status.timestamp = Some("2026-01-01T00:00:00.000Z".into());
    let mut new_task = make_completed_task("t-new");
    new_task.status.timestamp = Some("2026-01-03T00:00:00.000Z".into());
    handler.task_store.save(&old_task).await.unwrap();
    handler.task_store.save(&new_task).await.unwrap();

    let params = ListTasksParams::new().with_status_timestamp_after("2026-01-02T00:00:00.000Z");
    let result = handler
        .on_list_tasks(params, None)
        .await
        .expect("filtered list must succeed");
    let ids: Vec<&str> = result.tasks.iter().map(|t| t.id.0.as_str()).collect();
    assert_eq!(
        ids,
        vec!["t-new"],
        "only tasks at or after the bound are returned"
    );
}

#[tokio::test]
async fn list_tasks_with_tenant() {
    // Covers line 32: tenant scoping with non-default tenant.
    let handler = RequestHandlerBuilder::new(DummyExecutor)
        .without_agent_card()
        .with_task_store(crate::store::TenantAwareInMemoryTaskStore::new())
        .build()
        .unwrap();
    let params = ListTasksParams::new().with_tenant("test-tenant".to_string());
    let result = handler
        .on_list_tasks(params, None)
        .await
        .expect("list_tasks with tenant should succeed");
    assert_eq!(result.tasks, [] as [a2a_protocol_types::Task; 0]);
}

#[tokio::test]
async fn list_tasks_with_headers() {
    // Covers line 34: build_call_context with headers.
    let handler = RequestHandlerBuilder::new(DummyExecutor)
        .without_agent_card()
        .build()
        .unwrap();
    let params = ListTasksParams::default();
    let mut headers = std::collections::HashMap::new();
    headers.insert("authorization".to_string(), "Bearer tok".to_string());
    let result = handler
        .on_list_tasks(params, Some(&headers))
        .await
        .expect("list_tasks with headers should succeed");
    assert_eq!(result.tasks, [] as [a2a_protocol_types::Task; 0]);
}

// ── historyLength ────────────────────────────────────────────────────────
//
// Ten mutants survived in this file in the 2026-08-07 sweep, all of them
// inside the truncation block. Nothing here set `historyLength` and every
// fixture task had `history: None`, so the block was never entered — the
// arithmetic went entirely unobserved. The truncation itself now lives in
// `helpers::truncate_history` and is unit-tested there; these tests exist
// for the half mutation testing cannot see. No mutation operator deletes a
// call, so a handler that simply stopped truncating would score a clean
// sweep. Each test below asserts through `on_list_tasks`.
//
// Every case saves two tasks. `ListTasks` applies the truncation in a loop,
// and a handler that shaped only the first task of a page would satisfy
// any single-task assertion.

#[tokio::test]
async fn list_tasks_history_length_zero_omits_history_from_every_task() {
    let handler = RequestHandlerBuilder::new(DummyExecutor)
        .without_agent_card()
        .build()
        .unwrap();
    handler
        .task_store
        .save(&make_task_with_history("t-hl0-a", 5))
        .await
        .unwrap();
    handler
        .task_store
        .save(&make_task_with_history("t-hl0-b", 5))
        .await
        .unwrap();

    let params = ListTasksParams::new().with_history_length(0);
    let resp = handler.on_list_tasks(params, None).await.unwrap();

    // Omitted, not emptied: `Some([])` would be a different wire payload.
    assert_eq!(history_texts(&resp, "t-hl0-a"), None);
    assert_eq!(history_texts(&resp, "t-hl0-b"), None);
}

#[tokio::test]
async fn list_tasks_history_length_keeps_the_most_recent_for_every_task() {
    let handler = RequestHandlerBuilder::new(DummyExecutor)
        .without_agent_card()
        .build()
        .unwrap();
    handler
        .task_store
        .save(&make_task_with_history("t-hl2-a", 5))
        .await
        .unwrap();
    handler
        .task_store
        .save(&make_task_with_history("t-hl2-b", 5))
        .await
        .unwrap();

    let params = ListTasksParams::new().with_history_length(2);
    let resp = handler.on_list_tasks(params, None).await.unwrap();

    // The two *newest* of five. Asserting the texts rather than the count
    // is what separates this from keeping `message 0` and `message 1`.
    let expected = Some(vec!["message 3".to_owned(), "message 4".to_owned()]);
    assert_eq!(history_texts(&resp, "t-hl2-a"), expected);
    assert_eq!(history_texts(&resp, "t-hl2-b"), expected);
}

#[tokio::test]
async fn list_tasks_history_length_above_the_length_returns_all() {
    let handler = RequestHandlerBuilder::new(DummyExecutor)
        .without_agent_card()
        .build()
        .unwrap();
    handler
        .task_store
        .save(&make_task_with_history("t-hlbig-a", 3))
        .await
        .unwrap();
    handler
        .task_store
        .save(&make_task_with_history("t-hlbig-b", 3))
        .await
        .unwrap();

    let params = ListTasksParams::new().with_history_length(100);
    let resp = handler.on_list_tasks(params, None).await.unwrap();

    let all = Some(vec![
        "message 0".to_owned(),
        "message 1".to_owned(),
        "message 2".to_owned(),
    ]);
    assert_eq!(history_texts(&resp, "t-hlbig-a"), all);
    assert_eq!(history_texts(&resp, "t-hlbig-b"), all);
}

/// No `historyLength` at all leaves history untouched — which is *not*
/// what `historyLength: 0` does.
///
/// This is the only test that pins the outer `if let`. Without it a
/// handler that truncated unconditionally, treating absent as zero, would
/// pass every other case here while silently dropping history from every
/// unfiltered `ListTasks` response.
#[tokio::test]
async fn list_tasks_without_history_length_leaves_history_intact() {
    let handler = RequestHandlerBuilder::new(DummyExecutor)
        .without_agent_card()
        .build()
        .unwrap();
    handler
        .task_store
        .save(&make_task_with_history("t-hlnone", 3))
        .await
        .unwrap();

    let params = ListTasksParams::default();
    let resp = handler.on_list_tasks(params, None).await.unwrap();

    assert_eq!(
        history_texts(&resp, "t-hlnone"),
        Some(vec![
            "message 0".to_owned(),
            "message 1".to_owned(),
            "message 2".to_owned(),
        ]),
        "absent historyLength must not be treated as 0"
    );
}

#[tokio::test]
async fn list_tasks_error_path_records_metrics() {
    // Use an interceptor that always fails to trigger the error metrics path (lines 48-51).
    use crate::call_context::CallContext;
    use crate::interceptor::ServerInterceptor;
    use std::future::Future;
    use std::pin::Pin;

    struct FailInterceptor;
    impl ServerInterceptor for FailInterceptor {
        fn before<'a>(
            &'a self,
            _ctx: &'a CallContext,
        ) -> Pin<Box<dyn Future<Output = a2a_protocol_types::error::A2aResult<()>> + Send + 'a>>
        {
            Box::pin(async {
                Err(a2a_protocol_types::error::A2aError::internal(
                    "forced failure",
                ))
            })
        }
        fn after<'a>(
            &'a self,
            _ctx: &'a CallContext,
        ) -> Pin<Box<dyn Future<Output = a2a_protocol_types::error::A2aResult<()>> + Send + 'a>>
        {
            Box::pin(async { Ok(()) })
        }
    }

    let handler = RequestHandlerBuilder::new(DummyExecutor)
        .without_agent_card()
        .with_interceptor(FailInterceptor)
        .build()
        .unwrap();

    let params = ListTasksParams::default();
    let result = handler.on_list_tasks(params, None).await;
    assert!(
        result.is_err(),
        "list_tasks should fail when interceptor rejects, got: {result:?}"
    );
}

#[tokio::test]
async fn list_tasks_cursor_before_status_timestamp_after_returns_empty_without_panic() {
    let handler = RequestHandlerBuilder::new(DummyExecutor)
        .without_agent_card()
        .build()
        .unwrap();

    // Empty store + non-empty store across cursor tokens older than / equal to statusTimestampAfter.
    for token in ["0:0", "-1:0", "1767225600000:0"] {
        let mut params = ListTasksParams::new();
        params.status_timestamp_after = Some("2026-01-01T00:00:00Z".to_owned());
        params.page_token = Some(token.to_owned());
        let resp = handler
            .on_list_tasks(params, None)
            .await
            .expect("empty store must not panic on inverted BTreeMap bounds");
        assert_eq!(resp.tasks, []);
        assert_eq!(resp.next_page_token, "");
        assert_eq!(resp.total_size, 0);
    }

    // Add a task after 2026-01-01 and verify total_size still counts filter matches while page is empty.
    let mut recent = make_task_with_history("t-recent-2026", 1);
    recent.status.timestamp = Some("2026-06-01T00:00:00Z".to_owned());
    handler.task_store.save(&recent).await.unwrap();

    for token in ["0:0", "-1:0", "1767225600000:0"] {
        let mut params = ListTasksParams::new();
        params.status_timestamp_after = Some("2026-01-01T00:00:00Z".to_owned());
        params.page_token = Some(token.to_owned());
        let resp = handler
            .on_list_tasks(params, None)
            .await
            .expect("non-empty store must not panic on inverted BTreeMap bounds");
        assert_eq!(resp.tasks, []);
        assert_eq!(resp.next_page_token, "");
        assert_eq!(resp.total_size, 1);
    }
}

#[tokio::test]
async fn tenant_list_tasks_cursor_before_status_timestamp_after_returns_empty_without_panic() {
    use crate::store::TaskStore as _;
    use crate::store::tenant::{TenantAwareInMemoryTaskStore, TenantContext};

    let mut recent = make_task_with_history("t-recent-2026", 1);
    recent.status.timestamp = Some("2026-06-01T00:00:00Z".to_owned());

    let tenant_store = std::sync::Arc::new(TenantAwareInMemoryTaskStore::new());
    let tenant_handler = RequestHandlerBuilder::new(DummyExecutor)
        .without_agent_card()
        .with_task_store_arc(
            std::sync::Arc::clone(&tenant_store) as std::sync::Arc<dyn crate::store::TaskStore>
        )
        .with_tenant_resolver(crate::tenant_resolver::HeaderTenantResolver::new(
            "x-tenant-id",
        ))
        .build()
        .unwrap();
    TenantContext::scope("acme", async {
        tenant_store.save(&recent).await.unwrap();
        for token in ["0:0", "-1:0", "1767225600000:0"] {
            let mut params = ListTasksParams::new();
            params.status_timestamp_after = Some("2026-01-01T00:00:00Z".to_owned());
            params.page_token = Some(token.to_owned());
            let direct = tenant_store
                .list(&params)
                .await
                .expect("tenant store list must not panic on inverted BTreeMap bounds");
            assert_eq!(direct.tasks, []);
            assert_eq!(direct.next_page_token, "");
            assert_eq!(direct.total_size, 1);
        }
    })
    .await;
    let mut headers = std::collections::HashMap::new();
    headers.insert("x-tenant-id".to_owned(), "acme".to_owned());
    for token in ["0:0", "-1:0", "1767225600000:0"] {
        let mut params = ListTasksParams::new();
        params.status_timestamp_after = Some("2026-01-01T00:00:00Z".to_owned());
        params.page_token = Some(token.to_owned());
        let resp = tenant_handler
            .on_list_tasks(params, Some(&headers))
            .await
            .expect("tenant handler must not panic on inverted BTreeMap bounds");
        assert_eq!(resp.tasks, []);
        assert_eq!(resp.next_page_token, "");
        assert_eq!(resp.total_size, 1);
    }
}

#[tokio::test]
async fn list_tasks_include_artifacts_true_emits_empty_array_when_none() {
    let handler = RequestHandlerBuilder::new(DummyExecutor)
        .without_agent_card()
        .build()
        .unwrap();
    let task = make_completed_task("t-no-artifacts");
    assert!(task.artifacts.is_none());
    handler.task_store.save(&task).await.unwrap();

    // When include_artifacts is Some(true), a task with no artifacts must emit
    // `"artifacts": []` on the wire (Some(Vec::new())), not omit the field.
    let params = ListTasksParams::new().with_include_artifacts(true);
    let resp = handler.on_list_tasks(params, None).await.unwrap();
    assert_eq!(resp.tasks.len(), 1);
    assert_eq!(
        resp.tasks[0].artifacts,
        Some(Vec::new()),
        "include_artifacts=true must materialize empty artifacts array when task has none"
    );
    let wire = serde_json::to_value(&resp).unwrap();
    assert_eq!(
        wire["tasks"][0].get("artifacts"),
        Some(&serde_json::json!([])),
        "wire JSON must contain \"artifacts\": [] when includeArtifacts=true"
    );

    // When include_artifacts is false or omitted, `"artifacts"` must stay omitted.
    for params in [
        ListTasksParams::new(),
        ListTasksParams::new().with_include_artifacts(false),
    ] {
        let resp = handler.on_list_tasks(params, None).await.unwrap();
        assert_eq!(resp.tasks[0].artifacts, None);
        let wire = serde_json::to_value(&resp).unwrap();
        assert!(
            wire["tasks"][0].get("artifacts").is_none(),
            "wire JSON must omit artifacts when includeArtifacts is false/absent"
        );
    }
}
