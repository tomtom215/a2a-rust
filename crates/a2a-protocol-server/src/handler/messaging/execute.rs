// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The executor run: spawn, timeout, failure reporting, and release.
//!
//! Everything here happens on the spawned task, after the send path has
//! committed the task row, the event queue and the cancellation token. The
//! one invariant is that those two resources are released exactly once,
//! however the executor ends — which is what [`CleanupGuard`] is for, and why
//! its lifetime is spelled out in [`RequestHandler::spawn_executor`] rather
//! than left to scope.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use super::super::turn_slots::TurnSlots;
use a2a_protocol_extensions::failure::{FailureClass, error_class};
use a2a_protocol_types::error::A2aError;
use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
use a2a_protocol_types::task::TaskStatus;
use tokio::task::JoinHandle;

use crate::executor::AgentExecutor;
use crate::request_context::RequestContext;
use crate::store::tenant::PartitionedTaskKey;
use crate::streaming::{EventQueueManager, EventQueueWriter, InMemoryQueueWriter};

use super::super::budget;
#[cfg(feature = "tracing")]
use super::create::continues;
use super::terminal::{Stop, TerminalTracking};

mod run_timer;
use run_timer::{RunTimer, run_outcome};

use super::super::claims::TurnClaim;
use super::super::event_processing::watched::ExecutorRun;
pub use super::super::event_processing::watched::WatchedExecutor;
use super::super::{CancellationEntry, ExecutorTurn, RequestHandler};

/// The handler's cancellation-token map, as the spawned task holds it.
pub(super) type CancellationTokens =
    Arc<tokio::sync::RwLock<HashMap<PartitionedTaskKey, CancellationEntry>>>;

/// Releases a task's event queue and cancellation token when the executor's
/// future is dropped before reaching its explicit cleanup — a panic, or an
/// abort of the `JoinHandle` (FIX(L5)).
///
/// # Lifetime
///
/// Armed at the top of the spawned future, before the executor runs, and
/// **disarmed** (`key` taken) only after the explicit cleanup at the end
/// of that future has run. So exactly one of the two releases the resources:
///
/// * normal exit, success or handled error — the explicit cleanup runs, then
///   the guard is disarmed, and its `drop` is a no-op;
/// * unwind or abort — the explicit cleanup never runs, the guard drops still
///   armed, and `drop` spawns the release.
///
/// The release is spawned rather than awaited because `Drop` cannot await,
/// and it must not run twice: a resent task (an input-required continuation
/// reuses its id) may by then own a *new* queue and token under the same id,
/// which a stray second release would destroy.
struct CleanupGuard {
    key: Option<PartitionedTaskKey>,
    queue_mgr: EventQueueManager,
    tokens: CancellationTokens,
    turn: Arc<ExecutorTurn>,
}

/// Removes `key` from `tokens` only if it still refers to `turn`, so a
/// late-exiting or panicked executor can never remove a newer turn's token
/// registered under the same `(partition, task_id)`.
async fn remove_turn_token(
    tokens: &CancellationTokens,
    key: &PartitionedTaskKey,
    turn: &Arc<ExecutorTurn>,
) {
    let mut map = tokens.write().await;
    if map
        .get(key)
        .is_some_and(|entry| Arc::ptr_eq(&entry.turn, turn))
    {
        map.remove(key);
    }
}

impl Drop for CleanupGuard {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            let qmgr = self.queue_mgr.clone();
            let tokens = Arc::clone(&self.tokens);
            let turn = Arc::clone(&self.turn);
            let finished = Arc::clone(&turn);
            // No reader is left, so no more messages are taken.
            if let Some(inbox) = turn.inbox() {
                inbox.close();
            }
            // Without a runtime nothing can run the release; the turn is
            // still marked finished, which needs no await (audit D-23).
            if !super::drop_spawn::spawn(async move {
                qmgr.destroy_key(&key).await;
                remove_turn_token(&tokens, &key, &turn).await;
                turn.finished.cancel();
            }) {
                finished.finished.cancel();
            }
        }
    }
}

