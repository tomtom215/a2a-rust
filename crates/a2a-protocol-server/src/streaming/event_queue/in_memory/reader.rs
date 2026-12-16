// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! [`InMemoryQueueReader`], catch-up/reattach hook types, constructors, and
//! [`EventQueueReader`] trait implementation.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::task::{TaskId, TaskState};
use tokio::sync::broadcast;

use crate::streaming::event_queue::{EventQueueReader, StreamEvent};

// ── InMemoryQueueReader ──────────────────────────────────────────────────────

/// In-memory [`EventQueueReader`] backed by a `broadcast` channel receiver.
///
/// If the reader falls behind (slower than the writer), missed events are
/// silently skipped and the reader continues with the next available event.
///
/// Optionally holds a "pending first event" that is yielded before any
/// broadcast events. This is used by `SubscribeToTask` to emit a `Task`
/// snapshot as the first event without broadcasting it to all subscribers.
pub struct InMemoryQueueReader {
    pub(super) rx: broadcast::Receiver<crate::streaming::event_queue::Shared>,
    /// Yielded, in order, before anything from the broadcast channel.
    ///
    /// A queue rather than one slot because a resuming subscriber gets the
    /// snapshot *and* every event it missed, replayed from the log, before
    /// the live stream starts.
    pub(super) pending: std::collections::VecDeque<A2aResult<StreamEvent>>,
    /// Consulted when the channel closes; see [`Self::with_reattach`].
    pub(super) reattach: Option<ReattachFn>,
    /// The hook's answer while it is still being awaited.
    ///
    /// Kept here, not in a local of `read`, so that `read` is cancel-safe.
    /// The SSE writer races `read()` against its keep-alive timer and drops
    /// the loser; a hook future that lived only in `read` was dropped with
    /// it, and the next `read` called the hook afresh. The hook's idle bound
    /// is measured from the moment it is called, so every keep-alive
    /// restarted it, and a subscription to a task parked at `input-required`
    /// outlived its `subscribe_max_idle` indefinitely.
    ///
    /// In a `Mutex` only to keep the reader `Sync`, which it was before this
    /// field; `read` takes `&mut self`, so the lock is never contended.
    pub(super) reattaching:
        std::sync::Mutex<Option<Pin<Box<dyn Future<Output = Reattached> + Send>>>>,
    /// Consulted when the reader lags; see [`Self::with_catch_up`].
    pub(super) catch_up: Option<CatchUpFn>,
    /// Consulted once, when the stream reaches its terminal state, just
    /// before it closes; see [`Self::with_final_snapshot`].
    pub(super) final_snapshot: Option<FinalSnapshotFn>,
    /// Signs each frame's content as it is read (ADR 0027).
    pub(super) outbound: crate::provenance::Outbound,
    /// The final-snapshot hook's answer while it is awaited, kept here for
    /// the same cancel-safety reason as `reattaching`.
    pub(super) snapshotting: std::sync::Mutex<Option<FinalSnapshotFuture>>,
    /// Consulted once, when the queue closes with no terminal state delivered
    /// and the task not parked; see [`Self::with_closed_early`].
    pub(super) closed_early: Option<ClosedEarlyFn>,
    /// The closed-early hook's answer while it is awaited, kept here for the
    /// same cancel-safety reason as `reattaching`.
    pub(super) closing: std::sync::Mutex<Option<ClosedEarlyFuture>>,
    /// The last task state a frame of this stream reported. A stream
    /// legitimately ends at an interrupted one (`input-required`,
    /// `auth-required`), when the executor returns and the queue closes;
    /// ending anywhere else, with no terminal state, is what
    /// [`Self::with_closed_early`] answers.
    pub(super) last_state: Option<TaskState>,
    /// The hook's answer while it is still being awaited, kept here for the
    /// same cancel-safety reason as `reattaching`.
    pub(super) catching_up: std::sync::Mutex<Option<CatchUpFuture>>,
    /// A replay the stream owes before it reads the channel again.
    ///
    /// Recorded before the log is read and cleared only once the read has
    /// answered, so a `read` dropped while it waits leaves the replay to the
    /// next `read`, as `reattaching` does for the hook. Until 2026-10-13 a
    /// lag's replay was owed only by a local of `read`: a `read` dropped
    /// while the catch-up waited for the log went back to the channel past
    /// the events the lag had cost, with no `streamLagged`, and the next lag
    /// awaited the stale catch-up, replaying positions already delivered.
    pub(super) owed: Option<Owed>,
    /// Set by a catch-up until the next live event: that event must follow
    /// the replay directly. If it does not, the replay left a gap (a short
    /// log, a failed append), and the stream says so rather than skip it.
    pub(super) just_caught_up: bool,
    /// Set once a frame reporting a terminal state has been handed to the
    /// consumer. Suppresses the synthesized final frame, so a client that
    /// already saw the real one does not get it twice.
    pub(super) saw_terminal: bool,
    /// The highest log position handed to the consumer, from `pending` or
    /// the live channel, or the position the reader attached at.
    ///
    /// A resuming subscriber attaches to the broadcast channel *before* the
    /// log is read, so any event written in the window between those two
    /// steps is in both the replay and the broadcast backlog. Delivering it
    /// twice is not merely redundant: an `ArtifactUpdate` with `append: true`
    /// folded twice corrupts the artifact the log exists to make
    /// reconstructible, and the wire `id:` sequence goes backwards. Positions
    /// are assigned by one writer and strictly increase, so a live event at or
    /// below this mark is exactly a frame the replay already delivered.
    ///
    /// A lag catch-up reads the log after this mark, which is why the live
    /// channel raises it too, and why a reader attaching to a running queue
    /// starts it at the writer's position (see
    /// [`Self::starting_after`]).
    pub(super) replayed_through: u64,
    /// A `SendStreamingMessage` stream's `Task` snapshot, held until the
    /// executor's first event says which §3.1.2 pattern the stream is.
    ///
    /// §3.1.2 allows exactly two: a message-only stream, "exactly one
    /// `Message` object and then close immediately", or a task-lifecycle
    /// stream that "MUST begin with the Task object". Leading with the
    /// snapshot unconditionally, as this reader did until 2026-10-10, made a
    /// message-only agent's stream `[Task, Message]`, which is neither. Taken
    /// only once the first event has arrived, so a `read` dropped while it
    /// waits leaves the decision for the next one.
    pub(super) provisional: Option<StreamResponse>,
    /// Set once a message-only stream has delivered its one `Message`.
    pub(super) finished: bool,
    /// This stream's hold on the task's log ([`Self::with_hold`]), raised
    /// after each read to the lowest position the stream may still read
    /// from the log, and released when the stream ends or is dropped.
    pub(super) hold: Option<crate::store::EventHold>,
    /// Counts this stream against the handler's subscriber bounds until it
    /// is dropped (`handler::subscribers`).
    pub(super) subscriber: Option<crate::streaming::subscribers::SubscriberSlot>,
    /// Negotiated A2A protocol version for this stream subscriber (`F-019`).
    pub(super) protocol_version: a2a_protocol_types::ProtocolVersion,
    /// Tracks an active `A2A-Version >= 1.1` subscriber until this stream drops.
    pub(super) v11_subscriber: Option<crate::handler::generation_notify::V11SubscriberGuard>,
    /// Optional content-interceptor / stream-filter hook bound to the request.
    pub(super) stream_filter: Option<Box<crate::plugin::BoundStreamFilter>>,
    /// Task id bound to a live exchange stream, when opened via `SendLiveMessage`.
    pub(super) live_bound_task_id: Option<TaskId>,
    /// Minimum exclusive generation floor for update events when resumed with
    /// `last_seen_generation`.
    pub(super) min_generation: Option<i64>,
}

