// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Regression and concurrency tests for sharded tenant-scoped per-key locks
//! (F-004).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use a2a_protocol_server::BearerTokenAuthInterceptor;
use a2a_protocol_server::builder::RequestHandlerBuilder;
use a2a_protocol_server::error::ServerError;
use a2a_protocol_server::executor::AgentExecutor;
use a2a_protocol_server::handler::{HandlerLimits, RequestHandler};
use a2a_protocol_server::push::TenantAwareInMemoryPushConfigStore;
use a2a_protocol_server::request_context::RequestContext;
use a2a_protocol_server::store::{
    InMemoryTaskStore, TaskStore, TaskStoreConfig, TenantAwareInMemoryTaskStore,
};
use a2a_protocol_server::streaming::EventQueueWriter;
use a2a_protocol_server::tenant_resolver::HeaderTenantResolver;
use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
use a2a_protocol_types::message::{Message, MessageId, MessageRole, Part};
use a2a_protocol_types::params::{ListTasksParams, MessageSendParams};
use a2a_protocol_types::responses::TaskListResponse;
use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};
use tokio::sync::{Barrier, watch};

struct InstantCompleteExecutor;

impl AgentExecutor for InstantCompleteExecutor {
    fn execute<'a>(
        &'a self,
        ctx: &'a RequestContext,
        queue: &'a dyn EventQueueWriter,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            queue
                .write(StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
                    ctx.task_id.clone(),
                    ctx.context_id.clone(),
                    TaskStatus::new(TaskState::Completed),
                )))
                .await
        })
    }
}

/// A tenant-aware `TaskStore` wrapper that pauses inside `save` until `barrier`
/// is met by `N` concurrent callers, proving whether two requests hold
/// independent context locks.
///
/// When `hold_until_open` is `true`, callers that pass `barrier` stay held in
/// `save` until `gate` transitions to `true`. Using a `watch::Receiver<bool>`
/// makes missed wakeups structurally impossible: `wait_for` checks the current
/// value before parking, so sending `true` before a worker enters `wait_for`
/// still releases it immediately.
struct BarrierTaskStore {
    inner: TenantAwareInMemoryTaskStore,
    barrier: Arc<Barrier>,
    gate: watch::Receiver<bool>,
    hold_until_open: bool,
    saves_entered: Arc<AtomicUsize>,
}

impl TaskStore for BarrierTaskStore {
    fn isolates_tenants(&self) -> bool {
        true
    }

    fn save<'a>(
        &'a self,
        task: &'a Task,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            if task.status.state == TaskState::Submitted && !*self.gate.borrow() {
                self.saves_entered.fetch_add(1, Ordering::AcqRel);
                let mut gate = self.gate.clone();
                self.barrier.wait().await;
                if self.hold_until_open {
                    let _ = gate.wait_for(|&open| open).await;
                }
            }
            self.inner.save(task).await
        })
    }

    fn get<'a>(
        &'a self,
        id: &'a TaskId,
    ) -> Pin<Box<dyn Future<Output = A2aResult<Option<Task>>> + Send + 'a>> {
        self.inner.get(id)
    }

    fn list<'a>(
        &'a self,
        params: &'a ListTasksParams,
    ) -> Pin<Box<dyn Future<Output = A2aResult<TaskListResponse>> + Send + 'a>> {
        self.inner.list(params)
    }

    fn insert_if_absent<'a>(
        &'a self,
        task: &'a Task,
    ) -> Pin<Box<dyn Future<Output = A2aResult<bool>> + Send + 'a>> {
        self.inner.insert_if_absent(task)
    }

    fn delete<'a>(
        &'a self,
        id: &'a TaskId,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        self.inner.delete(id)
    }
}

fn send_params(context_id: &str, msg_id: &str) -> MessageSendParams {
    let mut message = Message::new(
        MessageId::new(msg_id),
        MessageRole::User,
        vec![Part::text("hello")],
    );
    message.context_id = Some(ContextId::new(context_id));
    MessageSendParams::new(message)
}