/// A blocking send's executor, built at commit and run by the task that
/// collects its events — one task per blocking send instead of two.
///
/// Nothing in the executor's future runs, and so nothing in it is armed,
/// until it is first polled: dropped unrun, the task's queue, token and turn
/// would never be released and the task would stay `Submitted`. So `Drop`
/// spawns it exactly as [`RequestHandler::spawn_executor`] would have, and
/// the only way to skip that is to take it with [`Self::watch`].
pub struct DeferredExecutor {
    run: Option<ExecutorRun>,
    tracker: tokio_util::task::TaskTracker,
}

impl DeferredExecutor {
    /// Spawns the executor on the handler's tracker, as
    /// [`RequestHandler::spawn_executor`] does.
    pub fn spawn(mut self) -> JoinHandle<()> {
        self.run.take().map_or_else(
            || self.tracker.spawn(async {}),
            |run| self.tracker.spawn(run),
        )
    }

    /// Takes the executor, to be run in the caller's own task.
    pub fn watch(mut self) -> WatchedExecutor {
        WatchedExecutor::Inline(self.run.take())
    }
}

impl Drop for DeferredExecutor {
    fn drop(&mut self) {
        if let Some(run) = self.run.take() {
            // Dropped outside a runtime there is nothing to run it on; it is
            // dropped, which runs its cleanup guard's destructor (audit D-23).
            if let Some(handle) = super::drop_spawn::runtime() {
                drop(self.tracker.spawn_on(run, &handle));
            }
        }
    }
}

impl RequestHandler {
    /// Spawns the executor for a task whose queue, token and row all exist.
    pub(super) fn spawn_executor(
        &self,
        ctx: RequestContext,
        writer: Arc<InMemoryQueueWriter>,
        slots: TurnSlots,
        turn: Arc<ExecutorTurn>,
        claim: Option<Arc<TurnClaim>>,
    ) -> JoinHandle<()> {
        self.in_flight
            .executors()
            .spawn(self.executor_future(ctx, writer, slots, turn, claim))
    }

    /// Builds the executor for a task whose queue, token and row all exist,
    /// to be run by the task that collects its events.
    pub(super) fn defer_executor(
        &self,
        ctx: RequestContext,
        writer: Arc<InMemoryQueueWriter>,
        slots: TurnSlots,
        turn: Arc<ExecutorTurn>,
        claim: Option<Arc<TurnClaim>>,
    ) -> DeferredExecutor {
        DeferredExecutor {
            run: Some(Box::pin(
                self.executor_future(ctx, writer, slots, turn, claim),
            )),
            tracker: self.in_flight.executors().clone(),
        }
    }

    /// The executor span of the turn `ctx`. Opened before `ctx` moves into
    /// the executor's future: the span records the ids, the agent, the turn's
    /// lineage (ADR 0034) and — when captured — the request's message when it
    /// is created. The call's own span learns the task and context here too,
    /// the first point both are known.
    fn open_executor_span(&self, ctx: &RequestContext) -> crate::rpc_span::ExecutorSpan {
        #[cfg(feature = "tracing")]
        crate::rpc_span::record_task(&ctx.task_id.0, Some(ctx.context_id.as_ref()));
        let span = crate::rpc_span::ExecutorSpan::open(
            &ctx.task_id.0,
            ctx.context_id.as_ref(),
            self.agent_card.as_ref(),
            self.span_settings,
            &ctx.message,
        );
        #[cfg(feature = "tracing")]
        span.record_lineage(ctx.lineage());
        span
    }