// Hand-written because `ReattachFn` is a boxed closure, which cannot derive
// `Debug`. The broadcast receiver has no useful representation either, so the
// fields that carry decisions are reported and the channel is elided.
#[allow(clippy::missing_fields_in_debug)]
impl std::fmt::Debug for InMemoryQueueReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InMemoryQueueReader")
            .field("pending", &self.pending.len())
            .field("reattach", &self.reattach.is_some())
            .field("catch_up", &self.catch_up.is_some())
            .field("final_snapshot", &self.final_snapshot.is_some())
            .field("closed_early", &self.closed_early.is_some())
            .field("saw_terminal", &self.saw_terminal)
            .field("provisional", &self.provisional.is_some())
            .field("finished", &self.finished)
            .field("protocol_version", &self.protocol_version)
            .finish()
    }
}

/// What a reader should do when its broadcast channel closes.
///
/// Every answer but `End` can leave the reader owing events from the task's
/// log (spec §3.5.2: each stream MUST receive the same events in the same
/// order). The hook polls, so a turn's events may be broadcast before it
/// finds the turn's queue, or the whole turn may run between two polls; the
/// reader replays them from the log before it goes on. Until 2026-10-13 it
/// did not: a subscriber beside a client that saw every artifact of a turn
/// saw none of them, or one synthesized terminal status, and no
/// `streamLagged` said so.
// Returned once per turn boundary at most, so the size gap between a
// broadcast receiver and the other variants costs nothing worth an extra
// allocation.
#[allow(clippy::large_enum_variant)]
pub enum Reattached {
    /// Continue on a fresh queue — the task has more turns to run.
    Channel {
        /// Holds every event the queue broadcasts after `after`.
        rx: broadcast::Receiver<crate::streaming::event_queue::Shared>,
        /// The position the receiver attached after. The events at or below
        /// it were broadcast before it existed, and the reader replays them
        /// from the log.
        after: u64,
        /// The queue numbers its events from 1 rather than on from the
        /// task's log: the store keeps no log, so admission had no position
        /// to seed it from, and nothing can be replayed.
        fresh: bool,
    },
    /// The task is between turns and its log holds events through
    /// `through`, past the position the hook was given: a turn ran from
    /// start to end while no queue was attached.
    Logged {
        /// The log's last position.
        through: u64,
    },
    /// The task finished while no queue was attached. The reader replays
    /// what the log holds after its last position, the terminal status
    /// among it, and emits `event`, the terminal status built from the
    /// stored task, only when the replay does not carry one. Without either
    /// the client would see the stream close having never observed a
    /// terminal state, which is the `STREAM-SUB-002` symptom even though the
    /// stream stayed open for the right length of time.
    Final {
        /// The task's final state, as stored.
        event: StreamResponse,
        /// The log's last position; 0 when the store keeps no log.
        through: u64,
    },
    /// End the stream now.
    End,
}

