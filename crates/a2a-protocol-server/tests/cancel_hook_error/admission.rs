// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! X4-11: refusing a cancel before its token fires, at the interceptor
//! boundary (owner decision 2026-12-03: an admission step that may refuse
//! before the token fires; after acceptance a cancel cannot be vetoed).
//!
//! `ServerInterceptor::before` runs for `CancelTask` before the task is read
//! and before its token fires (`RequestHandler::admit`), on the replica the
//! request reached, so it is that admission step: no executor hook is added.
//! Shutdown, halt, lease expiry and fencing do not go through `CancelTask`,
//! so no interceptor sees them. These tests pin each case the review named:
//! a refusal the caller can tell from a failure after acceptance, one that
//! hangs until its caller gives up, a cancel refused on another replica than
//! the one running the task, a task that completes while the refusal is
//! decided, a retry after a refusal, and shutdown and halt with an
//! interceptor that refuses every cancel.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use a2a_protocol_extensions::acceptance::{is_not_accepted, refused_before_work};
use a2a_protocol_server::store::{InMemoryTaskStore, TaskStore};

use super::*;

/// Admits or refuses `CancelTask` as configured, counting the calls it saw.
/// Every other method passes.
#[derive(Default)]
struct Admission {
    calls: AtomicUsize,
    /// Refuse this many cancels, then admit.
    refuse: std::sync::Mutex<usize>,
    /// Wait for this before deciding.
    gate: Option<Arc<tokio::sync::Notify>>,
    /// Never decide.
    hang: bool,
    /// Admit only a call whose `x-actor` header is this.
    actor: Option<&'static str>,
}

impl ServerInterceptor for Admission {
    fn before<'a>(&'a self, ctx: &'a CallContext) -> Fut<'a, A2aResult<()>> {
        Box::pin(async move {
            if ctx.method() != "CancelTask" {
                return Ok(());
            }
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.hang {
                std::future::pending::<()>().await;
            }
            if let Some(gate) = &self.gate {
                gate.notified().await;
            }
            let wrong_actor = self
                .actor
                .is_some_and(|a| ctx.http_headers().get("x-actor").map(String::as_str) != Some(a));
            let refuse = {
                let mut left = self.refuse.lock().expect("not poisoned");
                let refuse = *left > 0;
                *left = left.saturating_sub(1);
                refuse
            };
            if wrong_actor || refuse {
                // Marked as refused before any work: the caller may tell it
                // from a failure after the cancel was accepted.
                return Err(refused_before_work(A2aError::unsupported_operation(
                    "this cancel is not admitted",
                )));
            }
            Ok(())
        })
    }

    fn after<'a>(&'a self, _ctx: &'a CallContext) -> Fut<'a, A2aResult<()>> {
        Box::pin(async { Ok(()) })
    }
}

fn with(
    worker: Worker,
    admission: Admission,
    store: Option<Arc<dyn TaskStore>>,
) -> Arc<RequestHandler> {
    let mut b = RequestHandlerBuilder::new(worker)
        .without_agent_card()
        .with_interceptor(admission);
    if let Some(store) = store {
        b = b.with_task_store_arc(store);
    }
    Arc::new(b.build().expect("build"))
}

fn cancel(id: &TaskId) -> CancelTaskParams {
    CancelTaskParams::new(id.0.clone())
}

/// An unauthorized actor is refused before the task is read: the answer
/// carries the not-accepted mark, is the same for a task that does not
/// exist, and the executor never sees a token: released, it completes.
#[tokio::test]
async fn an_unauthorized_cancel_is_refused_before_work() {
    let worker = Worker::default();
    let (saw, release) = (Arc::clone(&worker.saw_token), Arc::clone(&worker.release));
    let h = with(
        worker,
        Admission {
            actor: Some("owner"),
            ..Admission::default()
        },
        None,
    );
    let (id, stream) = working(&h).await;
    let stranger = HashMap::from([("x-actor".to_owned(), "stranger".to_owned())]);
    let refused = h
        .on_cancel_task(cancel(&id), Some(&stranger))
        .await
        .expect_err("refused");
    let wire = refused.to_a2a_error();
    assert!(is_not_accepted(&wire), "{wire:?}");
    let missing = h
        .on_cancel_task(CancelTaskParams::new("no-such-task"), Some(&stranger))
        .await
        .expect_err("refused")
        .to_a2a_error();
    assert_eq!(
        (missing.code, &missing.message),
        (wire.code, &wire.message),
        "a refusal says nothing of whether the task exists"
    );
    assert_eq!(stored(&h, &id).await, TaskState::Working);
    release.notify_one();
    assert_eq!(rest(stream).await, [TaskState::Completed]);
    assert!(
        !saw.load(Ordering::SeqCst),
        "the executor never saw a cancel"
    );
}

