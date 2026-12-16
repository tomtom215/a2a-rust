// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Frame delivery pipeline for [`InMemoryQueueReader`]: replay draining,
//! lag catch-up, reattachment, terminal snapshot fallback, and stream filters.

use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::task::TaskState;
use tokio::sync::broadcast;

use super::reader::{
    CatchUpPage, InMemoryQueueReader, Owed, Reattached, carried_state, carries_terminal_state,
    lag_error,
};
use crate::streaming::event_queue::StreamEvent;

impl InMemoryQueueReader {
    /// Attaches a per-chunk content-interceptor / stream-filter pipeline.
    #[must_use]
    pub(crate) fn with_stream_filter(
        mut self,
        filter: Option<Box<crate::plugin::BoundStreamFilter>>,
    ) -> Self {
        self.stream_filter = filter;
        self
    }

    /// Signs each frame's content as it is read (ADR 0027).
    #[must_use]
    // Without `signing`, `Outbound` is empty and this could be `const`.
    #[cfg_attr(not(feature = "signing"), allow(clippy::missing_const_for_fn))]
    pub(crate) fn with_outbound(mut self, outbound: crate::provenance::Outbound) -> Self {
        self.outbound = outbound;
        self
    }

    /// The next frame for [`EventQueueReader::read`].
    pub(super) async fn next_frame(&mut self) -> Option<A2aResult<StreamEvent>> {
        if self.finished {
            return None;
        }
        // Drain anything queued ahead of the live channel: the
        // `SubscribeToTask` snapshot, then any events replayed from the
        // log for a client resuming at a `Last-Event-ID`.
        if let Some(first) = self.pending.pop_front() {
            if let Ok(ref ev) = first {
                self.observe(&ev.event);
            }
            return Some(first);
        }
        // §3.1.2 / §3.1.6: the stream closes at the terminal state, once
        // what is queued ahead of it is delivered. It used to end only
        // when the executor dropped its writer, so one still running
        // after its terminal status held the stream open.
        if self.saw_terminal {
            let last = self.final_snapshot().await;
            self.finished = true;
            return last.map(|task| Ok(StreamEvent::unpositioned(task)));
        }
        if self.provisional.is_some() {
            let mut first = self.next_live().await;
            let snapshot = self.provisional.take()?;
            if let Some(Ok(ev)) = &mut first
                && let StreamResponse::Message(message) = &mut ev.event
            {
                // §3.4.1: a contextId the server generated MUST be in
                // the response; the snapshot holds the task's.
                if message.context_id.is_none()
                    && let StreamResponse::Task(task) = &snapshot
                {
                    message.context_id = Some(task.context_id.clone());
                }
                self.finished = true;
                return first;
            }
            if let Some(event) = first {
                // To the front: a lag catch-up may have queued the rest
                // of the replay behind it already.
                self.pending.push_front(event);
            }
            self.observe(&snapshot);
            return Some(Ok(StreamEvent::unpositioned(snapshot)));
        }
        self.next_live().await
    }

    /// Records what a frame handed to the consumer says about the task: that
    /// a terminal state was delivered, and which state was reported last.
    pub(super) const fn observe(&mut self, event: &StreamResponse) {
        self.saw_terminal |= carries_terminal_state(event);
        if let Some(state) = carried_state(event) {
            self.last_state = Some(state);
        }
    }

    /// The last frame of a stream whose queue has closed with no terminal
    /// state delivered, when the task is not parked: what the closed-early
    /// hook answers, or `None` for no frame.
    ///
    /// Asked once, ever: the hook is dropped once it has answered, so a stream
    /// read again after its end does not wait again. The frame is observed
    /// like any other, so a terminal answer ends the stream (and may be
    /// followed by the final snapshot) on the next read, after whatever the
    /// stream still has queued.
    ///
    /// Cancel-safe as [`Self::final_snapshot`] is: a `read` dropped while the
    /// hook waits leaves its answer for the next `read` and does not ask
    /// again.
    async fn close_early(&mut self) -> Option<A2aResult<StreamEvent>> {
        if self.last_state.is_some_and(TaskState::is_interrupted) {
            return None;
        }
        let hook = self.closed_early.clone()?;
        let answer = {
            let slot = self
                .closing
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            slot.get_or_insert_with(|| hook()).await
        };
        *self
            .closing
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.closed_early = None;
        let last = answer?;
        self.observe(&last);
        Some(Ok(StreamEvent::unpositioned(last)))
    }