/// Called when a reader's broadcast channel closes, with the last position
/// the reader delivered, to decide whether the stream is really over. See
/// [`InMemoryQueueReader::with_reattach`].
pub type ReattachFn =
    Arc<dyn Fn(u64) -> Pin<Box<dyn Future<Output = Reattached> + Send>> + Send + Sync>;

/// A replay from the task's log that a reader owes its consumer before it
/// reads the channel again; see `InMemoryQueueReader::owed`.
pub(super) enum Owed {
    /// The reader fell this many events behind the channel.
    Lag(u64),
    /// The positions after the last one delivered, through `through`, are
    /// not on the channel: the next turn's queue attached after them, or a
    /// turn ran with no queue attached.
    Through {
        through: u64,
        /// The task's final state when it finished, emitted after the
        /// replay unless the replay carries one. Boxed: every reader holds
        /// an `Owed` slot, and a task finishes once.
        last: Option<Box<StreamResponse>>,
    },
    /// The log owes the positions after `after` through `through`, ahead of
    /// the channel, whose receiver goes on after `through`: a resume replay
    /// longer than a page (`subscribe_replay_limit`), read one page at a time.
    From { after: u64, through: u64 },
}

/// One page of a catch-up: the events after the position the hook was given,
/// in order and without a gap.
#[derive(Debug)]
pub struct CatchUpPage {
    /// The events, at most `subscribe_replay_limit` of them.
    pub(crate) events: Vec<crate::store::RecordedEvent>,
    /// The page stopped at the limit, and the log holds more after its last
    /// event: the reader asks again from there before it goes on. Never set
    /// on an empty page, so every page moves the reader forward.
    pub(crate) more: bool,
    /// The page reaches the writer's position as it was when the hook was
    /// called. A page neither complete nor `more` is one the log had not
    /// caught up with in time.
    pub(crate) complete: bool,
}

impl CatchUpPage {
    /// The position the page reaches, after a read from `after`.
    pub(super) fn reached(&self, after: u64) -> u64 {
        self.events.last().map_or(after, |e| e.seq)
    }

