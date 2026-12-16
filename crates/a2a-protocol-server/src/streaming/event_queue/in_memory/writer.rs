// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! [`InMemoryQueueWriter`], persistence channel handoff, v1.1 event stamping,
//! and subscriber attachment.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use a2a_protocol_types::error::{A2aError, A2aResult};
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::task::{ContextId, TaskId};
use tokio::sync::{broadcast, mpsc};

use super::reader::{InMemoryQueueReader, carries_terminal_state};
use super::writer_ops::Ticket;
use crate::limits::TerminalConfirmation;
use crate::streaming::event_queue::StreamEvent;

/// A zero-allocation writer that counts bytes written without storing them.
///
/// Used by [`InMemoryQueueWriter::write`] to measure serialized event size
/// without performing a full allocation — avoiding the "double serialization"
/// penalty (serialize once here for size, then again in the SSE layer).
pub(super) struct CountingWriter(pub(super) usize);

impl std::io::Write for CountingWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

// ── InMemoryQueueWriter ──────────────────────────────────────────────────────

/// A send failure with its item dropped.
const fn strip<T>(e: &mpsc::error::SendTimeoutError<T>) -> mpsc::error::SendTimeoutError<()> {
    match e {
        mpsc::error::SendTimeoutError::Timeout(_) => mpsc::error::SendTimeoutError::Timeout(()),
        mpsc::error::SendTimeoutError::Closed(_) => mpsc::error::SendTimeoutError::Closed(()),
    }
}

/// Where a writer hands each event for persistence.
#[derive(Clone)]
pub(in crate::streaming::event_queue) enum PersistenceTx {
    /// A deep copy of each event in its own slot: the channel
    /// [`new_in_memory_queue_with_persistence`](crate::streaming::event_queue::new_in_memory_queue_with_persistence)
    /// returns, whose item type is public API.
    Owned(mpsc::Sender<A2aResult<StreamEvent>>),
    /// The broadcast ring's own `Arc`: the handler's queues. A slot is a
    /// pointer, so the channel's first block is 256 bytes rather than 11.5
    /// KB, and handing an event over is a reference count, not a deep copy.
    Shared(mpsc::Sender<crate::streaming::event_queue::Shared>),
}

/// What a non-waiting hand-off did.
pub(super) enum Handoff {
    Sent,
    Closed,
    Full,
}

impl PersistenceTx {
    /// Hands `event` over if the channel has room, without waiting.
    pub(super) fn try_hand_off(&self, event: &crate::streaming::event_queue::Shared) -> Handoff {
        use mpsc::error::TrySendError;
        let sent = match self {
            Self::Owned(tx) => tx.try_send((**event).clone()).map_err(|e| match e {
                TrySendError::Full(_) => Handoff::Full,
                TrySendError::Closed(_) => Handoff::Closed,
            }),
            Self::Shared(tx) => tx.try_send(Arc::clone(event)).map_err(|e| match e {
                TrySendError::Full(_) => Handoff::Full,
                TrySendError::Closed(_) => Handoff::Closed,
            }),
        };
        sent.map_or_else(|failed| failed, |()| Handoff::Sent)
    }

    /// Resolves once the consumer has dropped its receiver.
    async fn closed(&self) {
        match self {
            Self::Owned(tx) => tx.closed().await,
            Self::Shared(tx) => tx.closed().await,
        }
    }

    /// Hands `event` over, waiting up to `timeout` for room.
    pub(super) async fn send_within(
        &self,
        event: &crate::streaming::event_queue::Shared,
        timeout: std::time::Duration,
    ) -> Result<(), mpsc::error::SendTimeoutError<()>> {
        match self {
            Self::Owned(tx) => tx
                .send_timeout((**event).clone(), timeout)
                .await
                .map_err(|e| strip(&e)),
            Self::Shared(tx) => tx
                .send_timeout(Arc::clone(event), timeout)
                .await
                .map_err(|e| strip(&e)),
        }
    }
}

