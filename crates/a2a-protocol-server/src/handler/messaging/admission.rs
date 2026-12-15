// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Admission: may this send start an executor for this task right now?
//!
//! Two refusals, both made before any side effect is committed so that a
//! refused request leaves nothing behind: a task that already has an
//! executor in flight, and a server at its concurrent-stream cap. The
//! tenant's own concurrency slot is taken earlier still, in
//! [`concurrency`](super::super::concurrency).

use std::sync::Arc;

use a2a_protocol_types::task::{Task, TaskId};

use super::super::RequestHandler;
use super::basis::LeaseRead;
use super::decisions::second_send_blocked;
use crate::error::{ServerError, ServerResult};
use crate::store::tenant::{PartitionedTaskKeyRef, TenantContext};
use crate::streaming::{InMemoryQueueReader, InMemoryQueueWriter, QueueConsumer, QueueLease};

/// What a successful lease hands the send path: the writer the executor will
/// own, the first reader, the persistence receiver when a background
/// processor was requested, and the task as the lease read it to number the
/// turn, which a continuation's save is built from ([`LeaseRead`]).
pub(super) type LeasedQueue = (
    Arc<InMemoryQueueWriter>,
    InMemoryQueueReader,
    Option<crate::streaming::event_queue::PersistenceRx>,
    Option<LeaseRead>,
);

impl RequestHandler {
    /// Rejects a second send that targets a task already being processed.
    ///
    /// A live (non-cancelled) cancellation token means an executor is in
    /// flight for this `task_id`; a concurrent send would spawn a *second*
    /// executor and overwrite the first's token, leaving the original work
    /// uncancelable and racing on store writes. Only reachable when a client
    /// explicitly reuses a `task_id` (continuations); fresh sends generate a
    /// unique id. Must be called under the per-context lock so it is atomic
    /// with the token insert that follows.
    ///
    /// One in-flight executor is waited for rather than refused, by
    /// [`Self::wait_for_parked_turn`], which the caller runs first under the
    /// same lock: one whose latest state parked the task at `input-required`
    /// or `auth-required` (N21). The client has been told to answer, and may
    /// do so before the executor's future has returned and released its
    /// token — a blocking response returns on the interrupted state, and a
    /// stream delivers it, without waiting for that. Refusing that
    /// continuation with "wait for input-required" contradicted the state
    /// the client had just been sent. An executor still running past that
    /// wait's bound is refused here, so two executors never run for one
    /// task. The turn is marked parked before the interrupted state is
    /// broadcast, so a client answering that state finds it parked.
    ///
    /// # Errors
    ///
    /// [`ServerError::UnsupportedOperation`] while the task's executor runs.
    pub(super) async fn reject_in_flight_send(&self, task_id: &TaskId) -> ServerResult<()> {
        let still_blocked = if self.task_store.isolates_tenants() {
            let tokens = self.cancellation_tokens.read().await;
            TenantContext::with_partition(|partition| {
                tokens
                    .get(PartitionedTaskKeyRef::new(partition, task_id).as_lookup())
                    .is_some_and(second_send_blocked)
            })
        } else {
            // An unisolated store (`accept_unisolated_tenants`) holds only one
            // shared row per `TaskId` across all tenants, so any live turn on
            // that id must still block a concurrent executor from trampling it.
            self.cancellation_tokens
                .read()
                .await
                .iter()
                .any(|(key, entry)| key.task_id() == task_id && second_send_blocked(entry))
        };
        if !still_blocked {
            return Ok(());
        }
        Err(ServerError::UnsupportedOperation(format!(
            "task {task_id} is already being processed; \
                     wait for it to reach input-required or a terminal state before sending again"
        )))
    }