    /// Whether to ask the log again after this page, read from `after`, when
    /// the caller still needs positions past it: the page stopped at the
    /// limit, or it moved forward, so the log may hold the rest by the next
    /// read. A read that moved nowhere is not asked again, so a log that
    /// never catches up ends the replay rather than looping. (A complete page
    /// reaches the writer's position, past anything a caller still needs, so
    /// no caller asks this of one.)
    pub(in crate::streaming::event_queue) fn goes_on(&self, after: u64) -> bool {
        self.more || self.reached(after) > after
    }
}

/// A whole replay in one page, as the tests' hooks build one.
#[cfg(test)]
impl FromIterator<crate::store::RecordedEvent> for CatchUpPage {
    fn from_iter<I: IntoIterator<Item = crate::store::RecordedEvent>>(events: I) -> Self {
        Self {
            events: events.into_iter().collect(),
            more: false,
            complete: true,
        }
    }
}

/// What a catch-up hook answers: a page of the events after the position it
/// was given, up to the writer's position when it was called, or `None` when
/// the log cannot supply them without a gap.
pub type CatchUpFuture = Pin<Box<dyn Future<Output = Option<CatchUpPage>> + Send>>;

/// Called with the last position a lagging reader delivered, to read what it
/// missed from the task's event log. See [`InMemoryQueueReader::with_catch_up`].
pub type CatchUpFn = Arc<dyn Fn(u64) -> CatchUpFuture + Send + Sync>;

/// What a final-snapshot hook answers: the task as it stands once the stream's
/// terminal event is stored, or `None` to send no snapshot.
pub type FinalSnapshotFuture = Pin<Box<dyn Future<Output = Option<StreamResponse>> + Send>>;

/// Called once a stream has delivered its terminal state, with the last
/// position it delivered. See [`InMemoryQueueReader::with_final_snapshot`].
pub type FinalSnapshotFn = Arc<dyn Fn(u64) -> FinalSnapshotFuture + Send + Sync>;

/// What a closed-early hook answers: the task's terminal state, as stored, to
/// send as the stream's last frame, or `None` to send nothing.
pub type ClosedEarlyFuture = Pin<Box<dyn Future<Output = Option<StreamResponse>> + Send>>;

/// Called once when a stream's queue closes with no terminal state delivered
/// and the task not parked. See [`InMemoryQueueReader::with_closed_early`].
pub type ClosedEarlyFn = Arc<dyn Fn() -> ClosedEarlyFuture + Send + Sync>;

/// The task state a stream frame reports, if it reports one.
pub(super) const fn carried_state(event: &StreamResponse) -> Option<TaskState> {
    match event {
        StreamResponse::Task(t) => Some(t.status.state),
        StreamResponse::StatusUpdate(u) => Some(u.status.state),
        _ => None,
    }
}

/// Whether a stream frame reports a terminal task state.
pub const fn carries_terminal_state(event: &StreamResponse) -> bool {
    match event {
        StreamResponse::Task(t) => t.status.state.is_terminal(),
        StreamResponse::StatusUpdate(u) => u.status.state.is_terminal(),
        _ => false,
    }
}

impl InMemoryQueueReader {
    /// Attaches a hook that runs when the broadcast channel closes.
    ///
    /// A task's event queue lives only as long as the executor invocation that
    /// created it. That is fine for a stream that ends with the task, but
    /// `SubscribeToTask` must run until the task reaches a **terminal** state
    /// (spec §3.1.6) — and an agent may park a task in `input_required` across
    /// several turns, each with its own executor and its own queue. Without
    /// this hook the stream ends at the first turn boundary, reporting no
    /// terminal state at all; that is `STREAM-SUB-002`.
    ///
    /// The hook decides, at each close, whether the task has actually
    /// finished. Keeping it here rather than wrapping the reader in a new type
    /// means every binding that already accepts an `InMemoryQueueReader`
    /// inherits the behaviour with no signature change. It is given the last
    /// position the reader delivered, and its answer says what the reader
    /// must replay from the log before it goes on ([`Reattached`]); the
    /// replay goes through the catch-up hook ([`Self::with_catch_up`]), and a
    /// stream without one reports what it cannot replay as a lag.
    pub(crate) fn with_reattach(mut self, reattach: ReattachFn) -> Self {
        self.reattach = Some(reattach);
        self
    }

