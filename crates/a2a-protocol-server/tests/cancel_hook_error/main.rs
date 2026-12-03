// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! R-011: what a cancel does when the executor's cancel hook fails, and when
//! the cancel is refused before it.
//!
//! The hook runs once the task's token has fired (the contract of
//! `AgentExecutor::cancel`): its executor is already stopping, so a hook that
//! fails cannot keep the task running. Until R-011 nothing was written after
//! a failed hook: the caller got the error, the executor stopped on its
//! token, the task stayed `Working` in the store with nothing running it, and
//! its open stream closed with no terminal event. A cancel is refused before
//! the token fires by an interceptor, which leaves the executor running.

use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use a2a_protocol_server::builder::RequestHandlerBuilder;
use a2a_protocol_server::call_context::CallContext;
use a2a_protocol_server::handler::{RequestHandler, SendMessageResult};
use a2a_protocol_server::interceptor::ServerInterceptor;
use a2a_protocol_server::streaming::{EventQueueReader, EventQueueWriter, InMemoryQueueReader};
use a2a_protocol_server::{AgentExecutor, EventEmitter, HaltScope, RequestContext};
use a2a_protocol_types::error::{A2aError, A2aResult};
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::params::{CancelTaskParams, MessageSendParams, TaskQueryParams};
use a2a_protocol_types::task::TaskId;
use a2a_protocol_types::{Message, TaskState};

mod admission;

type Fut<'a, T> = Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// Works until its token fires (or `release` does, then completes), and
/// records whether it saw the token. Its hook writes `Canceled` first when
/// `hook_writes`, then fails when `hook_fails`.
#[derive(Default)]
struct Worker {
    saw_token: Arc<AtomicBool>,
    release: Arc<tokio::sync::Notify>,
    hook_writes: bool,
    hook_fails: bool,
}

impl AgentExecutor for Worker {
    fn execute<'a>(
        &'a self,
        ctx: &'a RequestContext,
        queue: &'a dyn EventQueueWriter,
    ) -> Fut<'a, A2aResult<()>> {
        Box::pin(async move {
            let emit = EventEmitter::new(ctx, queue);
            emit.status(TaskState::Working).await?;
            // Biased: a token that fired before `release` is seen, whichever
            // the executor wakes to; unbiased, a test that fires both read
            // either at random.
            tokio::select! {
                biased;
                () = ctx.cancellation_token.cancelled() => self.saw_token.store(true, Ordering::SeqCst),
                () = self.release.notified() => emit.status(TaskState::Completed).await?,
            }
            Ok(())
        })
    }

    fn cancel<'a>(
        &'a self,
        ctx: &'a RequestContext,
        queue: &'a dyn EventQueueWriter,
    ) -> Fut<'a, A2aResult<()>> {
        Box::pin(async move {
            if self.hook_writes {
                EventEmitter::new(ctx, queue)
                    .status(TaskState::Canceled)
                    .await?;
            }
            if self.hook_fails {
                return Err(A2aError::internal("could not release the slot"));
            }
            Ok(())
        })
    }
}

/// Refuses every `CancelTask` before the handler runs it.
struct NoCancels;

impl ServerInterceptor for NoCancels {
    fn before<'a>(&'a self, ctx: &'a CallContext) -> Fut<'a, A2aResult<()>> {
        let refuse = ctx.method() == "CancelTask";
        Box::pin(async move {
            if refuse {
                Err(A2aError::unsupported_operation("cancels are not allowed"))
            } else {
                Ok(())
            }
        })
    }

    fn after<'a>(&'a self, _ctx: &'a CallContext) -> Fut<'a, A2aResult<()>> {
        Box::pin(async { Ok(()) })
    }
}

fn state(event: &StreamResponse) -> Option<TaskState> {
    match event {
        StreamResponse::Task(t) => Some(t.status.state),
        StreamResponse::StatusUpdate(u) => Some(u.status.state),
        _ => None,
    }
}

/// A streaming send, read to its `Working` status.
async fn working(handler: &RequestHandler) -> (TaskId, InMemoryQueueReader) {
    let Ok(SendMessageResult::Stream(mut stream)) = handler
        .on_send_message(
            MessageSendParams::new(Message::user_text("m-1", "go")),
            true,
            None,
        )
        .await
    else {
        panic!("expected a stream");
    };
    let mut task_id = None;
    loop {
        let event = stream
            .read()
            .await
            .expect("an event")
            .expect("no error")
            .event;
        if let StreamResponse::Task(t) = &event {
            task_id = Some(t.id.clone());
        }
        if matches!(&event, StreamResponse::StatusUpdate(u) if u.status.state == TaskState::Working)
        {
            return (task_id.expect("the Task comes first"), stream);
        }
    }
}