    /// The executor's whole run, from its first poll to its cleanup.
    ///
    /// The future owns the only writer clone needed, so the channel closes —
    /// and readers see EOF — when the executor finishes. It also owns the
    /// tenant's concurrency permit and the admission gate's, which are
    /// returned when the future ends, however it ends: dropping the future
    /// drops them.
    fn executor_future(
        &self,
        ctx: RequestContext,
        writer: Arc<InMemoryQueueWriter>,
        slots: TurnSlots,
        turn: Arc<ExecutorTurn>,
        claim: Option<Arc<TurnClaim>>,
    ) -> impl std::future::Future<Output = ()> + Send + 'static {
        let executor = Arc::clone(&self.executor);
        let metrics = Arc::clone(&self.metrics);
        let steering_metrics = Arc::clone(&self.metrics);
        let task_id = ctx.task_id.clone();
        let event_queue_mgr = self.event_queue_manager.clone();
        let cancel_tokens = Arc::clone(&self.cancellation_tokens);
        // Resolved here, not inside the future: `TenantContext` is a task-local
        // and `tokio::spawn` does not inherit it. A per-tenant override wins
        // over the handler-wide default; `None` on the tenant means "use the
        // handler's", which is what the field has always documented.
        let executor_timeout = self
            .tenant_limits()
            .and_then(|limits| limits.executor_timeout)
            .or(self.executor_timeout);

        // Captured for the same reason and re-entered below. Without this the
        // executor — and every store call it makes — ran under the empty
        // tenant, so a tenant-aware store partitioned the executor's writes
        // away from the request that caused them. The background event
        // processor and the sync collector already do exactly this; this
        // spawn was the one that did not.
        let tenant = crate::store::tenant::TenantContext::capture();
        let key = PartitionedTaskKey::new(tenant.partition(), task_id.clone());
        let shutdown = self.in_flight.shutdown_token();
        let expose_internal = self.interceptors.exposes_internal_errors();
        let audit = self.audit_hook();

        let span = self.open_executor_span(&ctx);
        #[cfg(feature = "tracing")]
        let recorder = span.recorder(continues(&ctx.task_id, ctx.stored_task.as_ref()));
        // Boxed once, here: this state machine is tens of kilobytes (it holds
        // the request context and every `await` of the run), and `scope`,
        // `instrument`, the task tracker and `tokio::spawn` each move their
        // argument by value, so unboxed each layer copied all of it
        // (callgrind, 2026-11-11: about 36,000 bytes per layer per request).
        let run: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> =
            Box::pin(async move {
                // Owned by this future, so the slots are returned when the
                // executor finishes, fails, panics, or is aborted.
                let _slots = slots.into_parts();
                // The turn's claim (`handler::claims`) is held by this future,
                // which reads it when the executor returns (`Stop::after_run`),
                // and by the turn's event consumer: released when the last of the
                // two ends, so no write of this turn comes after another
                // replica's next.
                trace_debug!(task_id = %ctx.task_id, "executor started");

                // Armed before the executor runs; see the type's docs for when it
                // fires. There is no `catch_unwind` here — the guard *is* the
                // panic handling.
                let mut cleanup_guard = CleanupGuard {
                    key: Some(key.clone()),
                    queue_mgr: event_queue_mgr.clone(),
                    tokens: Arc::clone(&cancel_tokens),
                    turn: Arc::clone(&turn),
                };

                // Before the executor runs, so the run is registered first.
                if let Some((sink, audit_metrics)) = &audit {
                    Arc::clone(sink)
                        .record_run_started(&ctx, &**audit_metrics)
                        .await;
                }

                let writer =
                    TerminalTracking::new(writer, Arc::clone(&turn)).with_budget(ctx.budget());
                #[cfg(feature = "tracing")]
                let writer = writer.with_recorder(recorder);
                let run = RunTimer::start(metrics);
                let result = budget::run_bounded(&ctx, executor_timeout, |timeout| {
                    run_executor(executor.as_ref(), &ctx, &writer, timeout, expose_internal)
                })
                .await;
                turn.close_inbox(&*steering_metrics, &task_id);
                let stop =
                    Stop::after_run(&turn, shutdown.is_cancelled(), claim.is_some(), &*executor);
                run.finish(run_outcome(
                    &result,
                    stop != Stop::No || ctx.cancellation_token.is_cancelled(),
                ));
                writer
                    .finish_run(executor.as_ref(), &ctx, result, stop)
                    .await;
                // The queue is released, and a continuation admitted, only once
                // the turn's events are logged and stored: its numbering resumes
                // from the log, and the task row has one writer at a time.
                writer.settled().await;
                // Drop the writer so the channel closes and readers see EOF.
                drop(writer);
                // Explicit cleanup, then disarm the guard so it does not release
                // a second time on normal exit.
                event_queue_mgr.destroy_key(&key).await;
                remove_turn_token(&cancel_tokens, &key, &turn).await;
                cleanup_guard.key = None;
                // Last: a continuation waiting in admission may now lease
                // a queue and register a token under the same id.
                turn.finished.cancel();
            });
        span.instrument(tenant.scope(run))
    }
}