    /// Attaches a hook that runs when the reader falls behind the broadcast
    /// channel (spec §3.5.2).
    ///
    /// The channel keeps the last `capacity` events; a reader slower than the
    /// writer misses the ones overwritten. The hook reads them from the
    /// task's event log, after the last position this reader delivered, and
    /// the reader hands them out before resuming the channel, where anything
    /// at or below the replay is skipped. A hook that answers `None` (no
    /// complete replay) leaves the reader to end the stream with
    /// `streamLagged`, as without one.
    pub(crate) fn with_catch_up(mut self, catch_up: Option<CatchUpFn>) -> Self {
        self.catch_up = catch_up;
        self
    }

    /// Attaches a hook whose answer the stream sends, once, after its
    /// terminal state and before it closes (spec §11.7: an implementation
    /// "MAY optionally resend a final `Task` snapshot before closing"). A
    /// hook that answers `None` sends nothing. Without one, the default, the
    /// stream closes right after the terminal state.
    pub(crate) fn with_final_snapshot(mut self, hook: Option<FinalSnapshotFn>) -> Self {
        self.final_snapshot = hook;
        self
    }

    /// Attaches a hook for a stream whose queue closes without the stream
    /// having delivered a terminal state, and not at an interrupted one (audit
    /// D-03 d, F14).
    ///
    /// A task's queue closes when its executor ends, and an executor that
    /// panics ends without writing a terminal status: the processor that
    /// stores the turn's events learns of it from the executor's handle and
    /// stores `failed`, but the queue the stream reads has closed with the
    /// last state it carried still `working`, and the stream used to end
    /// there. A client reading to the end of a stream is entitled to its
    /// terminal state (spec §3.1.6), and an end of stream is also how a
    /// dropped connection looks, so it had to guess and call `GetTask`.
    ///
    /// The hook is asked once, at that close, and answers the task's terminal
    /// state as stored (waiting for the store, bounded) or `None` when there
    /// is none; the stream sends the answer as its last frame and ends. A
    /// stream that has delivered a terminal state, or whose last state is
    /// `input-required` or `auth-required` (where an executor returns and the
    /// stream ends as it should), never asks. Without a hook, the default,
    /// the stream ends at the close as before.
    pub(crate) fn with_closed_early(mut self, hook: Option<ClosedEarlyFn>) -> Self {
        self.closed_early = hook;
        self
    }

    /// The final-snapshot hook's answer; `None` without a hook. Asked once:
    /// the stream is finished as soon as it answers. Cancel-safe as
    /// [`Self::catch_up`] is.
    pub(super) async fn final_snapshot(&mut self) -> Option<StreamResponse> {
        let hook = self.final_snapshot.as_ref()?;
        let through = self.replayed_through;
        let answer = {
            let slot = self
                .snapshotting
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            slot.get_or_insert_with(|| hook(through)).await
        };
        *self
            .snapshotting
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        answer
    }

    /// Marks `position` as already accounted for: the writer's position when
    /// this reader attached, or the one its numbering resumes from. A lag
    /// catch-up starts after it, so it does not replay what came before the
    /// reader existed.
    pub(crate) fn starting_after(&mut self, position: u64) {
        self.replayed_through = self.replayed_through.max(position);
    }

    /// Holds the task's log for this stream (spec §3.5.2), so the store's
    /// bound does not drop what it still owes; see
    /// [`EventHolds`](crate::store::EventHolds). Take it at
    /// [`Self::owed_after`], or lower for a replay still to be read.
    pub(crate) fn with_hold(mut self, hold: Option<crate::store::EventHold>) -> Self {
        self.hold = hold;
        self
    }

    /// Counts this stream as an open subscription until it is dropped.
    pub(crate) fn with_subscriber(
        mut self,
        slot: crate::streaming::subscribers::SubscriberSlot,
    ) -> Self {
        self.subscriber = Some(slot);
        self
    }

    /// Attaches the bound task id for a `SendLiveMessage` downlink stream.
    #[must_use]
    pub(crate) fn with_live_bound_task_id(mut self, task_id: TaskId) -> Self {
        self.live_bound_task_id = Some(task_id);
        self
    }

