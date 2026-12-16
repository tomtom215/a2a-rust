// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! [`InMemoryQueueWriter`] size checking, byte-budget enforcement, persistence
//! hand-off, terminal confirmation tickets, and [`EventQueueWriter`] impl.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use a2a_protocol_types::error::{A2aError, A2aResult};
use a2a_protocol_types::events::StreamResponse;
use tokio::sync::mpsc;

use super::writer::{CountingWriter, Handoff, InMemoryQueueWriter, V11Commit};
use crate::limits::TerminalConfirmation;
use crate::streaming::event_queue::{EventQueueWriter, StreamEvent};

/// A writer's claim on one verdict. Disarms its ticket when dropped, so a
/// write abandoned mid-wait — the executor's future dropped, say — leaves
/// nothing behind in the gate.
pub(super) struct Ticket<'a> {
    pub(super) gate: &'a crate::streaming::event_queue::terminal_gate::TerminalGate,
    pub(super) seq: u64,
    pub(super) verdict:
        tokio::sync::oneshot::Receiver<crate::streaming::event_queue::terminal_gate::Verdict>,
}

impl Ticket<'_> {
    /// The verdict, or `None` if none arrives within `timeout` or the
    /// processor went away without giving one.
    async fn verdict_within(
        mut self,
        timeout: std::time::Duration,
    ) -> Option<crate::streaming::event_queue::terminal_gate::Verdict> {
        match self.verdict.try_recv() {
            Ok(verdict) => return Some(verdict),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => return None,
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {}
        }
        tokio::time::timeout(timeout, &mut self.verdict)
            .await
            .ok()?
            .ok()
    }
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        self.gate.disarm(self.seq);
    }
}

impl InMemoryQueueWriter {
    /// Refuses an event whose serialized size exceeds `max_event_size`, to
    /// prevent OOM from oversized events.
    ///
    /// Uses a zero-allocation `CountingWriter` instead of `to_string()` and
    /// computes the exact RFC 4648 base64 length (`len.div_ceil(3) * 4`) of
    /// `PartContent::Raw` payloads directly without running base64 encoding
    /// (so binary transports like gRPC never pay base64 CPU/alloc cost during
    /// event admission).
    fn check_event_size(&self, event: &mut StreamResponse) -> A2aResult<usize> {
        let serialized_size = exact_event_json_size(event)?;
        if serialized_size > self.max_event_size {
            return Err(A2aError::internal(format!(
                "event size {serialized_size} bytes exceeds maximum {} bytes",
                self.max_event_size
            )));
        }
        Ok(serialized_size)
    }
}

/// Visits every `PartContent::Raw` byte buffer inside `event` in a fixed,
/// deterministic traversal order.
fn for_each_raw_bytes_mut(event: &mut StreamResponse, mut f: impl FnMut(&mut bytes::Bytes)) {
    let mut visit_parts = |parts: &mut [a2a_protocol_types::message::Part]| {
        for part in parts {
            if let a2a_protocol_types::message::PartContent::Raw(b) = &mut part.content {
                f(b);
            }
        }
    };
    match event {
        StreamResponse::Message(msg) => visit_parts(&mut msg.parts),
        StreamResponse::StatusUpdate(u) => {
            if let Some(msg) = &mut u.status.message {
                visit_parts(&mut msg.parts);
            }
        }
        StreamResponse::ArtifactUpdate(a) => visit_parts(&mut a.artifact.parts),
        StreamResponse::MessageUpdate(u) => visit_parts(&mut u.message.parts),
        StreamResponse::Task(t) => {
            if let Some(msg) = &mut t.status.message {
                visit_parts(&mut msg.parts);
            }
            if let Some(history) = &mut t.history {
                for msg in history {
                    visit_parts(&mut msg.parts);
                }
            }
            if let Some(artifacts) = &mut t.artifacts {
                for artifact in artifacts {
                    visit_parts(&mut artifact.parts);
                }
            }
            if let Some(timeline) = &mut t.timeline {
                for entry in timeline {
                    match entry.entry.as_mut() {
                        Some(a2a_protocol_types::task::TimelineEntryContent::Message(msg)) => {
                            visit_parts(&mut msg.parts);
                        }
                        Some(a2a_protocol_types::task::TimelineEntryContent::Status(status)) => {
                            if let Some(msg) = &mut status.message {
                                visit_parts(&mut msg.parts);
                            }
                        }
                        None | Some(_) => {}
                    }
                }
            }
        }
        _ => {}
    }
}