/// Every state the stream carries after `Working`, to its end.
async fn rest(mut stream: InMemoryQueueReader) -> Vec<TaskState> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut states = Vec::new();
        while let Some(item) = stream.read().await {
            states.extend(state(&item.expect("no stream error").event));
        }
        states
    })
    .await
    .expect("the stream ends")
}

async fn stored(handler: &RequestHandler, id: &TaskId) -> TaskState {
    handler
        .on_get_task(TaskQueryParams::new(id.0.clone()), None)
        .await
        .expect("get")
        .status
        .state
}

fn handler(worker: Worker) -> Arc<RequestHandler> {
    Arc::new(
        RequestHandlerBuilder::new(worker)
            .without_agent_card()
            .build()
            .expect("build"),
    )
}

/// A hook that fails: the caller gets its error, and the task ends
/// `Canceled` once, on its stream and in the store, its cause recorded.
/// Before the fix: the stream ended with no state after `Working`, and the
/// store said `Working`.
#[tokio::test]
async fn a_cancel_whose_hook_fails_still_ends_the_task() {
    let worker = Worker {
        hook_fails: true,
        ..Worker::default()
    };
    let saw = Arc::clone(&worker.saw_token);
    let h = handler(worker);
    let (id, stream) = working(&h).await;

    let answer = h
        .on_cancel_task(CancelTaskParams::new(id.0.clone()), None)
        .await;
    assert!(
        answer.is_err(),
        "the hook's error is the caller's answer: {answer:?}"
    );
    assert_eq!(rest(stream).await, [TaskState::Canceled]);
    assert!(saw.load(Ordering::SeqCst), "the executor saw its token");
    let task = h
        .on_get_task(TaskQueryParams::new(id.0.clone()), None)
        .await
        .expect("get");
    assert_eq!(task.status.state, TaskState::Canceled);
    let cause = task
        .status
        .message
        .and_then(|m| m.metadata)
        .expect("a cause");
    assert_eq!(cause["a2a-rust.com/cancel"], "cancel-requested");
}

/// A hook that writes `Canceled` and then fails: one `Canceled`, not two.
#[tokio::test]
async fn a_hook_that_writes_then_fails_ends_the_task_once() {
    let h = handler(Worker {
        hook_writes: true,
        hook_fails: true,
        ..Worker::default()
    });
    let (id, stream) = working(&h).await;
    assert!(
        h.on_cancel_task(CancelTaskParams::new(id.0.clone()), None)
            .await
            .is_err()
    );
    assert_eq!(rest(stream).await, [TaskState::Canceled]);
    assert_eq!(stored(&h, &id).await, TaskState::Canceled);
}

/// A halt runs the same hook. Before the fix a failed hook left the halted
/// task `Working`.
#[tokio::test]
async fn a_halt_whose_hook_fails_still_ends_the_task() {
    let h = handler(Worker {
        hook_fails: true,
        ..Worker::default()
    });
    let (id, stream) = working(&h).await;
    let report = h.halt(HaltScope::All, "oncall", "test").await;
    assert_eq!(report.stopped, vec![id.0.clone()]);
    assert_eq!(rest(stream).await, [TaskState::Canceled]);
    assert_eq!(stored(&h, &id).await, TaskState::Canceled);
}

/// A cancel refused before it runs is refused before the token fires: the
/// executor never sees it, and the task goes on to complete.
#[tokio::test]
async fn a_cancel_refused_by_an_interceptor_leaves_the_task_running() {
    let worker = Worker::default();
    let (saw, release) = (Arc::clone(&worker.saw_token), Arc::clone(&worker.release));
    let h = Arc::new(
        RequestHandlerBuilder::new(worker)
            .without_agent_card()
            .with_interceptor(NoCancels)
            .build()
            .expect("build"),
    );
    let (id, stream) = working(&h).await;
    let answer = h
        .on_cancel_task(CancelTaskParams::new(id.0.clone()), None)
        .await;
    assert!(answer.is_err(), "refused: {answer:?}");
    assert_eq!(
        stored(&h, &id).await,
        TaskState::Working,
        "nothing was ended"
    );
    release.notify_one();
    assert_eq!(rest(stream).await, [TaskState::Completed]);
    assert!(
        !saw.load(Ordering::SeqCst),
        "the executor never saw a cancel"
    );
    assert_eq!(stored(&h, &id).await, TaskState::Completed);
}
