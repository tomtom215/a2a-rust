// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! When a processor stops writing its run: another writer's verdict, or an
//! update the store did not take (register X-10). `processor`'s, split out
//! for length.

use a2a_protocol_types::events::StreamResponse;

use super::Processor;

/// Why a processor writes nothing more of its run.
pub(super) enum Stopped {
    /// Another writer finished the task, or took the turn over: the task as
    /// it stores it, the verdict every later ending is answered with.
    Superseded(Box<StreamResponse>),
    /// The store did not take one of the task's updates, nor can it say it
    /// holds it (register X-10). The executor is cancelled, nothing it still
    /// emits is written, and the close-out fails the task
    /// ([`fail_here`](Processor::fail_here)), since its stored state is no
    /// longer the one its later events would build on.
    Diverged,
    /// Under `DurableProduction` the push outbox refused one of the task's
    /// events for good (X4-4): it was not stored, as it cannot be promised to
    /// the task's webhooks. As with [`Diverged`](Self::Diverged), the executor
    /// is cancelled, nothing it still emits is written, and the close-out fails
    /// the task, with [`FailReason::PushOversized`](crate::handler::event_processing::end_status::FailReason::PushOversized).
    Oversized,
}

impl Processor<'_> {
    /// Whether the run is stopped, and so writes nothing of this event: a
    /// terminal one is answered with the verdict of the writer that
    /// superseded it, or told it is unconfirmed after a divergence, which no
    /// store holds.
    pub(super) fn is_stopped(&self, seq: Option<u64>, terminal: bool) -> bool {
        match &self.stopped {
            None => return false,
            Some(Stopped::Superseded(verdict)) if terminal => self.answer(seq, (**verdict).clone()),
            Some(Stopped::Diverged | Stopped::Oversized) if terminal => self.unconfirm(seq),
            Some(_) => {}
        }
        true
    }

    /// The store did not take an update (see [`Stopped::Diverged`]): the
    /// executor is cancelled and the run stops.
    pub(super) fn diverge(&mut self) {
        trace_error!(
            task_id = %self.task_id,
            "background processor: the task store did not take an update of the task; its run is stopped and the task will be failed"
        );
        self.cancel.cancel();
        self.stopped = Some(Stopped::Diverged);
    }

    /// The push outbox refused an event for good (see [`Stopped::Oversized`]):
    /// the executor is cancelled and the run stops.
    pub(super) fn stop_oversized(&mut self, _refusal: &a2a_protocol_types::error::A2aError) {
        trace_error!(
            task_id = %self.task_id,
            error = %_refusal,
            "background processor: the push outbox refused an event of the task for good; it is not stored, its run is stopped and the task will be failed"
        );
        self.cancel.cancel();
        self.stopped = Some(Stopped::Oversized);
    }
}