fn tenant_headers(tenant: &str) -> HashMap<String, String> {
    let mut headers = HashMap::new();
    headers.insert("x-tenant-id".to_owned(), tenant.to_owned());
    headers
}

/// Identical `context_id` across two distinct tenants MUST acquire distinct
/// locks and progress concurrently into `task_store.save` without blocking
/// each other.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cross_tenant_identical_context_id_runs_concurrently() {
    let barrier = Arc::new(Barrier::new(2));
    let (_gate_tx, gate_rx) = watch::channel(false);
    let entered = Arc::new(AtomicUsize::new(0));
    let store = BarrierTaskStore {
        inner: TenantAwareInMemoryTaskStore::new(),
        barrier: Arc::clone(&barrier),
        gate: gate_rx,
        hold_until_open: false,
        saves_entered: Arc::clone(&entered),
    };
    let handler = Arc::new(
        RequestHandlerBuilder::new(InstantCompleteExecutor)
            .without_agent_card()
            .with_task_store(store)
            .with_push_config_store(TenantAwareInMemoryPushConfigStore::new())
            .with_tenant_resolver(HeaderTenantResolver::default())
            .build()
            .expect("handler should build"),
    );

    let h_a = Arc::clone(&handler);
    let h_b = Arc::clone(&handler);
    let task_a = tokio::spawn(async move {
        let headers = tenant_headers("tenant-a");
        h_a.on_send_message(
            send_params("shared-context", "msg-a-000000000000000000000000000001"),
            false,
            Some(&headers),
        )
        .await
    });
    let task_b = tokio::spawn(async move {
        let headers = tenant_headers("tenant-b");
        h_b.on_send_message(
            send_params("shared-context", "msg-b-000000000000000000000000000002"),
            false,
            Some(&headers),
        )
        .await
    });

    let outcome = tokio::time::timeout(Duration::from_secs(3), async {
        let (a, b) = tokio::join!(task_a, task_b);
        (a.expect("task A panicked"), b.expect("task B panicked"))
    })
    .await;

    assert!(
        outcome.is_ok(),
        "tenant-b was blocked behind tenant-a on identical context_id (saves entered: {})",
        entered.load(Ordering::Acquire)
    );
    let (res_a, res_b) = outcome.unwrap();
    assert!(res_a.is_ok(), "tenant-a send failed: {res_a:?}");
    assert!(res_b.is_ok(), "tenant-b send failed: {res_b:?}");
    let _ = handler.shutdown().await;
}