/// Per-turn state for stamping monotonic generations, timestamps, and artifact
/// metadata onto outbound stream events before broadcast and persistence.
#[derive(Debug, Default)]
struct V11StampState {
    enabled: bool,
    generation: i64,
    created_at: Option<String>,
    last_updated_at: Option<String>,
    artifacts: std::collections::HashMap<
        a2a_protocol_types::artifact::ArtifactId,
        (i64, a2a_protocol_types::message::MessageRole, usize),
    >,
}

/// Deferred update to [`V11StampState`] applied only once the write succeeds.
pub(super) struct V11Commit {
    generation: i64,
    updated_at: String,
    artifact: Option<(
        a2a_protocol_types::artifact::ArtifactId,
        i64,
        a2a_protocol_types::message::MessageRole,
        usize,
    )>,
}

/// Extracts sub-millisecond fractional digits (4th through 9th digit after `.`)
/// scaled to nanoseconds (`0..1_000_000`) for exact tie-breaking within one
/// millisecond.
fn sub_millis_nanos(s: &str) -> u32 {
    let b = s.as_bytes();
    let Some(frac) = b.get(19..).and_then(|r| r.strip_prefix(b".")) else {
        return 0;
    };
    let digits = frac.iter().take_while(|c| c.is_ascii_digit()).skip(3);
    let mut scale = 100_000_u32;
    let mut nanos = 0_u32;
    for &d in digits.take(6) {
        nanos += u32::from(d - b'0') * scale;
        scale /= 10;
    }
    nanos
}

fn monotonic_timestamp(existing: Option<&str>, floor: Option<&str>) -> String {
    match (
        existing.and_then(|s| a2a_protocol_types::parse_iso8601_to_unix_millis(s).map(|m| (s, m))),
        floor.and_then(|s| a2a_protocol_types::parse_iso8601_to_unix_millis(s).map(|m| (s, m))),
    ) {
        (Some((s, m)), Some((fs, fm)))
            if m > fm || (m == fm && sub_millis_nanos(s) >= sub_millis_nanos(fs)) =>
        {
            s.to_owned()
        }
        (Some((s, _)), None) => s.to_owned(),
        (_, Some((fs, _))) => a2a_protocol_types::monotonic_utc_now_iso8601(Some(fs)),
        (None, None) => a2a_protocol_types::utc_now_iso8601(),
    }
}