    /// What the catch-up hook answers for the events after the last position
    /// this reader delivered; `None` without a hook.
    ///
    /// Cancel-safe the way the reattach hook is: the pending answer lives in
    /// `catching_up`, so a `read` dropped while it waits leaves it for the
    /// next `read` instead of calling the hook again.
    async fn catch_up(&mut self, after: u64) -> Option<CatchUpPage> {
        let hook = self.catch_up.as_ref()?;
        let answer = {
            let slot = self
                .catching_up
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            slot.get_or_insert_with(|| hook(after)).await
        };
        *self
            .catching_up
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        answer
    }

    /// Pays the replay the stream owes (see `owed`): what the reader yields
    /// next is the first event the log supplies, the lag error when the log
    /// cannot supply them all, or, after a task that finished, its final
    /// state. `None` when the replay holds nothing new, so reading the
    /// channel goes on.
    ///
    /// A page that stopped at the limit leaves the debt in place, so the
    /// next page is read once this one is delivered, before the channel.
    async fn settle(&mut self) -> Option<A2aResult<StreamEvent>> {
        let after = match self.owed.as_ref()? {
            Owed::From { after, .. } => *after,
            Owed::Lag(_) | Owed::Through { .. } => self.replayed_through,
        };
        let replay = self.catch_up(after).await;
        // Only once the log has answered: a `read` dropped while it waits
        // leaves the debt for the next `read`.
        match self.owed.take()? {
            Owed::Lag(dropped) => {
                if let Err(lag) = self.settle_lag(dropped, replay) {
                    return Some(Err(lag));
                }
            }
            Owed::From { after, through } => self.settle_from(after, through, replay),
            Owed::Through { through, last } => self.settle_through(after, through, last, replay),
        }
        self.just_caught_up = true;
        let next = self.pending.pop_front()?;
        if let Ok(ref ev) = next {
            self.observe(&ev.event);
        }
        Some(next)
    }

    /// A lag's page: queued when it is complete or stopped at the limit (the
    /// next page is owed then); otherwise the lag error. The live channel
    /// goes on right after a lag, so a page the log had not caught up with
    /// would leave a gap there.
    fn settle_lag(
        &mut self,
        dropped: u64,
        replay: Option<CatchUpPage>,
    ) -> Result<(), a2a_protocol_types::error::A2aError> {
        let Some(page) = replay.filter(|page| page.complete || page.more) else {
            trace_warn!(
                dropped_events = dropped,
                "event queue reader lagged, {dropped} events dropped"
            );
            // Reported here; the next live event is not a second gap.
            self.just_caught_up = false;
            return Err(lag_error(dropped));
        };
        trace_info!(
            dropped_events = dropped,
            replayed = page.events.len(),
            more = page.more,
            "event queue reader lagged; caught up from the event log"
        );
        let more = page.more;
        self.queue_replay(page.events);
        if more {
            self.owed = Some(Owed::Lag(dropped));
        }
        Ok(())
    }

    /// A resume's page: queued, and the rest owed while the log goes on;
    /// what it cannot supply is reported after what it did.
    fn settle_from(&mut self, after: u64, through: u64, replay: Option<CatchUpPage>) {
        let (reached, goes_on) = match replay {
            Some(page) => {
                let (reached, goes_on) = (page.reached(after), page.goes_on(after));
                self.queue_replay(page.events);
                (reached, goes_on)
            }
            None => (after, false),
        };
        if reached >= through {
            return;
        }
        if goes_on {
            self.owed = Some(Owed::From {
                after: reached,
                through,
            });
        } else {
            let dropped = through - reached;
            trace_warn!(
                dropped_events = dropped,
                "a resume replay could not read the rest of the event log"
            );
            self.pending.push_back(Err(lag_error(dropped)));
        }
    }

    /// A turn's page, read from `after`: queued, and the rest owed while the
    /// log goes on; then what it could not supply is reported and the final
    /// state, if any, follows the last page.
    fn settle_through(
        &mut self,
        after: u64,
        through: u64,
        last: Option<Box<StreamResponse>>,
        replay: Option<CatchUpPage>,
    ) {
        let goes_on = replay.as_ref().is_some_and(|page| page.goes_on(after));
        if let Some(page) = replay {
            self.queue_replay(page.events);
        }
        if goes_on && self.replayed_through < through {
            self.owed = Some(Owed::Through { through, last });
        } else {
            self.close_through(through, last);
        }
    }