    /// Returns the task id bound to this stream when opened via `SendLiveMessage`.
    #[must_use]
    pub(crate) const fn live_bound_task_id(&self) -> Option<&TaskId> {
        self.live_bound_task_id.as_ref()
    }

    /// Suppresses update events with `generation <= floor` (and any `Task`
    /// snapshot strictly below `floor`) on resumed subscriptions.
    #[must_use]
    pub(crate) const fn with_min_generation(mut self, floor: i64) -> Self {
        self.min_generation = Some(floor);
        self
    }

    /// Returns the negotiated [`ProtocolVersion`](a2a_protocol_types::ProtocolVersion)
    /// for this stream subscriber (`F-019`).
    #[must_use]
    pub const fn protocol_version(&self) -> a2a_protocol_types::ProtocolVersion {
        self.protocol_version
    }

    /// Attaches the negotiated [`ProtocolVersion`](a2a_protocol_types::ProtocolVersion)
    /// to this stream reader (`F-019`).
    #[must_use]
    pub(crate) const fn with_protocol_version(
        mut self,
        version: a2a_protocol_types::ProtocolVersion,
    ) -> Self {
        self.protocol_version = version;
        self
    }

    /// Holds an active v1.1 subscriber registration until this stream drops.
    #[must_use]
    pub(crate) fn with_v11_subscriber(
        mut self,
        guard: crate::handler::generation_notify::V11SubscriberGuard,
    ) -> Self {
        self.v11_subscriber = Some(guard);
        self
    }

    /// The lowest position this stream may still read the log after: a
    /// resume's pages owe the log from `after` though `replayed_through`
    /// is already at the live receiver's start; otherwise the last position
    /// delivered. A fresh-numbered queue resets that to 0, which the hold
    /// ignores: it never lowers, and that queue's positions are in no log.
    pub(crate) fn owed_after(&self) -> u64 {
        match self.owed {
            Some(Owed::From { after, .. }) => after.min(self.replayed_through),
            _ => self.replayed_through,
        }
    }

    /// Creates a new `InMemoryQueueReader`.
    pub(crate) fn new(rx: broadcast::Receiver<crate::streaming::event_queue::Shared>) -> Self {
        Self {
            rx,
            pending: std::collections::VecDeque::new(),
            reattach: None,
            reattaching: std::sync::Mutex::new(None),
            catch_up: None,
            catching_up: std::sync::Mutex::new(None),
            final_snapshot: None,
            snapshotting: std::sync::Mutex::new(None),
            closed_early: None,
            closing: std::sync::Mutex::new(None),
            last_state: None,
            owed: None,
            just_caught_up: false,
            saw_terminal: false,
            outbound: crate::provenance::Outbound::default(),
            replayed_through: 0,
            provisional: None,
            finished: false,
            hold: None,
            subscriber: None,
            protocol_version: a2a_protocol_types::ProtocolVersion::V1_0,
            v11_subscriber: None,
            stream_filter: None,
            live_bound_task_id: None,
            min_generation: None,
        }
    }

    /// Creates a reader backed by an already-closed broadcast channel with no
    /// initial snapshot event (for resumed subscriptions that skip the initial
    /// `Task` snapshot when no turn queue is currently active).
    pub(crate) fn closed_without_snapshot() -> Self {
        let (tx, rx) = broadcast::channel(1);
        drop(tx);
        Self::new(rx)
    }

    /// Sets a pending first event to be yielded before broadcast events.
    ///
    /// The frame is server-synthesized rather than emitted by the agent, so it
    /// carries no log position and no SSE `id:`; a resuming client's offset is
    /// unaffected by having seen it.
    pub fn set_first_event(&mut self, event: StreamResponse) {
        self.pending
            .push_front(Ok(StreamEvent::unpositioned(event)));
    }

    /// Leads a `SendStreamingMessage` stream with `snapshot` unless the
    /// executor answers with a `Message`, in which case the stream is that
    /// one `Message` and ends (spec §3.1.2, the message-only pattern).
    ///
    /// The executor's first event decides, as the queue's writer delivers
    /// it: a follow-up's `Message` arrives as a status update already
    /// (`message_fold`), so only a new task can answer this way. A `Message`
    /// then is a direct reply, which is how the reference SDK reads it too; anything else, or
    /// the executor ending without an event, makes this a task-lifecycle
    /// stream that begins with the snapshot, exactly as before.
    pub(crate) fn set_provisional_task(&mut self, snapshot: StreamResponse) {
        self.provisional = Some(snapshot);
    }