    /// Waits, bounded by
    /// [`executor_drain_timeout`](crate::handler::HandlerLimits::executor_drain_timeout),
    /// for the in-flight turn of `task_id` to finish when its latest state
    /// parked the task; whether there was such a turn.
    ///
    /// The turn finishes once its executor has returned and its events are
    /// stored ([`InMemoryQueueWriter::settled`](crate::streaming::InMemoryQueueWriter)),
    /// so a send that waited here reads the task as that turn left it.
    pub(super) async fn wait_for_parked_turn(&self, task_id: &TaskId) -> bool {
        let parked_turn = {
            let tokens = self.cancellation_tokens.read().await;
            TenantContext::with_partition(|partition| {
                tokens
                    .get(PartitionedTaskKeyRef::new(partition, task_id).as_lookup())
                    .filter(|entry| second_send_blocked(entry) && entry.turn.is_parked())
                    .map(|entry| Arc::clone(&entry.turn))
            })
        };
        let Some(turn) = parked_turn else {
            return false;
        };
        // Notify a parked executor (e.g. waiting on an out-of-band credential
        // in AUTH_REQUIRED, spec §7.6.1) that a continuation arrived so it can
        // yield immediately instead of waiting out `executor_drain_timeout`.
        turn.request_continuation();
        // The executor releases its queue and token, then cancels `finished`.
        let _ = tokio::time::timeout(
            self.limits.executor_drain_timeout,
            turn.finished.cancelled(),
        )
        .await;
        true
    }

    /// `stored`, or, when a turn of `task_id` had parked the task, the task
    /// as that turn left it once it finished.
    ///
    /// A client may answer the moment its stream reports `input-required`,
    /// which is before the turn that asked has stored its last events. A
    /// continuation built from the task read before then saved over them:
    /// an artifact the turn produced was lost from the task, and an approval
    /// request was not yet there to be decided. So a send waits for that turn
    /// here, before its approval check and before
    /// [`Self::reject_in_flight_send`] checks for the turn, and goes on from
    /// the task as the turn left it.
    ///
    /// # Errors
    ///
    /// The store's, when the task cannot be read again.
    pub(super) async fn settled_task(
        &self,
        task_id: &TaskId,
        stored: Option<Task>,
    ) -> ServerResult<Option<Task>> {
        if !self.wait_for_parked_turn(task_id).await {
            return Ok(stored);
        }
        Ok(self.task_store.get(task_id).await?.or(stored))
    }