/// In-memory [`EventQueueWriter`](crate::streaming::EventQueueWriter) backed by a `broadcast` channel sender.
///
/// Supports multiple concurrent readers (fan-out) via [`subscribe()`](Self::subscribe).
/// Enforces a maximum serialized event size to prevent OOM from oversized
/// events written by executors.
///
/// Broadcast sends are non-blocking: if a reader falls behind, it will
/// receive a lagged notification and skip missed events rather than blocking
/// the writer.
#[derive(Clone)]
pub struct InMemoryQueueWriter {
    pub(super) tx: broadcast::Sender<crate::streaming::event_queue::Shared>,
    /// Optional dedicated channel for the background persistence processor.
    /// Unlike the broadcast channel, this mpsc channel is not affected by slow
    /// SSE consumers, so it cannot lag in the broadcast sense — a slow reader
    /// makes it *full*, which `write` reports, rather than making it silently
    /// skip.
    pub(super) persistence_tx: Option<PersistenceTx>,
    /// Maximum serialized event size in bytes.
    pub(super) max_event_size: usize,
    /// Deadline for handing one event to the persistence channel.
    ///
    /// Applies to `persistence_tx` only; the broadcast send below cannot block.
    /// See [`crate::streaming::event_queue::DEFAULT_WRITE_TIMEOUT`] for why this exists.
    pub(super) write_timeout: std::time::Duration,
    /// Where a dropped event is reported. `None` for the sync-mode queue,
    /// which has no persistence channel to drop from.
    pub(super) metrics: Option<Arc<dyn crate::metrics::Metrics>>,
    /// The position last handed out, shared by every clone of this writer.
    ///
    /// This is the single point where an event's place in the log is decided.
    /// Both channels then carry that number, so the `id:` an SSE subscriber
    /// reads and the `seq` the store writes are the same value and not two
    /// counts that happen to agree.
    ///
    /// Seeded by [`seed_seq`](Self::seed_seq) rather than starting at zero: a
    /// task parked at `input-required` and continued gets a second queue, and
    /// since appends are idempotent *by position* a restarted counter would
    /// collide with the first turn's positions — the continuation's events
    /// would be silently dropped.
    pub(super) seq: Arc<AtomicU64>,
    /// Held by one write at a time, shared by every clone, from the moment
    /// the position is assigned until the event is broadcast. Positions are
    /// handed out in this order, so the broadcast, and the persistence
    /// channel, carry events in position order (spec §3.5.2: events MUST NOT
    /// be reordered). Without it a terminal event held for the processor's
    /// verdict was overtaken by a later write from another clone (`CancelTask`
    /// writes beside a running executor), and readers, which skip a position
    /// already passed, lost the terminal event.
    pub(super) order: Arc<tokio::sync::Mutex<()>>,
    /// How far the consumer of the persistence channel has stored this
    /// queue's events, for a subscriber's snapshot; shared by every clone.
    /// See [`crate::streaming::event_queue::applied`].
    pub(super) applied: Arc<crate::streaming::event_queue::applied::AppliedMark>,
    /// The task and context this writer's events belong to, once the send
    /// path has bound them ([`bind_identity`](Self::bind_identity)); shared
    /// by every clone. See `check_identity`.
    pub(super) identity: Arc<std::sync::OnceLock<(TaskId, ContextId)>>,
    /// What the turn has written so far, for carrying a mid-task `Message`
    /// in a status update; shared by every clone and changed only under
    /// `order`. See [`crate::streaming::event_queue::message_fold`].
    pub(super) turn: Arc<std::sync::Mutex<crate::streaming::event_queue::message_fold::Turn>>,
    /// Holds a terminal event back until the background processor has ruled
    /// on it. `None` unless the send path enabled it; see
    /// [`TerminalGate`](crate::streaming::event_queue::terminal_gate::TerminalGate).
    pub(super) terminal_gate:
        Option<Arc<crate::streaming::event_queue::terminal_gate::TerminalGate>>,
    /// What a subscriber is told of a terminal event the store did not
    /// confirm; see [`TerminalConfirmation`].
    pub(super) terminal_confirmation: TerminalConfirmation,
    /// The persistence channel is read by a blocking send's collector, which
    /// *is* the request: its closing is the send ending, not a processor
    /// lost. See [`collected`](Self::collected).
    pub(super) collected: bool,
    /// The process-wide budget each accepted event is charged against, when
    /// the handler has one (`HandlerLimits::max_buffered_event_bytes`). See
    /// [`crate::streaming::event_queue::byte_budget`].
    pub(super) byte_budget: Option<crate::streaming::event_queue::byte_budget::ByteBudget>,
    /// Generation and timestamp stamping state, seeded by the request handler
    /// at turn start and mutated only under `order` once a write succeeds.
    v11_state: Arc<std::sync::Mutex<V11StampState>>,
}

impl std::fmt::Debug for InMemoryQueueWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InMemoryQueueWriter")
            .field("persistence", &self.persistence_tx.is_some())
            .field("max_event_size", &self.max_event_size)
            .field("write_timeout", &self.write_timeout)
            .field("metrics", &self.metrics.is_some())
            .field("byte_budget", &self.byte_budget)
            .finish_non_exhaustive()
    }
}