    /// Queues events replayed from the task's log, after anything already
    /// pending and before the live stream.
    ///
    /// Each carries the position it holds in the log, which is what a client
    /// sends back as `Last-Event-ID` to resume again from where this one
    /// stopped.
    pub(crate) fn queue_replay(
        &mut self,
        events: impl IntoIterator<Item = crate::store::RecordedEvent>,
    ) {
        for recorded in events {
            self.replayed_through = self.replayed_through.max(recorded.seq);
            self.pending
                .push_back(Ok(StreamEvent::at(recorded.seq, recorded.event)));
        }
    }

    /// Queues the first page of a resume replay, the events after `after`,
    /// and when it ends short of where the live receiver goes on, owes the
    /// rest from the log, a page at a time.
    ///
    /// Without the rest, the positions between the page's end and the
    /// receiver's start were in neither: a client resuming more than a page
    /// behind a running task, or one whose first read the log had not caught
    /// up with in time, lost them with no `streamLagged` (until 2026-10-15).
    pub(crate) fn queue_resume_replay(&mut self, after: u64, page: CatchUpPage) {
        let reached = page.reached(after);
        let through = self.replayed_through;
        self.queue_replay(page.events);
        if reached < through {
            self.owed = Some(Owed::From {
                after: reached,
                through,
            });
        }
    }

    /// Reports the positions after `through` that this reader's start leaves
    /// out: its snapshot reflects only the positions up to `through`, the
    /// live receiver goes on after the position the reader attached at, and
    /// nothing was replayed to cover those between.
    ///
    /// Queued behind the snapshot as the lag error, so the stream says what
    /// it lacks instead of going on with a gap its consumer cannot see (spec
    /// §3.5.2). Nothing is queued when the reader already reaches `through`.
    pub(crate) fn report_unreplayed(&mut self, through: u64) {
        if let Some(dropped) = self.replayed_through.checked_sub(through)
            && dropped > 0
        {
            trace_warn!(
                dropped_events = dropped,
                "a subscription could not replay the events its snapshot lacks"
            );
            self.pending.push_back(Err(lag_error(dropped)));
        }
    }

    /// Creates a reader with a snapshot event that will be yielded first.
    pub(crate) fn with_first_event(
        rx: broadcast::Receiver<crate::streaming::event_queue::Shared>,
        first: StreamResponse,
    ) -> Self {
        Self {
            rx,
            pending: std::iter::once(Ok(StreamEvent::unpositioned(first))).collect(),
            reattach: None,
            reattaching: std::sync::Mutex::new(None),
            catch_up: None,
            catching_up: std::sync::Mutex::new(None),
            final_snapshot: None,
            snapshotting: std::sync::Mutex::new(None),
            closed_early: None,
            closing: std::sync::Mutex::new(None),
            last_state: None,
            owed: None,
            just_caught_up: false,
            saw_terminal: false,
            outbound: crate::provenance::Outbound::default(),
            replayed_through: 0,
            provisional: None,
            finished: false,
            hold: None,
            subscriber: None,
            protocol_version: a2a_protocol_types::ProtocolVersion::V1_0,
            v11_subscriber: None,
            stream_filter: None,
            live_bound_task_id: None,
            min_generation: None,
        }
    }

    /// Creates a reader that yields `first` and then cleanly ends the stream.
    ///
    /// Used when a task exists in the store but has no live event queue —
    /// e.g. a resubscribe after a process restart (§3.5.2 reconnection): the
    /// client gets the current Task snapshot, then EOF, since no executor is
    /// attached that could produce further events.
    pub(crate) fn snapshot_then_end(first: StreamResponse) -> Self {
        // Dropping the sender immediately closes the channel, so the read
        // after `pending_first` observes `Closed` → end of stream.
        let (tx, rx) = broadcast::channel(1);
        drop(tx);
        Self {
            rx,
            pending: std::iter::once(Ok(StreamEvent::unpositioned(first))).collect(),
            reattach: None,
            reattaching: std::sync::Mutex::new(None),
            catch_up: None,
            catching_up: std::sync::Mutex::new(None),
            final_snapshot: None,
            snapshotting: std::sync::Mutex::new(None),
            closed_early: None,
            closing: std::sync::Mutex::new(None),
            last_state: None,
            owed: None,
            just_caught_up: false,
            saw_terminal: false,
            outbound: crate::provenance::Outbound::default(),
            replayed_through: 0,
            provisional: None,
            finished: false,
            hold: None,
            subscriber: None,
            protocol_version: a2a_protocol_types::ProtocolVersion::V1_0,
            v11_subscriber: None,
            stream_filter: None,
            live_bound_task_id: None,
            min_generation: None,
        }
    }
}