/// Runs the executor under the resolved timeout, if there is one.
///
/// A timeout is reported as an internal error, so it takes the same failure
/// path as an executor that returned `Err`. An executor's own error is
/// classified by [`error_class`]: a class the executor recorded on it with
/// `set_error_class` (as the client's `From<ClientError>` does for a
/// delegated call's timeout) wins over the one its code implies.
/// An executor's internal error has its text withheld (SEC-07); a deadline's stays.
async fn run_executor(
    executor: &dyn AgentExecutor,
    ctx: &RequestContext,
    writer: &dyn EventQueueWriter,
    timeout: Option<Duration>,
    expose_internal: bool,
) -> Result<(), (A2aError, FailureClass)> {
    let own = |mut e: A2aError| {
        let class = error_class(&e);
        crate::error::withhold_for_task(&mut e, &ctx.task_id, expose_internal);
        (e, class)
    };
    let Some(timeout) = timeout else {
        return executor.execute(ctx, writer).await.map_err(own);
    };
    match tokio::time::timeout(timeout, executor.execute(ctx, writer)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(own(e)),
        // A deadline is a bound that was hit, not an agent that broke, and
        // the classes exist so a caller can tell those apart: an identical
        // retry hits the identical deadline, a retry with more budget need
        // not.
        Err(_) => Err((
            A2aError::internal(format!("executor timed out after {}s", timeout.as_secs())),
            FailureClass::BudgetExhausted,
        )),
    }
}

/// Writes the `Failed` status update for an executor that returned `Err`.
///
/// The error text travels twice, for two audiences. `status.message` is the
/// spec's field for "additional status updates for the client", and it is
/// what the sync collector copies onto the task, so a blocking `SendMessage`
/// — and every `GetTask` after it — returns a `Failed` task that says why.
/// `metadata.error` is where streaming callers have always read it, and it
/// stays for them.
pub(super) async fn write_failure_event(
    writer: &dyn EventQueueWriter,
    ctx: &RequestContext,
    error: &A2aError,
    class: FailureClass,
) {
    trace_error!(task_id = %ctx.task_id, error = %error, "executor failed");
    let fail_event = StreamResponse::StatusUpdate(
        TaskStatusUpdateEvent::new(
            ctx.task_id.clone(),
            ctx.context_id.clone(),
            failure_status(ctx, error, class),
        )
        .with_metadata(serde_json::json!({ "error": error.to_string() })),
    );
    if let Err(_write_err) = writer.write(fail_event).await {
        trace_error!(
            task_id = %ctx.task_id,
            error = %_write_err,
            "failed to write failure event to queue"
        );
    }
}

/// The `Failed` status, carrying the error as an agent-role message with one
/// text part.
pub(super) fn failure_status(
    ctx: &RequestContext,
    error: &A2aError,
    class: FailureClass,
) -> TaskStatus {
    // An executor that classified for itself emits its own terminal status
    // and never reaches here.
    crate::handler::event_processing::end_status::failed_status(
        &crate::handler::event_processing::end_status::FailReason::Executor { error, class },
        &ctx.task_id,
        &ctx.context_id,
    )
}

#[cfg(test)]
#[path = "execute_tests.rs"]
mod tests;