impl InMemoryQueueWriter {
    /// Creates a new `InMemoryQueueWriter`.
    pub(in crate::streaming::event_queue) fn new(
        tx: broadcast::Sender<crate::streaming::event_queue::Shared>,
        max_event_size: usize,
        write_timeout: std::time::Duration,
    ) -> Self {
        Self {
            tx,
            persistence_tx: None,
            max_event_size,
            write_timeout,
            metrics: None,
            seq: Arc::new(AtomicU64::new(0)),
            order: Arc::default(),
            applied: Arc::default(),
            identity: Arc::new(std::sync::OnceLock::new()),
            turn: Arc::default(),
            terminal_gate: None,
            terminal_confirmation: TerminalConfirmation::Required,
            collected: false,
            byte_budget: None,
            v11_state: Arc::default(),
        }
    }

    /// Creates a new `InMemoryQueueWriter` with a dedicated persistence channel.
    pub(in crate::streaming::event_queue) fn new_with_persistence(
        tx: broadcast::Sender<crate::streaming::event_queue::Shared>,
        persistence_tx: PersistenceTx,
        max_event_size: usize,
        write_timeout: std::time::Duration,
    ) -> Self {
        Self {
            tx,
            persistence_tx: Some(persistence_tx),
            max_event_size,
            write_timeout,
            metrics: None,
            seq: Arc::new(AtomicU64::new(0)),
            order: Arc::default(),
            applied: Arc::default(),
            identity: Arc::new(std::sync::OnceLock::new()),
            turn: Arc::default(),
            terminal_gate: None,
            terminal_confirmation: TerminalConfirmation::Required,
            collected: false,
            byte_budget: None,
            v11_state: Arc::default(),
        }
    }