/// Computes the exact JSON serialized byte length of `event` without running
/// base64 encoding on `PartContent::Raw(Bytes)` payloads.
pub(super) fn exact_event_json_size(event: &mut StreamResponse) -> A2aResult<usize> {
    struct RawSwapGuard<'a> {
        event: &'a mut StreamResponse,
        first: Option<bytes::Bytes>,
        rest: Vec<bytes::Bytes>,
        extra_b64_bytes: usize,
    }

    impl Drop for RawSwapGuard<'_> {
        fn drop(&mut self) {
            let mut idx = 0usize;
            for_each_raw_bytes_mut(self.event, |b| {
                if idx == 0 {
                    if let Some(orig) = self.first.take() {
                        *b = orig;
                    }
                } else if let Some(slot) = self.rest.get_mut(idx - 1) {
                    *b = std::mem::take(slot);
                }
                idx += 1;
            });
        }
    }

    let mut guard = RawSwapGuard {
        event,
        first: None,
        rest: Vec::new(),
        extra_b64_bytes: 0,
    };
    let mut seen = 0usize;
    for_each_raw_bytes_mut(guard.event, |b| {
        let taken = std::mem::take(b);
        let b64_len = taken.len().div_ceil(3).saturating_mul(4);
        guard.extra_b64_bytes = guard.extra_b64_bytes.saturating_add(b64_len);
        if seen == 0 {
            guard.first = Some(taken);
        } else {
            guard.rest.push(taken);
        }
        seen += 1;
    });

    let mut counter = CountingWriter(0);
    serde_json::to_writer(&mut counter, &*guard.event)
        .map_err(|e| A2aError::internal(format!("event serialization failed: {e}")))?;
    Ok(counter.0.saturating_add(guard.extra_b64_bytes))
}

impl InMemoryQueueWriter {
    /// A closed persistence channel. Returns whether this is a collected
    /// writer's collector having finished (see [`collected`](Self::collected)),
    /// which is the send ending rather than a processor lost.
    fn on_persistence_closed(&self, ticket: &mut Option<Ticket<'_>>) -> bool {
        // Nobody is left to rule on it.
        *ticket = None;
        if self.collected {
            return true;
        }
        trace_warn!("persistence channel closed, event not persisted");
        // The one report that survives a default build. Until 0.12 the trace
        // line above was the whole signal, and it compiles to nothing without
        // the `tracing` feature (backlog B18).
        if let Some(metrics) = &self.metrics {
            metrics.on_persistence_error(
                crate::metrics::persistence_operation::QUEUE_HANDOFF,
                crate::metrics::queue_handoff_error::CHANNEL_CLOSED,
            );
        }
        false
    }

    /// The part of a write that may wait: a full persistence channel, then
    /// the store's verdict on a terminal event. `handed_off` is false when
    /// the channel was full and the event still has to be handed over.
    async fn finish_write(
        &self,
        mut event: crate::streaming::event_queue::Shared,
        seq: u64,
        mut ticket: Option<Ticket<'_>>,
        deadline: tokio::time::Instant,
        handed_off: bool,
    ) -> A2aResult<()> {
        let mut collector_gone = false;
        if !handed_off && let Some(ref persistence_tx) = self.persistence_tx {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match persistence_tx.send_within(&event, left).await {
                Ok(()) => {}
                Err(mpsc::error::SendTimeoutError::Closed(())) => {
                    collector_gone = self.on_persistence_closed(&mut ticket);
                }
                Err(mpsc::error::SendTimeoutError::Timeout(())) => {
                    trace_warn!(
                        timeout_ms =
                            u64::try_from(self.write_timeout.as_millis()).unwrap_or(u64::MAX),
                        "persistence channel full; background processor is not draining"
                    );
                    return Err(A2aError::internal(format!(
                        "event queue: the persistence channel was still full after {:?}; \
                         the background processor is not draining events",
                        self.write_timeout
                    )));
                }
            }
        }
        // A terminal event goes out as the store ruled on it: itself when it
        // persisted, the stored terminal status when another writer had
        // already finished the task. No verdict by the write's deadline — or a
        // processor that exited — broadcasts it unchanged, which is what every
        // event did before the gate existed.
        if let Some(ticket) = ticket {
            let required = self.terminal_confirmation == TerminalConfirmation::Required;
            match ticket
                .verdict_within(deadline.saturating_duration_since(tokio::time::Instant::now()))
                .await
            {
                Some(crate::streaming::event_queue::terminal_gate::Verdict::Ruled(verdict)) => {
                    // The verdict's frame holds the bytes the event did: the
                    // subscribers keep it as long as they would have kept the
                    // event.
                    let charge = event.as_ref().as_ref().ok().and_then(|e| e.charge.clone());
                    let mut ruled = StreamEvent::at(seq, *verdict);
                    ruled.charge = charge;
                    event = Arc::new(Ok(ruled));
                }
                Some(crate::streaming::event_queue::terminal_gate::Verdict::Unconfirmed(error))
                    if required =>
                {
                    event = Arc::new(Err(error));
                }
                // No verdict by the write's deadline, or a processor that
                // exited: nothing says the store holds the event.
                None if required => {
                    trace_warn!(
                        seq = seq,
                        "terminal event not confirmed within the write timeout"
                    );
                    event = Arc::new(Err(Self::unconfirmed(
                        "no answer within the queue's write timeout",
                    )));
                }
                // `BestEffort`: the event as the executor wrote it, which is
                // what every event did before the gate existed.
                Some(crate::streaming::event_queue::terminal_gate::Verdict::Unconfirmed(_))
                | None => {}
            }
        }
        self.broadcast(event, collector_gone)
    }