/// Active context locks above `max_context_locks` MUST be rejected with
/// `ServerError::Overloaded` (503) rather than spinning on `retain()` or
/// growing unboundedly.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn active_context_lock_cap_returns_overloaded() {
    let barrier = Arc::new(Barrier::new(3));
    let (gate_tx, gate_rx) = watch::channel(false);
    let entered = Arc::new(AtomicUsize::new(0));
    let store = BarrierTaskStore {
        inner: TenantAwareInMemoryTaskStore::new(),
        barrier: Arc::clone(&barrier),
        gate: gate_rx,
        hold_until_open: true,
        saves_entered: Arc::clone(&entered),
    };
    let handler = Arc::new(
        RequestHandlerBuilder::new(InstantCompleteExecutor)
            .without_agent_card()
            .with_task_store(store)
            .with_push_config_store(TenantAwareInMemoryPushConfigStore::new())
            .with_handler_limits(HandlerLimits::default().with_max_context_locks(2))
            .build()
            .expect("handler should build"),
    );

    let h1 = Arc::clone(&handler);
    let t1 = tokio::spawn(async move {
        h1.on_send_message(
            send_params("ctx-1", "msg-1-000000000000000000000000000001"),
            false,
            None,
        )
        .await
    });
    let h2 = Arc::clone(&handler);
    let t2 = tokio::spawn(async move {
        h2.on_send_message(
            send_params("ctx-2", "msg-2-000000000000000000000000000002"),
            false,
            None,
        )
        .await
    });

    // Wait until both ctx-1 and ctx-2 hold their active locks inside save().
    tokio::time::timeout(Duration::from_secs(3), barrier.wait())
        .await
        .expect("both initial sends should reach save()");

    // A 3rd distinct context exceeds max_context_locks (2) -> 503 Overloaded.
    let overflow = tokio::time::timeout(
        Duration::from_secs(2),
        handler.on_send_message(
            send_params("ctx-3", "msg-3-000000000000000000000000000003"),
            false,
            None,
        ),
    )
    .await
    .expect("overflow send must fail promptly with Overloaded, not enter save()");
    assert!(
        matches!(overflow, Err(ServerError::Overloaded(_))),
        "expected Overloaded when active locks reach max_context_locks, got {overflow:?}"
    );

    // Release the 2 held sends; their locks are reclaimed on drop.
    let _ = gate_tx.send(true);
    let (r1, r2) = tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(t1, t2) })
        .await
        .expect("held sends must complete promptly once the gate opens");
    assert!(r1.expect("t1 join").is_ok());
    assert!(r2.expect("t2 join").is_ok());

    // Now ctx-3 can proceed without hitting the cap.
    let recovered = tokio::time::timeout(
        Duration::from_secs(3),
        handler.on_send_message(
            send_params("ctx-3", "msg-3-000000000000000000000000000004"),
            false,
            None,
        ),
    )
    .await
    .expect("ctx-3 should not hang after locks are released");
    assert!(
        recovered.is_ok(),
        "ctx-3 should succeed after release: {recovered:?}"
    );
    let _ = handler.shutdown().await;
}

/// 10,000 distinct concurrent contexts MUST complete promptly without hitting
/// an O(N^2) global write-lock retain cliff.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ten_thousand_concurrent_contexts_scale_linearly() {
    const TOTAL: usize = 10_000;
    let mut cfg = TaskStoreConfig::default();
    cfg.max_capacity = Some(TOTAL + 1_000);
    let store = InMemoryTaskStore::with_config(cfg);
    let handler = Arc::new(
        RequestHandlerBuilder::new(InstantCompleteExecutor)
            .without_agent_card()
            .with_task_store(store)
            .with_max_concurrent_streams(TOTAL + 1_000)
            .with_handler_limits(
                HandlerLimits::default()
                    .with_max_context_locks(TOTAL)
                    .with_max_cancellation_tokens(TOTAL + 1_000),
            )
            .build()
            .expect("handler should build"),
    );

    let start = Instant::now();
    let mut handles = Vec::with_capacity(TOTAL);
    for i in 0..TOTAL {
        let h = Arc::clone(&handler);
        handles.push(tokio::spawn(async move {
            let ctx = format!("ctx-{i:06}");
            let msg_id = format!("msg-{i:032}");
            h.on_send_message(send_params(&ctx, &msg_id), false, None)
                .await
        }));
    }

    let mut ok = 0_usize;
    for handle in handles {
        let res = handle.await.expect("send task panicked");
        assert!(res.is_ok(), "send failed: {res:?}");
        ok += 1;
    }
    let elapsed = start.elapsed();
    assert_eq!(ok, TOTAL);
    assert!(
        elapsed < Duration::from_secs(30),
        "10,000 concurrent contexts took {elapsed:?}, expected linear scaling"
    );
    let _ = handler.shutdown().await;
}