    /// Reserves the next log sequence number for an already-persisted server
    /// event (such as a continuation's `TaskMessageUpdateEvent`) before the turn
    /// save runs, so the stored `applied_seq` matches the event's log position
    /// and a subsequent `SubscribeToTask` snapshot never replays that event as
    /// a duplicate generation.
    pub(crate) fn reserve_persisted_seq(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Publishes an already-persisted server event at its reserved `seq` onto
    /// the live broadcast channel under `order` without routing it back through
    /// the persistence channel.
    pub(crate) async fn publish_persisted_event_at(&self, seq: u64, event: StreamResponse) {
        let _order = self.order.lock().await;
        self.applied.seed(seq);
        let shared: crate::streaming::event_queue::Shared =
            Arc::new(Ok(StreamEvent::at(seq, event)));
        let _ = self.tx.send(shared);
    }

    /// Resumes numbering after `last`, the highest position the task's log
    /// already holds.
    ///
    /// Called once, before the executor is spawned, so no write can race it.
    /// Leaving it unseeded on a continued task would restart at 1 and, because
    /// appends are idempotent by position, silently discard every event of the
    /// new turn.
    pub(crate) fn seed_seq(&self, last: u64) {
        self.seq.store(last, Ordering::Relaxed);
        // Stored by the turns that wrote them.
        self.applied.seed(last);
    }

    /// Waits until the consumer of the persistence channel has stored every
    /// event this writer gave a position, has gone, or the queue's write
    /// timeout passes.
    ///
    /// A turn's queue is released, and a continuation admitted, when its
    /// executor returns, which can be before the background processor has
    /// logged and stored the turn's last events: a stream delivers
    /// `input-required` as it is broadcast, and a client may answer at once.
    /// The continuation's queue numbers on from the log's last position, so
    /// read early it numbered from a position the turn was still logging, and
    /// since appends are idempotent by position every colliding event of the
    /// continuation was dropped from the log; the two turns' consumers also
    /// stored the task row in either order. Waiting for the background
    /// processor to drain before releasing the queue prevents log-position
    /// collisions and out-of-order task writes. A blocking send's collector
    /// drops its receiver once it has its answer, and what is written after
    /// that is never stored, so a closed channel ends the wait as well.
    pub(crate) async fn settled(&self) {
        let Some(ref persistence) = self.persistence_tx else {
            return;
        };
        let through = self.current_seq();
        let deadline = crate::deadline::tokio_from_now(self.write_timeout);
        tokio::select! {
            _ = self.applied.wait_through(through, deadline) => {}
            () = persistence.closed() => {}
        }
    }

    /// See [`applied`](Self::applied).
    pub(crate) fn applied_mark(&self) -> Arc<crate::streaming::event_queue::applied::AppliedMark> {
        Arc::clone(&self.applied)
    }

    /// A receiver for every event after the position returned, which is the
    /// one the queue has reached.
    ///
    /// Taken under the order lock, while no write is between its position and
    /// its broadcast, so the position is exact: everything at or below it went
    /// out before the receiver existed, and everything above it reaches the
    /// receiver. Read outside the lock, a position assigned but not yet
    /// broadcast (a terminal event awaiting its verdict) counted as already
    /// sent, and the reader skipped it when it came.
    pub(crate) async fn attach(
        &self,
    ) -> (
        u64,
        broadcast::Receiver<crate::streaming::event_queue::Shared>,
    ) {
        let _order = self.order.lock().await;
        (self.seq.load(Ordering::Relaxed), self.tx.subscribe())
    }

    /// Binds this writer to the task and context its events belong to. From
    /// then on a status update, artifact update or task snapshot with an
    /// empty `taskId` or `contextId` gets these, and one naming another task
    /// or context is refused (proto: both REQUIRED; an executor writing an
    /// event by hand could otherwise send subscribers of this task an event
    /// labelled as another's). The first binding wins.
    pub(crate) fn bind_identity(&self, task_id: TaskId, context_id: ContextId) {
        let _ = self.identity.set((task_id, context_id));
    }

    /// Tells the writer the state the task is in as this turn begins, the
    /// state a `Message` written before any status is carried in, and
    /// whether the turn continues a stored task, whose every `Message` is
    /// carried in a status update (see [`crate::streaming::event_queue::message_fold`]). Called
    /// before the executor is spawned; a state the turn has already written
    /// is kept.
    pub(crate) fn bind_state(&self, state: a2a_protocol_types::task::TaskState, continues: bool) {
        self.turn().begin_in(state, continues);
    }

    /// Seeds generation, immutable `created_at`, monotonic timestamp floor, and
    /// existing artifact creation metadata from the task as persisted at turn
    /// start.
    pub(crate) fn seed_v1_1_state(
        &self,
        generation: i64,
        created_at: Option<&str>,
        updated_at: Option<&str>,
        artifacts: Option<&[a2a_protocol_types::artifact::Artifact]>,
    ) {
        let mut state = self
            .v11_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.enabled = true;
        state.generation = generation;
        state.created_at = created_at.map(str::to_owned);
        state.last_updated_at = updated_at.map(str::to_owned);
        state.artifacts.clear();
        for art in artifacts.into_iter().flatten() {
            let start_gen = art.start_generation.unwrap_or(generation.max(1));
            let role = art
                .role
                .filter(|r| *r != a2a_protocol_types::message::MessageRole::Unspecified)
                .unwrap_or(a2a_protocol_types::message::MessageRole::Agent);
            state
                .artifacts
                .insert(art.id.clone(), (start_gen, role, art.parts.len()));
        }
    }

    /// Stamps generation, monotonic timestamp, and artifact creation/update
    /// metadata onto `event` without mutating [`V11StampState`] until the
    /// write succeeds.
    pub(super) fn preview_v11_stamp(&self, event: &mut StreamResponse) -> Option<V11Commit> {
        let state = self
            .v11_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.enabled {
            return None;
        }
        let next_gen = state.generation.saturating_add(1);
        let floor = state.last_updated_at.as_deref();
        match event {
            StreamResponse::StatusUpdate(u) => {
                let ts = monotonic_timestamp(
                    u.timestamp.as_deref().or(u.status.timestamp.as_deref()),
                    floor,
                );
                u.generation = Some(next_gen);
                u.timestamp = Some(ts.clone());
                u.status.timestamp = Some(ts.clone());
                Some(V11Commit {
                    generation: next_gen,
                    updated_at: ts,
                    artifact: None,
                })
            }
            StreamResponse::ArtifactUpdate(a) => {
                let ts = monotonic_timestamp(a.artifact.updated_at.as_deref(), floor);
                let ts = a2a_protocol_types::canonicalize_proto_rfc3339(&ts).unwrap_or(ts);
                let (start_gen, role, prev_parts) = state
                    .artifacts
                    .get(&a.artifact.id)
                    .copied()
                    .unwrap_or_else(|| {
                        let r = a
                            .artifact
                            .role
                            .filter(|r| *r != a2a_protocol_types::message::MessageRole::Unspecified)
                            .unwrap_or(a2a_protocol_types::message::MessageRole::Agent);
                        (next_gen, r, 0)
                    });
                let next_parts = if a.append == Some(true) {
                    prev_parts.saturating_add(a.artifact.parts.len())
                } else {
                    a.artifact.parts.len()
                };
                a.generation = Some(next_gen);
                a.artifact.start_generation = Some(start_gen);
                a.artifact.end_generation = Some(next_gen);
                a.artifact.role = Some(role);
                a.artifact.updated_at = Some(ts.clone());
                Some(V11Commit {
                    generation: next_gen,
                    updated_at: ts,
                    artifact: Some((a.artifact.id.clone(), start_gen, role, next_parts)),
                })
            }
            StreamResponse::MessageUpdate(u) => {
                let ts = monotonic_timestamp(u.timestamp.as_deref(), floor);
                u.generation = Some(next_gen);
                u.timestamp = Some(ts.clone());
                Some(V11Commit {
                    generation: next_gen,
                    updated_at: ts,
                    artifact: None,
                })
            }
            StreamResponse::Task(t) => {
                let assigned_gen = t
                    .generation
                    .filter(|&g| g > state.generation)
                    .unwrap_or(next_gen);
                let ts = monotonic_timestamp(
                    t.updated_at.as_deref().or(t.status.timestamp.as_deref()),
                    floor,
                );
                if t.created_at.is_none() {
                    t.created_at.clone_from(&state.created_at);
                }
                t.generation = Some(assigned_gen);
                t.updated_at = Some(ts.clone());
                t.status.timestamp = Some(ts.clone());
                Some(V11Commit {
                    generation: assigned_gen,
                    updated_at: ts,
                    artifact: None,
                })
            }
            _ => None,
        }
    }

    /// Gives the turn's fold state what a write said, if it succeeded; called
    /// under the order lock, as the fold that reads it is.
    pub(super) fn noted(
        &self,
        note: crate::streaming::event_queue::message_fold::Note,
        v11_commit: Option<V11Commit>,
        written: &A2aResult<()>,
    ) {
        if written.is_ok() {
            self.turn().note(note);
            if let Some(commit) = v11_commit {
                let mut state = self
                    .v11_state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state.generation = commit.generation;
                state.last_updated_at = Some(commit.updated_at);
                if let Some((art_id, start_gen, role, next_parts)) = commit.artifact {
                    state
                        .artifacts
                        .insert(art_id, (start_gen, role, next_parts));
                }
            }
        }
    }

    /// The turn's fold state, locked. Poisoning is ignored: no method on it
    /// can panic part-way through a change.
    pub(super) fn turn(
        &self,
    ) -> std::sync::MutexGuard<'_, crate::streaming::event_queue::message_fold::Turn> {
        self.turn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Fills empty ids from the binding and refuses foreign ones. A writer
    /// that was never bound checks nothing.
    pub(super) fn check_identity(&self, event: &mut StreamResponse) -> A2aResult<()> {
        let Some((task, context)) = self.identity.get() else {
            return Ok(());
        };
        let (task_id, context_id) = match event {
            StreamResponse::StatusUpdate(u) => (&mut u.task_id, &mut u.context_id),
            StreamResponse::ArtifactUpdate(u) => (&mut u.task_id, &mut u.context_id),
            StreamResponse::MessageUpdate(u) => (&mut u.task_id, &mut u.context_id),
            StreamResponse::Task(t) => (&mut t.id, &mut t.context_id),
            _ => return Ok(()),
        };
        if task_id.0.is_empty() {
            *task_id = task.clone();
        } else if task_id != task {
            return Err(A2aError::invalid_params(format!(
                "event names task {task_id}, but this executor is running task {task}"
            )));
        }
        if context_id.0.is_empty() {
            *context_id = context.clone();
        } else if context_id != context {
            return Err(A2aError::invalid_params(format!(
                "event names context {context_id}, but task {task} is in context {context}"
            )));
        }
        Ok(())
    }

    /// The highest position this writer has assigned so far.
    ///
    /// Read by the resubscribe path as a barrier: every event at or below this
    /// value has already been handed to the persistence channel, so once the
    /// log has reached it the replay covers everything a subscriber attaching
    /// now could otherwise have missed. `Relaxed` matches
    /// [`seed_seq`](Self::seed_seq) and the assignment in `write` — the value
    /// travels with the event, so no other memory is ordered against it.
    pub(crate) fn current_seq(&self) -> u64 {
        self.seq.load(Ordering::Relaxed)
    }

    /// The highest v1.1 generation this writer has committed so far.
    pub(crate) fn current_generation(&self) -> i64 {
        self.v11_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .generation
    }

    /// Returns a snapshot of every artifact's `(creator_role, parts_len)` known
    /// on this running turn (seeded from the stored task plus any artifact
    /// updates written during this turn).
    pub(crate) fn artifact_states(
        &self,
    ) -> std::collections::HashMap<
        a2a_protocol_types::artifact::ArtifactId,
        (a2a_protocol_types::message::MessageRole, usize),
    > {
        self.v11_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .artifacts
            .iter()
            .map(|(id, &(_, role, parts))| (id.clone(), (role, parts)))
            .collect()
    }

    /// Writes `event` in order and returns the log sequence number assigned to
    /// it.
    ///
    /// # Errors
    ///
    /// Returns the same error as [`EventQueueWriter::write`].
    pub(crate) async fn write_returning_seq(&self, event: StreamResponse) -> A2aResult<u64> {
        let order = self.order.lock().await;
        let expected_seq = self.seq.load(Ordering::Relaxed) + 1;
        self.write_in_order(event, order).await?;
        Ok(expected_seq)
    }

    /// Reports dropped events to `metrics` — see
    /// [`persistence_operation::QUEUE_HANDOFF`](crate::metrics::persistence_operation::QUEUE_HANDOFF).
    #[must_use]
    pub(crate) fn with_metrics(mut self, metrics: Arc<dyn crate::metrics::Metrics>) -> Self {
        self.metrics = Some(metrics);
        self
    }

    /// Charges every event this writer accepts against `budget`.
    pub(crate) fn with_byte_budget(
        mut self,
        budget: crate::streaming::event_queue::byte_budget::ByteBudget,
    ) -> Self {
        self.byte_budget = Some(budget);
        self
    }

    /// Creates a new reader that will receive all future events from this writer.
    ///
    /// This enables fan-out: multiple SSE streams can subscribe to the same
    /// event queue, which is required for `SubscribeToTask` (resubscribe).
    #[must_use]
    pub fn subscribe(&self) -> InMemoryQueueReader {
        InMemoryQueueReader::new(self.tx.subscribe())
    }

    /// Creates a new reader tagged with the subscriber's negotiated
    /// [`ProtocolVersion`](a2a_protocol_types::ProtocolVersion).
    #[must_use]
    pub fn subscribe_versioned(
        &self,
        version: a2a_protocol_types::ProtocolVersion,
    ) -> InMemoryQueueReader {
        self.subscribe().with_protocol_version(version)
    }

    /// Returns a raw broadcast receiver without wrapping in `InMemoryQueueReader`.
    ///
    /// Used by the conformance runner and by tests, to watch exactly what the
    /// queue broadcasts. A reader that reattaches across turns attaches with
    /// [`Self::attach`], which also gives the position it attached after.
    #[cfg_attr(not(feature = "conformance"), allow(dead_code))]
    pub(crate) fn raw_subscribe(
        &self,
    ) -> broadcast::Receiver<crate::streaming::event_queue::Shared> {
        self.tx.subscribe()
    }

    /// Makes this writer hold each terminal event back until the consumer of
    /// its persistence channel resolves the event's ticket on the returned
    /// gate. Meaningless without a persistence channel, where nothing would
    /// answer; such a writer is returned unchanged.
    #[must_use]
    pub(crate) fn with_terminal_gate(mut self) -> Self {
        if self.persistence_tx.is_some() {
            self.terminal_gate = Some(Arc::new(
                crate::streaming::event_queue::terminal_gate::TerminalGate::default(),
            ));
        }
        self
    }

    /// What a subscriber is told of a terminal event the store did not
    /// confirm. Only a gated writer holds terminal events for a verdict, so
    /// this has no effect on any other.
    #[must_use]
    pub(crate) const fn with_terminal_confirmation(
        mut self,
        confirmation: TerminalConfirmation,
    ) -> Self {
        self.terminal_confirmation = confirmation;
        self
    }

    /// Marks the persistence channel as read by a blocking send's collector.
    ///
    /// The collector reads the bounded `mpsc` rather than a broadcast
    /// receiver because a broadcast ring overwrites what a slow reader has
    /// not reached: an executor writing a burst of more than the queue's
    /// capacity faster than the collector stored it lost the overflow from
    /// the task's record, which still ended `Completed`. The `mpsc` makes the
    /// writer wait instead (bounded by `write_timeout`).
    ///
    /// Once the collector has its answer it stops reading and the channel
    /// closes. For this writer that is the send ending: a later write is not
    /// a persistence failure, and — exactly as when the collector read the
    /// broadcast channel — it fails with "no active receivers" unless a
    /// live subscriber took it.
    #[must_use]
    pub(crate) const fn collected(mut self) -> Self {
        self.collected = true;
        self
    }

    /// The gate [`with_terminal_gate`](Self::with_terminal_gate) installed.
    pub(crate) fn terminal_gate(
        &self,
    ) -> Option<Arc<crate::streaming::event_queue::terminal_gate::TerminalGate>> {
        self.terminal_gate.clone()
    }

    /// Whether `event` is a terminal event this writer must not tell its
    /// subscribers of until the store has confirmed it.
    pub(super) fn requires_confirmation(&self, event: &StreamEvent) -> bool {
        self.terminal_confirmation == TerminalConfirmation::Required
            && self.terminal_gate.is_some()
            && carries_terminal_state(&event.event)
    }

    /// The error a subscriber is sent in place of a terminal event the store
    /// did not confirm.
    pub(super) fn unconfirmed(why: &str) -> A2aError {
        A2aError::unavailable(format!(
            "the task store did not confirm the task's terminal state ({why}); \
             call GetTask for the state the store holds"
        ))
    }

    /// A ticket for `event`'s verdict, when this writer is gated and the
    /// event carries a terminal state.
    pub(super) fn ticket_for(&self, event: &StreamEvent) -> Option<Ticket<'_>> {
        let gate = self.terminal_gate.as_deref()?;
        let seq = event.seq?;
        if !carries_terminal_state(&event.event) {
            return None;
        }
        gate.arm(seq).map(|verdict| Ticket { gate, seq, verdict })
    }
}