    /// Leases the task's event queue, which must happen before any other
    /// side effect so hitting the concurrent-stream cap is detected first.
    ///
    /// Leasing distinguishes capacity exhaustion from an already-existing
    /// queue (see [`QueueLease`]); the old `get_or_create` collapsed both to a
    /// `None` reader, so a cap rejection was misreported as an internal error
    /// and left the task orphaned in `Submitted` with a leaked token.
    ///
    /// # Errors
    ///
    /// * [`ServerError::UnsupportedOperation`] when a queue already exists
    ///   for the task. That means either a concurrent send is racing us, or a
    ///   previous executor's queue outlived its cancelled/swept token.
    ///   Proceeding down the old `Existing` path spawned a SECOND executor
    ///   sharing the queue with NO persistence channel — silently dropping
    ///   every state transition and push notification for the resent task
    ///   (it was stuck in `Submitted`) while racing the original executor on
    ///   store writes. Rejecting is the alternative to corrupting state.
    /// * [`ServerError::Overloaded`] at the concurrent-stream cap.
    ///
    /// `fresh` is a task whose id this send minted: its log is empty and it
    /// has no row, so its numbering starts at 0 without reading either.
    /// `known` is the task as read under the turn's claim, with its position,
    /// which the lease uses instead of reading the row again.
    pub(super) async fn lease_event_queue(
        &self,
        task_id: &TaskId,
        use_background: bool,
        fresh: bool,
        known: Option<LeaseRead>,
    ) -> ServerResult<LeasedQueue> {
        let capacity = self
            .tenant_limits()
            .and_then(|limits| limits.event_queue_capacity);
        match self
            .event_queue_manager
            .lease(
                task_id,
                if use_background {
                    QueueConsumer::Background
                } else {
                    QueueConsumer::Collector
                },
                capacity,
            )
            .await
        {
            QueueLease::Created {
                writer,
                mut reader,
                persistence_rx,
            } => {
                // Resume the log's numbering before the executor can write.
                // The queue is per-turn, but the log is per-task: a task
                // parked at `input-required` and then continued gets a fresh
                // writer, and since appends are idempotent *by position* a
                // counter restarting at 1 would collide with the previous
                // turn's positions and have every event of this turn silently
                // dropped. Here, and not inside `write`, because this is the
                // one moment no event can be in flight.
                let mut read = None;
                if self.task_store.supports_event_log() {
                    // A failed read must not become `0`. Seeding at 0 restarts
                    // the numbering at 1, and because appends are idempotent
                    // *by position* every event of this turn then lands on a
                    // position the previous turn already holds and is swallowed
                    // as a replay — the exact silent loss the seeding exists to
                    // prevent, and invisible, because the sequence has no gap
                    // to show for it. A refused send is recoverable by retrying;
                    // a turn whose events were never recorded is not.
                    match self.resume_after(task_id, fresh, known).await {
                        Ok((seq, lease_read)) => {
                            read = lease_read;
                            writer.seed_seq(seq);
                            // A lag catch-up resumes after the previous
                            // turns, which this stream does not carry.
                            reader.starting_after(seq);
                        }
                        Err(e) => {
                            // The lease is already registered, so returning
                            // without releasing it would wedge the task as
                            // `Existing` for every later send.
                            drop((writer, reader, persistence_rx));
                            self.event_queue_manager.destroy(task_id).await;
                            return Err(unreadable_log(&*self.metrics, task_id, &e));
                        }
                    }
                }
                Ok((writer, reader, persistence_rx, read))
            }
            QueueLease::Existing => Err(ServerError::UnsupportedOperation(format!(
                "task {task_id} is already being processed; wait for it to reach \
                     input-required or a terminal state before sending again"
            ))),
            QueueLease::BytesExhausted => Err(ServerError::Overloaded(
                "buffered events hold more than nine tenths of the server's byte budget \
                 for them; retry later"
                    .to_owned(),
            )),
            QueueLease::CapacityExhausted => Err(self.stream_cap_refusal()),
        }
    }

    /// The position a new turn's events are numbered after: the later of the
    /// log's end and the position the stored task reflects.
    ///
    /// They differ when an append failed. The processor carries on past a
    /// failed append and stores the event's effect with its position, so the
    /// stored task can reflect `P` while the log ends before it. Numbering from
    /// the log's end alone gave the next turn's first event that same `P`, and
    /// a subscriber already past `P` — one that started from the stored
    /// position, or one that saw the failed event live — dropped it as
    /// delivered. Past both, the failed position is a hole in the log, which a
    /// replay reports, and no position names two events.
    ///
    /// The task read with its position comes back too, when the store reports
    /// one: a continuation's save is built from it and records that position
    /// (since 2026-10-20, [`LeaseRead`]), which is never past the number
    /// returned here.
    async fn resume_after(
        &self,
        task_id: &TaskId,
        fresh: bool,
        known: Option<LeaseRead>,
    ) -> a2a_protocol_types::error::A2aResult<(u64, Option<LeaseRead>)> {
        if fresh {
            // What the reads below would answer for an id minted in this
            // send, without their two round trips.
            return Ok((0, None));
        }
        let end = match self.task_store.event_log() {
            Some(log) => log.last_event_seq(task_id).await?,
            None => 0,
        };
        let read = match known {
            Some(read) => Some(read),
            None => self
                .task_store
                .get_with_position(task_id)
                .await?
                .map(|(task, position)| LeaseRead::new(task, position)),
        };
        let seq = read
            .as_ref()
            .and_then(LeaseRead::position)
            .map_or(end, |pos| end.max(pos));
        Ok((seq, read))
    }
}