/// An admission step that never decides holds only its own request: the
/// caller gives up (its timeout drops the call), nothing fires, and the task
/// goes on to complete.
#[tokio::test]
async fn a_hanging_admission_bounded_by_its_caller_cancels_nothing() {
    let worker = Worker::default();
    let (saw, release) = (Arc::clone(&worker.saw_token), Arc::clone(&worker.release));
    let h = with(
        worker,
        Admission {
            hang: true,
            ..Admission::default()
        },
        None,
    );
    let (id, stream) = working(&h).await;
    let gave_up = tokio::time::timeout(
        Duration::from_millis(200),
        h.on_cancel_task(cancel(&id), None),
    )
    .await;
    assert!(gave_up.is_err(), "the admission step never answered");
    assert_eq!(stored(&h, &id).await, TaskState::Working);
    release.notify_one();
    assert_eq!(rest(stream).await, [TaskState::Completed]);
    assert!(!saw.load(Ordering::SeqCst), "nothing fired the token");
}

/// The task runs on one replica, the cancel reaches another that refuses
/// it: the store is unchanged and the running executor never sees a cancel.
#[tokio::test]
async fn a_cancel_refused_on_another_replica_leaves_the_task_running() {
    let store: Arc<dyn TaskStore> = Arc::new(InMemoryTaskStore::new());
    let worker = Worker::default();
    let (saw, release) = (Arc::clone(&worker.saw_token), Arc::clone(&worker.release));
    let running = with(worker, Admission::default(), Some(Arc::clone(&store)));
    let other = with(
        Worker::default(),
        Admission {
            refuse: std::sync::Mutex::new(usize::MAX),
            ..Admission::default()
        },
        Some(Arc::clone(&store)),
    );
    let (id, stream) = working(&running).await;
    let refused = other
        .on_cancel_task(cancel(&id), None)
        .await
        .expect_err("refused");
    assert!(is_not_accepted(&refused.to_a2a_error()));
    assert_eq!(stored(&running, &id).await, TaskState::Working);
    release.notify_one();
    assert_eq!(rest(stream).await, [TaskState::Completed]);
    assert!(!saw.load(Ordering::SeqCst));
}

/// The task completes while the cancel's admission is being decided: once
/// admitted, the cancel finds it ended and is refused as not cancelable; no
/// `Canceled` is written over `Completed`.
#[tokio::test]
async fn a_task_completing_during_admission_is_not_canceled_after_it() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let worker = Worker::default();
    let (saw, release) = (Arc::clone(&worker.saw_token), Arc::clone(&worker.release));
    let h = with(
        worker,
        Admission {
            gate: Some(Arc::clone(&gate)),
            ..Admission::default()
        },
        None,
    );
    let (id, stream) = working(&h).await;
    let deciding = tokio::spawn({
        let (h, id) = (Arc::clone(&h), id.clone());
        async move { h.on_cancel_task(cancel(&id), None).await }
    });
    release.notify_one();
    assert_eq!(rest(stream).await, [TaskState::Completed]);
    gate.notify_one();
    let answer = deciding.await.expect("join");
    assert!(
        matches!(
            answer,
            Err(a2a_protocol_server::ServerError::TaskNotCancelable(_))
        ),
        "{answer:?}"
    );
    assert_eq!(stored(&h, &id).await, TaskState::Completed);
    assert!(!saw.load(Ordering::SeqCst));
}

/// A cancel refused once and sent again, by its owner, is accepted the
/// second time, and the task ends `Canceled` exactly once.
#[tokio::test]
async fn a_retry_after_a_refusal_cancels_once() {
    let worker = Worker::default();
    let saw = Arc::clone(&worker.saw_token);
    let h = with(
        worker,
        Admission {
            refuse: std::sync::Mutex::new(1),
            actor: Some("owner"),
            ..Admission::default()
        },
        None,
    );
    let (id, stream) = working(&h).await;
    let owner = HashMap::from([("x-actor".to_owned(), "owner".to_owned())]);
    assert!(h.on_cancel_task(cancel(&id), Some(&owner)).await.is_err());
    assert_eq!(stored(&h, &id).await, TaskState::Working);
    let task = h
        .on_cancel_task(cancel(&id), Some(&owner))
        .await
        .expect("accepted");
    assert_eq!(task.status.state, TaskState::Canceled);
    assert_eq!(rest(stream).await, [TaskState::Canceled]);
    assert!(
        saw.load(Ordering::SeqCst),
        "the accepted cancel fired the token"
    );
}

/// Shutdown and halt are not cancels a caller asked for: an interceptor that
/// refuses every cancel is not consulted, and each still stops the task.
#[tokio::test]
async fn shutdown_and_halt_are_not_vetoed_by_cancel_admission() {
    for halt in [false, true] {
        let worker = Worker::default();
        let saw = Arc::clone(&worker.saw_token);
        let admission = Admission {
            refuse: std::sync::Mutex::new(usize::MAX),
            ..Admission::default()
        };
        let h = with(worker, admission, None);
        let (id, stream) = working(&h).await;
        if halt {
            h.halt(HaltScope::All, "oncall", "test").await;
        } else {
            let _report = h.shutdown().await;
        }
        let states = rest(stream).await;
        assert_eq!(states.len(), 1, "one ending (halt: {halt}): {states:?}");
        assert!(states[0].is_terminal(), "{states:?}");
        assert!(stored(&h, &id).await.is_terminal());
        assert!(saw.load(Ordering::SeqCst), "the token fired (halt: {halt})");
    }
}