/// Two concurrent sends for the *same* tenant and *same* `context_id` MUST
/// still serialize across `save()` so they cannot both create independent
/// tasks for the same context.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn same_tenant_identical_context_id_still_serializes() {
    let barrier = Arc::new(Barrier::new(2));
    let (gate_tx, gate_rx) = watch::channel(false);
    let entered = Arc::new(AtomicUsize::new(0));
    let store = BarrierTaskStore {
        inner: TenantAwareInMemoryTaskStore::new(),
        barrier: Arc::clone(&barrier),
        gate: gate_rx,
        hold_until_open: true,
        saves_entered: Arc::clone(&entered),
    };
    let handler = Arc::new(
        RequestHandlerBuilder::new(InstantCompleteExecutor)
            .without_agent_card()
            .with_task_store(store)
            .with_push_config_store(TenantAwareInMemoryPushConfigStore::new())
            .with_tenant_resolver(HeaderTenantResolver::default())
            .build()
            .expect("handler should build"),
    );

    let h1 = Arc::clone(&handler);
    let t1 = tokio::spawn(async move {
        let headers = tenant_headers("tenant-a");
        h1.on_send_message(
            send_params("same-ctx", "msg-1-000000000000000000000000000001"),
            false,
            Some(&headers),
        )
        .await
    });
    let h2 = Arc::clone(&handler);
    let t2 = tokio::spawn(async move {
        let headers = tenant_headers("tenant-a");
        h2.on_send_message(
            send_params("same-ctx", "msg-2-000000000000000000000000000002"),
            false,
            Some(&headers),
        )
        .await
    });

    // Only one send may enter save() at a time; the barrier cannot complete
    // until we join it as the second party, and hold_until_open keeps the first
    // send holding its context lock until after we check saves_entered.
    tokio::time::timeout(Duration::from_secs(3), barrier.wait())
        .await
        .expect("first send must reach save()");
    assert_eq!(
        entered.load(Ordering::Acquire),
        1,
        "second send in same tenant+context must remain serialized behind first"
    );
    let _ = gate_tx.send(true);

    let (r1, r2) = tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(t1, t2) })
        .await
        .expect("both serialized sends must complete once first finishes");
    assert!(r1.expect("t1").is_ok());
    assert!(r2.expect("t2").is_ok());
    let _ = handler.shutdown().await;
}

/// Identical `context_id` in the same tenant across two distinct isolated
/// callers MUST acquire distinct partition-scoped locks and run concurrently.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cross_caller_identical_context_id_runs_concurrently() {
    let barrier = Arc::new(Barrier::new(2));
    let (_gate_tx, gate_rx) = watch::channel(false);
    let entered = Arc::new(AtomicUsize::new(0));
    let store = BarrierTaskStore {
        inner: TenantAwareInMemoryTaskStore::new(),
        barrier: Arc::clone(&barrier),
        gate: gate_rx,
        hold_until_open: false,
        saves_entered: Arc::clone(&entered),
    };
    let handler = Arc::new(
        RequestHandlerBuilder::new(InstantCompleteExecutor)
            .without_agent_card()
            .with_task_store(store)
            .with_push_config_store(TenantAwareInMemoryPushConfigStore::new())
            .with_interceptor(BearerTokenAuthInterceptor::with_labelled_tokens([
                ("alice-token", "alice"),
                ("bob-token", "bob"),
            ]))
            .isolate_tasks_by_caller()
            .build()
            .expect("handler should build"),
    );

    let spawn_caller = |h: Arc<RequestHandler>, token: &'static str, msg: &'static str| {
        tokio::spawn(async move {
            let headers = HashMap::from([("authorization".to_owned(), format!("Bearer {token}"))]);
            h.on_send_message(send_params("shared-context", msg), false, Some(&headers))
                .await
        })
    };
    let task_a = spawn_caller(
        Arc::clone(&handler),
        "alice-token",
        "msg-a-000000000000000000000000000001",
    );
    let task_b = spawn_caller(
        Arc::clone(&handler),
        "bob-token",
        "msg-b-000000000000000000000000000002",
    );

    let outcome = tokio::time::timeout(Duration::from_secs(3), async {
        let (a, b) = tokio::join!(task_a, task_b);
        (a.expect("alice panicked"), b.expect("bob panicked"))
    })
    .await;

    assert!(
        outcome.is_ok(),
        "bob was blocked behind alice on identical context_id (saves entered: {})",
        entered.load(Ordering::Acquire)
    );
    let (res_a, res_b) = outcome.unwrap();
    assert!(res_a.is_ok(), "alice send failed: {res_a:?}");
    assert!(res_b.is_ok(), "bob send failed: {res_b:?}");
    let _ = handler.shutdown().await;
}