    /// Broadcasts to live SSE subscribers.
    ///
    /// Zero receivers is NOT an error when a persistence channel took the
    /// event: a client that dropped its stream can reattach later via
    /// `tasks/resubscribe`, and a transport disconnect must not fail the
    /// running task. Without one — no persistence channel, or a collected
    /// writer whose collector has finished — the work has nowhere to go and
    /// the executor should stop.
    fn broadcast(
        &self,
        event: crate::streaming::event_queue::Shared,
        collector_gone: bool,
    ) -> A2aResult<()> {
        match self.tx.send(event) {
            Ok(_) => Ok(()),
            Err(_) if self.persistence_tx.is_some() && !collector_gone => {
                // `debug`, not `warn`: this is the ordinary path of every
                // blocking call, which has no SSE subscriber, and of a
                // streaming client that dropped. Three `WARN`s a request
                // showed up once a subscriber was installed that printed
                // them (2026-10-26, `hello-agent`).
                trace_debug!("no live event subscribers; event persisted only");
                Ok(())
            }
            Err(_) => Err(A2aError::internal("event queue: no active receivers")),
        }
    }
}

impl EventQueueWriter for InMemoryQueueWriter {
    /// Writes without allocating a large waiting future in the common case.
    ///
    /// Everything up to the persistence hand-off is synchronous, and when the
    /// channel has room and no terminal verdict is awaited the write is done
    /// before this returns; the future returned then only spends the task's
    /// cooperative budget. Only a full channel or a gated terminal event
    /// returns a future that waits. Until 2026-10-03 every write was one
    /// 1.7 KB async block, allocated past glibc's per-thread cache — three
    /// per echo request.
    fn write<'a>(
        &'a self,
        event: StreamResponse,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        // Uncontended, the write still completes before this returns; only a
        // write behind another one (a terminal event awaiting its verdict, or
        // a full persistence channel) waits for its turn.
        match self.order.try_lock() {
            Ok(order) => self.write_in_order(event, order),
            Err(_) => Box::pin(async move {
                let order = self.order.lock().await;
                self.write_in_order(event, order).await
            }),
        }
    }

    fn close<'a>(&'a self) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            // Dropping all sender clones closes the channel. The spawned
            // executor task will drop its writer, causing readers to see EOF.
            Ok(())
        })
    }
}