    /// Ends a replay owed through `through`: reports what the log could not
    /// supply, and queues the task's final state when it finished and the
    /// replay does not carry one.
    fn close_through(&mut self, through: u64, last: Option<Box<StreamResponse>>) {
        if self.replayed_through < through {
            // No log, or one that could not supply them: the stream says so
            // after what it did supply, rather than go on without them.
            // Raised so a consumer that reads on past the error is not told
            // twice.
            let dropped = through - self.replayed_through;
            self.replayed_through = through;
            trace_warn!(
                dropped_events = dropped,
                "a subscription could not replay a turn's events from the event log"
            );
            self.pending.push_back(Err(lag_error(dropped)));
        }
        if let Some(last) = last
            && !self
                .pending
                .iter()
                .any(|e| e.as_ref().is_ok_and(|e| carries_terminal_state(&e.event)))
        {
            // Built from stored state, not emitted by the agent, so it is not
            // in the log and carries no position.
            self.pending.push_back(Ok(StreamEvent::unpositioned(*last)));
        }
    }

    /// Records that live position `seq` is being delivered. Right after a
    /// catch-up it must follow the replay directly; when it does not, the
    /// replay left a gap, and the lag error to report it is returned.
    fn deliver_live_position(&mut self, seq: u64) -> Option<a2a_protocol_types::error::A2aError> {
        let caught_up = std::mem::take(&mut self.just_caught_up);
        let expected = self.replayed_through + 1;
        self.replayed_through = seq;
        if caught_up && seq != expected {
            trace_warn!(
                expected = expected,
                got = seq,
                "a lag catch-up left a gap; reporting the lag"
            );
            return Some(lag_error(seq - expected));
        }
        None
    }

    /// The next event from the live channel, reattaching across turns.
    async fn next_live(&mut self) -> Option<A2aResult<StreamEvent>> {
        {
            loop {
                if self.owed.is_some() {
                    if let Some(next) = self.settle().await {
                        return Some(next);
                    }
                    continue;
                }
                match self.rx.recv().await {
                    Ok(shared) => {
                        let event = crate::streaming::event_queue::unshare(shared);
                        if let Ok(ref ev) = event {
                            // Already delivered by the replay. The broadcast
                            // receiver is attached before the log is read, so
                            // the window between those two steps is in both;
                            // skipping here is what keeps the wire `id:`
                            // sequence strictly increasing and stops an
                            // `append: true` artifact chunk being folded
                            // twice. Unpositioned frames are server-
                            // synthesized and never came from the log, so they
                            // are never skipped.
                            if ev.seq.is_some_and(|s| s <= self.replayed_through) {
                                continue;
                            }
                            if let Some(seq) = ev.seq
                                && let Some(gap) = self.deliver_live_position(seq)
                            {
                                return Some(Err(gap));
                            }
                            self.observe(&ev.event);
                        }
                        return Some(event);
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        self.owed = Some(Owed::Lag(n));
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        // The queue for this turn is gone. If a terminal state
                        // has already been delivered the stream is genuinely
                        // over; otherwise ask the hook whether the task is
                        // finished or merely between turns. A stream with no
                        // such hook that was not parked ends without having
                        // reported how the task did: say how, if the store
                        // knows (F14).
                        if self.saw_terminal {
                            return None;
                        }
                        if !self.reattach().await {
                            return self.close_early().await;
                        }
                    }
                }
            }
        }
    }

    /// Asks the reattach hook whether a task whose queue closed is finished
    /// or between turns, and records what its answer owes from the log.
    /// `false` when the stream ends here.
    async fn reattach(&mut self) -> bool {
        let Some(reattach) = self.reattach.as_ref() else {
            return false;
        };
        let after = self.replayed_through;
        let answer = {
            let slot = self
                .reattaching
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            slot.get_or_insert_with(|| reattach(after)).await
        };
        // Only once the hook has answered: a `read` dropped while awaiting it
        // leaves it for the next `read`. What the answer owes is recorded
        // before anything else is awaited, for the same reason.
        *self
            .reattaching
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.owed = match answer {
            Reattached::Channel { rx, after, fresh } => {
                self.rx = rx;
                if fresh {
                    // Numbered from 1: the positions the last turn delivered
                    // are not this one's.
                    self.replayed_through = 0;
                }
                // The new receiver goes on from exactly where the stream is,
                // or the gap is reported.
                self.just_caught_up = true;
                (after > self.replayed_through).then_some(Owed::Through {
                    through: after,
                    last: None,
                })
            }
            Reattached::Logged { through } => Some(Owed::Through {
                through,
                last: None,
            }),
            Reattached::Final { event, through } => Some(Owed::Through {
                through,
                last: Some(Box::new(event)),
            }),
            Reattached::End => return false,
        };
        true
    }
}