impl RequestHandler {
    /// The refusal of a stream past the server's concurrent-stream cap,
    /// counted with its cause (audit H11).
    fn stream_cap_refusal(&self) -> ServerError {
        self.metrics
            .on_refusal(crate::metrics::control::refusal::STREAM_CAP);
        let cap = self
            .event_queue_manager
            .max_concurrent_queues()
            .map_or_else(String::new, |n| format!(" ({n})"));
        ServerError::Overloaded(format!(
            "server at maximum concurrent stream capacity{cap}; retry later"
        ))
    }
}

/// The refusal of a turn whose log position could not be read.
///
/// It is at lease time, before the executor runs and with the queue just
/// destroyed: nothing ran, so a store that is only unavailable for now is
/// answered as a new task's send is in the same blip, 503 with `Retry-After`,
/// not a 500 that says retrying will not help (audit D-16).
fn unreadable_log(
    metrics: &dyn crate::metrics::Metrics,
    task_id: &TaskId,
    e: &a2a_protocol_types::error::A2aError,
) -> ServerError {
    let refusal = format!(
        "task {task_id}: could not read the event log's last position, so this turn's \
         events could not be numbered without colliding with the previous turn's: {e}"
    );
    if e.is_unavailable() {
        metrics.on_refusal(crate::metrics::control::refusal::EVENT_LOG);
        ServerError::Overloaded(refusal)
    } else {
        ServerError::Internal(refusal)
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Arc;

    use a2a_protocol_types::error::{A2aError, A2aResult};
    use a2a_protocol_types::params::ListTasksParams;
    use a2a_protocol_types::responses::TaskListResponse;
    use a2a_protocol_types::task::{Task, TaskId};

    use crate::builder::RequestHandlerBuilder;
    use crate::error::ServerError;
    use crate::executor::AgentExecutor;
    use crate::request_context::RequestContext;
    use crate::store::TaskStore;
    use crate::streaming::EventQueueWriter;

    struct NoopExecutor;

    impl AgentExecutor for NoopExecutor {
        fn execute<'a>(
            &'a self,
            _ctx: &'a RequestContext,
            _queue: &'a dyn EventQueueWriter,
        ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
            Box::pin(async { Ok(()) })
        }
    }

    /// A store that keeps a log but cannot say where it is — a pool that has
    /// gone away, or `SQLITE_BUSY` under contention. Says so with `error`.
    struct UnreadableLogStore(fn() -> A2aError);

    impl crate::store::TaskRepository for UnreadableLogStore {
        fn save<'a>(
            &'a self,
            _t: &'a Task,
        ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
            Box::pin(async { Ok(()) })
        }
        fn get<'a>(
            &'a self,
            _id: &'a TaskId,
        ) -> Pin<Box<dyn Future<Output = A2aResult<Option<Task>>> + Send + 'a>> {
            Box::pin(async { Ok(None) })
        }
        fn list<'a>(
            &'a self,
            _p: &'a ListTasksParams,
        ) -> Pin<Box<dyn Future<Output = A2aResult<TaskListResponse>> + Send + 'a>> {
            Box::pin(async { Ok(TaskListResponse::new(vec![])) })
        }
        fn insert_if_absent<'a>(
            &'a self,
            _t: &'a Task,
        ) -> Pin<Box<dyn Future<Output = A2aResult<bool>> + Send + 'a>> {
            Box::pin(async { Ok(true) })
        }
        fn delete<'a>(
            &'a self,
            _id: &'a TaskId,
        ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
            Box::pin(async { Ok(()) })
        }
    }

    impl crate::store::EventLog for UnreadableLogStore {
        fn append_event<'a>(
            &'a self,
            _id: &'a TaskId,
            _seq: u64,
            _event: &'a a2a_protocol_types::events::StreamResponse,
        ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
            Box::pin(async { Ok(()) })
        }
        fn last_event_seq<'a>(
            &'a self,
            _id: &'a TaskId,
        ) -> Pin<Box<dyn Future<Output = A2aResult<u64>> + Send + 'a>> {
            let error = (self.0)();
            Box::pin(async move { Err(error) })
        }
        fn read_events<'a>(
            &'a self,
            _id: &'a TaskId,
            _after: u64,
            _limit: usize,
        ) -> Pin<Box<dyn Future<Output = A2aResult<Vec<crate::store::RecordedEvent>>> + Send + 'a>>
        {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn earliest_event_seq<'a>(
            &'a self,
            _id: &'a TaskId,
        ) -> Pin<Box<dyn Future<Output = A2aResult<Option<u64>>> + Send + 'a>> {
            Box::pin(async { Ok(None) })
        }
        fn trim_event_log<'a>(
            &'a self,
            _id: &'a TaskId,
            _below: u64,
        ) -> Pin<Box<dyn Future<Output = A2aResult<u64>> + Send + 'a>> {
            Box::pin(async { Ok(0) })
        }
    }

    impl TaskStore for UnreadableLogStore {
        fn event_log(&self) -> Option<&dyn crate::store::EventLog> {
            Some(self)
        }
    }

    /// Counts the event log's refusals.
    #[derive(Default)]
    struct Refusals(std::sync::atomic::AtomicUsize);

    impl Refusals {
        fn count(&self) -> usize {
            self.0.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl crate::metrics::Metrics for Refusals {
        fn on_refusal(&self, cause: &str) {
            if cause == crate::metrics::control::refusal::EVENT_LOG {
                self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        }
    }

    /// The defect this guards: the seed used to be `.unwrap_or(0)`. A store
    /// that could not report its last position therefore restarted the
    /// numbering at 1, and because appends are idempotent *by position* every
    /// event of the continuation landed on a position the first turn already
    /// held and was swallowed — a whole turn missing from the log, with a
    /// dense sequence and no error to show for it.
    #[tokio::test]
    async fn an_unreadable_log_position_refuses_the_lease_rather_than_renumbering() {
        let refusals = Arc::new(Refusals::default());
        let handler = RequestHandlerBuilder::new(NoopExecutor)
            .without_agent_card()
            .with_task_store(UnreadableLogStore(|| {
                A2aError::internal("the pool is gone")
            }))
            .with_metrics(Arc::clone(&refusals))
            .build()
            .expect("handler");

        let task_id = TaskId("t-1".to_owned());
        let err = handler
            .lease_event_queue(&task_id, true, false, None)
            .await
            .expect_err("an unreadable log position must refuse the lease");

        assert!(
            matches!(err, ServerError::Internal(_)),
            "expected an internal error, got {err:?}"
        );
        assert_eq!(refusals.count(), 0, "a failure, not a refusal");

        // And the refusal must not wedge the task: the queue it created has to
        // be released, or every later send for this id reports "already being
        // processed" forever.
        assert_eq!(
            handler.event_queue_manager.active_count().await,
            0,
            "the failed lease must leave no queue behind"
        );
    }

    /// A store that is only unavailable for now (a busy database, a pool at
    /// its limit) refuses the continuation as it refuses a new task in the
    /// same blip: 503 with `Retry-After`, not 500 (audit D-16). The task
    /// still is not renumbered and nothing is left behind.
    #[tokio::test]
    async fn an_unavailable_store_refuses_the_lease_as_overloaded() {
        let refusals = Arc::new(Refusals::default());
        let handler = RequestHandlerBuilder::new(NoopExecutor)
            .without_agent_card()
            .with_task_store(UnreadableLogStore(|| {
                A2aError::unavailable("the database is busy")
            }))
            .with_metrics(Arc::clone(&refusals))
            .build()
            .expect("handler");

        let task_id = TaskId("t-1".to_owned());
        let err = handler
            .lease_event_queue(&task_id, true, false, None)
            .await
            .expect_err("an unreadable log position must refuse the lease");

        assert!(
            matches!(err, ServerError::Overloaded(_)),
            "expected overloaded, got {err:?}"
        );
        assert_eq!(refusals.count(), 1, "counted as the event log's refusal");
        assert_eq!(err.http_status(), 503);
        assert!(err.retry_after().is_some(), "{err:?}");
        assert_eq!(handler.event_queue_manager.active_count().await, 0);
    }
}