/// Builds the consumer-lag stream error: what a reader yields after falling
/// behind the broadcast channel (events were dropped for THIS consumer
/// only). Streaming bindings forward it to the client — an explicit
/// truncation signal beats silently skipping events. Nothing that persists a
/// task reads the broadcast channel; both the background processor and the
/// sync collector read the lossless persistence channel.
///
/// Delegates to [`a2a_protocol_types::error::A2aError::stream_lagged`]. The
/// marker string and the message used to be duplicated here; they now have a
/// single definition in the types crate, because the marker is a wire contract
/// that out-of-tree clients must be able to recognize too — and until
/// 2026-08-11 no *public* predicate for it existed, so every consumer outside
/// this crate had to match the raw JSON key by hand.
pub(super) fn lag_error(dropped: u64) -> a2a_protocol_types::error::A2aError {
    a2a_protocol_types::error::A2aError::stream_lagged(dropped)
}

impl EventQueueReader for InMemoryQueueReader {
    fn read(
        &mut self,
    ) -> Pin<Box<dyn Future<Output = Option<A2aResult<StreamEvent>>> + Send + '_>> {
        Box::pin(async move {
            let mut next = loop {
                let candidate = self.next_frame().await;
                let Some(Ok(mut frame)) = candidate else {
                    break candidate;
                };
                // Gate `TaskMessageUpdateEvent` frames to subscribers that
                // negotiated A2A v1.1 or newer so v1.0 and 0.x clients never
                // see an event kind they do not understand.
                if matches!(frame.event, StreamResponse::MessageUpdate(_))
                    && !self.protocol_version.supports_message_updates()
                {
                    if let Some(hold) = &self.hold {
                        hold.advance(self.owed_after());
                    }
                    continue;
                }
                if let Some(floor) = self.min_generation {
                    let stale = match &frame.event {
                        StreamResponse::StatusUpdate(u) => u.generation.is_some_and(|g| g <= floor),
                        StreamResponse::ArtifactUpdate(u) => {
                            u.generation.is_some_and(|g| g <= floor)
                        }
                        StreamResponse::MessageUpdate(u) => {
                            u.generation.is_some_and(|g| g <= floor)
                        }
                        StreamResponse::Task(t) => t.generation.is_some_and(|g| g < floor),
                        _ => false,
                    };
                    if stale {
                        if let Some(hold) = &self.hold {
                            hold.advance(self.owed_after());
                        }
                        continue;
                    }
                }
                if let Some(filter) = &self.stream_filter {
                    match filter.apply(frame.event).await {
                        crate::plugin::StreamAction::Emit(event) => {
                            self.observe(&event);
                            frame.event = event;
                            break Some(Ok(frame));
                        }
                        crate::plugin::StreamAction::Drop => {
                            if let Some(hold) = &self.hold {
                                hold.advance(self.owed_after());
                            }
                            continue;
                        }
                        crate::plugin::StreamAction::Abort(err) => {
                            self.finished = true;
                            self.hold = None;
                            self.pending.clear();
                            self.provisional = None;
                            self.owed = None;
                            break Some(Err(err));
                        }
                    }
                }
                break Some(Ok(frame));
            };
            if let Some(Ok(frame)) = &mut next
                && let Err(e) = self.outbound.sign_event(&mut frame.event).await
            {
                next = Some(Err(e));
            }
            // After every read rather than at each place the mark moves: a
            // read dropped midway leaves the hold lower, which only keeps an
            // event longer. A stream that has ended owes nothing.
            if next.is_none() {
                self.hold = None;
            } else if let Some(hold) = &self.hold {
                hold.advance(self.owed_after());
            }
            next
        })
    }
}