impl InMemoryQueueWriter {
    /// A write holding `order`, which it releases once the event is
    /// broadcast or refused.
    pub(super) fn write_in_order<'a>(
        &'a self,
        mut event: StreamResponse,
        order: tokio::sync::MutexGuard<'a, ()>,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        // First, so the update it may become is checked and stamped as any
        // other status update is (spec §3.1.2; see `message_fold`).
        let folded_message;
        (event, folded_message) = self.turn().fold(event);
        // Before anything persists or broadcasts it (N35).
        if let Err(e) = self.check_identity(&mut event) {
            return Box::pin(std::future::ready(Err(e)));
        }
        if let Err(e) = crate::streaming::event_queue::status_stamp::stamp_status(&mut event) {
            return Box::pin(std::future::ready(Err(e)));
        }
        // a2a.proto's REQUIRED fields: an artifact "Must contain at least one
        // part" (persistence already dropped one that did not, but live
        // subscribers were sent it; an appending chunk may be empty, as the
        // processors allow), and a message's id, role and parts, an
        // artifact's id, a status's state, wherever the executor wrote them.
        // Then only what the gRPC binding can carry (spec §4, R64).
        if let Err(e) = crate::streaming::event_queue::content::check_required_fields(&event)
            .and_then(|()| crate::streaming::event_queue::content::make_portable(&mut event))
        {
            return Box::pin(std::future::ready(Err(e)));
        }
        let v11_commit = self.preview_v11_stamp(&mut event);
        let size = match self.check_event_size(&mut event) {
            Ok(size) => size,
            Err(e) => return Box::pin(std::future::ready(Err(e))),
        };
        // One deadline for the whole call: `write_timeout` is documented as
        // the bound on a write, and the wait for bytes, the hand-off and the
        // wait for the store's verdict are phases of one write. Bounding each
        // by the full timeout let a write take a multiple of it.
        let deadline = crate::deadline::tokio_from_now(self.write_timeout);
        // Charged before the event has a position, so a write refused for
        // want of bytes leaves no hole in the log (ADR 0047).
        let charge = match &self.byte_budget {
            None => None,
            Some(budget) => match budget.try_charge(size) {
                Some(charge) => Some(charge),
                None => {
                    return Box::pin(async move {
                        let charge = budget
                            .charge_by(size, deadline)
                            .await
                            .ok_or_else(|| over_budget(budget, self.write_timeout))?;
                        self.write_charged(
                            event,
                            folded_message,
                            v11_commit,
                            Some(charge),
                            deadline,
                            order,
                        )
                        .await
                    });
                }
            },
        };
        self.write_charged(event, folded_message, v11_commit, charge, deadline, order)
    }

    /// The rest of [`write_in_order`](Self::write_in_order), once the event's
    /// bytes are charged (or there is no budget): its position, then the
    /// hand-off and the broadcast.
    fn write_charged<'a>(
        &'a self,
        event: StreamResponse,
        folded_message: bool,
        v11_commit: Option<V11Commit>,
        charge: Option<crate::streaming::event_queue::byte_budget::Charge>,
        deadline: tokio::time::Instant,
        order: tokio::sync::MutexGuard<'a, ()>,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        let note = crate::streaming::event_queue::message_fold::Note::of(&event);
        // The position, assigned exactly once and carried on both channels
        // below. `Relaxed` is enough: this is the only writer of the counter
        // and the value travels with the event, so no other memory is ordered
        // against it.
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let mut event = StreamEvent::at(seq, event);
        event.folded_message = folded_message;
        event.charge = charge;
        // Armed before the hand-off, so the processor's verdict can never
        // arrive ahead of the ticket it answers.
        let mut ticket = self.ticket_for(&event);
        let must_confirm = self.requires_confirmation(&event);
        let event: crate::streaming::event_queue::Shared = Arc::new(Ok(event));

        // Persistence first (if configured): this channel is independent of
        // SSE consumer backpressure. A full channel waits, bounded by
        // `write_timeout` — a plain `send().await` on a full bounded mpsc has
        // no deadline, and a stalled background processor used to stop the
        // executor outright with nothing logged. A closed one stays non-fatal:
        // the processor is gone, the stream can still serve live subscribers.
        let mut collector_gone = false;
        if let Some(ref persistence_tx) = self.persistence_tx {
            match persistence_tx.try_hand_off(&event) {
                Handoff::Sent => {}
                Handoff::Closed => collector_gone = self.on_persistence_closed(&mut ticket),
                Handoff::Full => {
                    return Box::pin(async move {
                        let _order = order;
                        let written = self.finish_write(event, seq, ticket, deadline, false).await;
                        self.noted(note, v11_commit, &written);
                        written
                    });
                }
            }
        }
        if must_confirm && ticket.is_none() {
            // Nobody can rule on it: the processor has exited (its gate is
            // closed, or its channel), so the event is not being stored. A
            // subscriber is told so, not that the task finished.
            trace_warn!(
                seq = seq,
                "terminal event not confirmed: no background processor is left to store it"
            );
            let unconfirmed = Self::unconfirmed("its processor had stopped");
            let broadcast = self.broadcast(Arc::new(Err(unconfirmed)), collector_gone);
            return Box::pin(std::future::ready(broadcast));
        }
        if ticket.is_some() {
            return Box::pin(async move {
                let _order = order;
                let written = self.finish_write(event, seq, ticket, deadline, true).await;
                self.noted(note, v11_commit, &written);
                written
            });
        }
        let outcome = self.broadcast(event, collector_gone);
        self.noted(note, v11_commit, &outcome);
        drop(order);
        // `try_send` spends none of the task's cooperative budget, and the
        // `send` it replaces spent one unit per write. Without this an
        // executor writing in a tight loop never yields: on a current-thread
        // runtime it starved every stream forwarder and transport reader until
        // it returned (`an_unread_stream_does_not_stall_a_unary_call_on_the_
        // same_socket`). Yields only once the budget is spent.
        Box::pin(async move {
            tokio::task::consume_budget().await;
            outcome
        })
    }
}

/// The refusal of a write that found the byte budget spent for its whole
/// `write_timeout`.
fn over_budget(
    budget: &crate::streaming::event_queue::byte_budget::ByteBudget,
    waited: std::time::Duration,
) -> A2aError {
    A2aError::internal(format!(
        "event queue: the {}-byte budget for buffered events stayed spent for {waited:?}; \
         subscribers and the persistence processor are holding every byte of it",
        budget.total()
    ))
}
