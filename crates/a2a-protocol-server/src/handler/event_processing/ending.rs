// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Storing a task's ending, and telling its webhooks and its log that it
//! ended: the claim reaper, a `CancelTask` of a task no turn is running
//! (COR-02, register E-F25 and X-11), and a background processor's endings
//! that no queued event carried (a panic, an update the store did not take, an
//! ending another writer stored; ENG-07 step 4).

use a2a_protocol_types::error::{A2aError, A2aResult};
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::events::TaskStatusUpdateEvent;
use a2a_protocol_types::task::{Task, TaskId, TaskStatus};

use crate::handler::PushLanes;
use crate::limits::HandlerLimits;
use crate::metrics::Metrics;
use crate::push::{PushConfigStore, PushSender};
use crate::store::{ClaimLost, TaskStore, TerminalStateConflict};

/// Where an ending is announced.
#[derive(Clone, Copy)]
pub struct EndingSinks<'a> {
    pub task_store: &'a dyn TaskStore,
    /// Read only when there are no push lanes, to deliver in place; a
    /// background processor, which always has lanes, gives none.
    pub push_config_store: Option<&'a dyn PushConfigStore>,
    pub push_sender: Option<&'a dyn PushSender>,
    pub push_lanes: &'a PushLanes,
    pub limits: &'a HandlerLimits,
    pub metrics: &'a dyn Metrics,
}

/// What a write of a task's terminal status did, as far as its writer can
/// tell (FUP-02).
#[derive(Debug)]
pub enum Written {
    /// The status is stored: the write said so, or it returned an error and
    /// the stored status carries this write's message.
    Stored,
    /// It is not stored, and the task has not ended (or is gone): nothing
    /// is owed to the task by this write.
    NotStored(A2aError),
    /// It cannot be told: the task was ended by another writer, which may
    /// not have told its ending, or could not be read back. Whatever records
    /// that the ending may be owed (a claim) is kept.
    Unsettled(A2aError),
}

/// Decides what `write`, the outcome of storing `ours` (a task whose new
/// status is terminal), did. An error is not proof the write did not land:
/// a reply lost after the commit is an error too. So the status is read
/// back, and this write's is known by its message id, which is new to each
/// ending these paths write.
///
/// The one decision `CancelTask`, `Reaper::fail` and the parked pass make
/// after writing an ending. Until FUP-02 only `CancelTask` read back (R-008);
/// the reaper's two paths released their claim on any error, and a write
/// that had landed left a finished task whose ending no later look found.
pub async fn ending_written(store: &dyn TaskStore, ours: &Task, write: A2aResult<()>) -> Written {
    let Err(error) = write else {
        return Written::Stored;
    };
    if TerminalStateConflict::from_error(&error).is_some() {
        return Written::Unsettled(error);
    }
    let id = |status: &TaskStatus| status.message.as_ref().map(|m| m.id.clone());
    match store.get(&ours.id).await {
        Ok(Some(stored))
            if id(&stored.status).is_some() && id(&stored.status) == id(&ours.status) =>
        {
            Written::Stored
        }
        Ok(Some(stored)) if stored.status.state.is_terminal() => Written::Unsettled(error),
        Ok(_) => Written::NotStored(error),
        Err(_) => Written::Unsettled(error),
    }
}

/// A task's ending whose deliveries are reserved before its status is
/// written (ENG-07 step 4): the one order every path that writes an ending no
/// queued event carries keeps: `CancelTask` of a task no turn runs, the
/// reaper's passes, and the background processor's own `failed` ending.
///
/// 1. [`reserve`](Self::reserve): the ending's rows are put in the outbox,
///    unarmed, before the status is written.
/// 2. The caller writes the status and gives the result to
///    [`written`](Self::written), which reads it back (`ending_written`) and
///    removes the rows when the write certainly did not land.
/// 3. [`tell`](Self::tell) arms them and appends the ending to the log,
///    [`withdraw`](Self::withdraw) removes them when a turn known to run
///    tells it, or [`leave`](Self::leave) keeps them for the worker when one
///    may or may not.
///
/// The failure windows, and what recovers each:
/// - a stop between 1 and 2, or after a write whose outcome is unknown: the
///   rows' hold runs out and any replica's worker arms them if the task is
///   stored in the ending's terminal state (`ending_verdict`), and removes
///   them otherwise. Until 2026-12-04 these paths recorded the deliveries
///   only after the write, so a stop in between left an ended task whose
///   webhooks were never told unless a claim was kept for the reaper, and
///   without turn claims nothing kept one;
/// - a stop between 3's arming and its append: the log lacks the ending,
///   which the reaper completes where turn claims are kept;
/// - no outbox, or one that keeps no reservations: nothing is reserved, and
///   [`tell`](Self::tell) is [`announce_ending`], as before.
///
/// A worker arming the rows of a write whose outcome was unknown can tell an
/// ending twice when the stored ending was another writer's in the same
/// state: delivery is at least once, and the rows' ids are new to this ending.
pub struct Ending<'a> {
    sinks: EndingSinks<'a>,
    task_id: TaskId,
    event: StreamResponse,
    reserved: Option<Box<super::background::Reservation>>,
    /// The log position the ending goes past: the highest a processor's run
    /// has seen (`append_ending_after`), 0 for a path with no run.
    seen: u64,
}

impl<'a> Ending<'a> {
    /// Reserves the deliveries of `ours`'s status, the ending about to be
    /// written. An error when the outbox refused them because the server is
    /// shutting down under `Profile::DurableProduction` (R-005): the status
    /// must then not be written.
    pub async fn reserve(sinks: EndingSinks<'a>, ours: &Task) -> A2aResult<Self> {
        let mut status_ev = TaskStatusUpdateEvent::new(
            ours.id.clone(),
            ours.context_id.clone(),
            ours.status.clone(),
        );
        status_ev.generation = ours.generation;
        status_ev.timestamp = ours
            .updated_at
            .clone()
            .or_else(|| ours.status.timestamp.clone());
        let event = StreamResponse::StatusUpdate(status_ev);
        // Boxed, as each await below: an `Ending` lives across its caller's
        // awaits, and these futures would otherwise grow every caller's.
        let reserved = Box::pin(sinks.push_lanes.reserve_ending(&ours.id, &event)).await;
        if reserved
            .as_ref()
            .is_some_and(super::background::Reservation::refused)
        {
            return Err(A2aError::unavailable(NOT_RESERVED));
        }
        Ok(Self {
            sinks,
            task_id: ours.id.clone(),
            event,
            reserved: reserved.map(Box::new),
            seen: 0,
        })
    }

    /// An ending already stored, by another writer or before this one looked,
    /// whose deliveries were not reserved: [`tell`](Self::tell) is
    /// [`announce_ending`]. The background processor's close-out of a task
    /// another replica ended.
    pub const fn unreserved(
        sinks: EndingSinks<'a>,
        task_id: TaskId,
        event: StreamResponse,
    ) -> Self {
        Self {
            sinks,
            task_id,
            event,
            reserved: None,
            seen: 0,
        }
    }

    /// Appends the ending past `seen`, the highest position the writer's run
    /// has seen, rather than at the log's next position.
    #[must_use]
    pub const fn after(mut self, seen: u64) -> Self {
        self.seen = seen;
        self
    }

    /// What the write of `ours` did ([`ending_written`]). Rows reserved for a
    /// write that certainly did not land are removed: the store answered
    /// that the task is not ended, or refused ours because another writer
    /// ended it or took the turn's claim over. A write whose outcome is
    /// unknown leaves them for the worker.
    pub async fn written(&mut self, ours: &Task, write: A2aResult<()>) -> Written {
        let refused = write.as_ref().err().is_some_and(|e| {
            TerminalStateConflict::from_error(e).is_some() || ClaimLost::from_error(e).is_some()
        });
        let written = Box::pin(ending_written(self.sinks.task_store, ours, write)).await;
        if (refused || matches!(written, Written::NotStored(_)))
            && let Some(reserved) = self.reserved.take()
        {
            Box::pin(reserved.release_now()).await;
        }
        written
    }

    /// The status is stored and no one else tells it: its deliveries are
    /// made claimable and it is appended to the task's log. Whether it is now
    /// durably told; when not, the log is left without it (N06).
    pub async fn tell(self) -> bool {
        let Some(reserved) = self.reserved else {
            return Box::pin(announce_ending_after(
                self.sinks,
                &self.task_id,
                &self.event,
                self.seen,
            ))
            .await;
        };
        if !Box::pin(reserved.arm_now()).await {
            return false;
        }
        Box::pin(super::append_ending_after(
            self.sinks.task_store,
            &self.task_id,
            &self.event,
            self.sinks.metrics,
            self.sinks.limits.store_write_retry,
            self.seen,
        ))
        .await
    }

    /// The status is stored and this writer already sent it to the webhooks
    /// (a processor that pushed its terminal event): the rows reserved here
    /// are removed, so they hear it once, and the ending is appended to the
    /// log. Whether the log has it.
    pub async fn told_webhooks(self) -> bool {
        if let Some(reserved) = self.reserved {
            Box::pin(reserved.release_now()).await;
        }
        Box::pin(super::append_ending_after(
            self.sinks.task_store,
            &self.task_id,
            &self.event,
            self.sinks.metrics,
            self.sinks.limits.store_write_retry,
            self.seen,
        ))
        .await
    }

    /// The status is stored and a running turn tells it: the rows reserved
    /// here are removed, so its webhooks hear it once. Only for a turn known
    /// to run (one in this process, or a live claim's): see
    /// [`leave`](Self::leave) otherwise.
    pub async fn withdraw(self) {
        if let Some(reserved) = self.reserved {
            Box::pin(reserved.release_now()).await;
        }
    }

    /// The status is stored, and whether a turn tells it is not known: nothing
    /// shows that one runs (a stored `working` status does not; its process
    /// may be gone), and nothing else records that the ending is owed. The
    /// rows stay reserved. Once their hold runs out any replica's worker arms
    /// them, the task being stored in the ending's state (`ending_verdict`).
    /// A turn that does tell the ending records it under the same delivery
    /// ids, which are derived from the ending (`delivery_ids`), and the outbox
    /// keeps one row per id, so its webhooks hear it once either way. Its
    /// cost: they hear it when the hold runs out, not sooner, and the log has
    /// it only if a turn appends it.
    pub fn leave(self) {
        let Self { reserved, .. } = self;
        drop(reserved);
    }
}

/// What a path writing an ending answers when shutdown left no room to
/// reserve its deliveries: nothing was written.
pub const NOT_RESERVED: &str = "this server is shutting down and could not reserve the \
    deliveries of this task's ending, so it did not write it; nothing was changed, try again";

/// Records `event`, a stored task's ending, in the outbox, appends it to the
/// task's log, and delivers it to the webhooks when there is no outbox.
///
/// Recorded in the outbox before it is logged, when there is one: a stop in
/// between leaves the log without the ending, which the reaper finishes,
/// rather than a log that has it and webhooks that were never told. So a
/// recording that is not durable (the configs unread, the outbox refusing) is
/// not followed by the log's append (adversarial review N06). Whether the
/// ending is now durably told: recorded (or sent, without an outbox) and
/// logged. A log append that failed leaves it owed, for the reaper.
///
/// Without an outbox the ending is sent whether or not the append landed:
/// nothing else records that the webhook is owed it, and the reaper telling
/// it again makes delivery at least once, the outbox's contract too. Until
/// 2026-12-04 an append that failed skipped the send here, while the
/// processor's own announce sent it; one rule now serves both.
pub async fn announce_ending(sinks: EndingSinks<'_>, id: &TaskId, event: &StreamResponse) -> bool {
    announce_ending_after(sinks, id, event, 0).await
}

/// [`announce_ending`], appending past `seen` (`append_ending_after`).
pub async fn announce_ending_after(
    sinks: EndingSinks<'_>,
    id: &TaskId,
    event: &StreamResponse,
    seen: u64,
) -> bool {
    let recorded = sinks.push_lanes.record_now(id, event).await;
    if recorded.is_some_and(|r| !r.is_durable()) {
        return false;
    }
    let logged = super::append_ending_after(
        sinks.task_store,
        id,
        event,
        sinks.metrics,
        sinks.limits.store_write_retry,
        seen,
    )
    .await;
    if recorded.is_none() {
        if sinks.push_lanes.delivers() {
            // Queued in the task's lane, behind what it still holds of the
            // task's last turn, as every other delivery of the task is.
            // Until 2026-11-29 it was delivered here, outside the lane, and
            // could overtake them; the caller also waited for the webhook
            // (ENG07-D6).
            sinks.push_lanes.push(id, event);
        } else if let Some(configs) = sinks.push_config_store {
            super::deliver_push_bg(
                id,
                event,
                configs,
                sinks.push_sender,
                sinks.limits,
                sinks.metrics,
            )
            .await;
        }
    }
    logged
}

#[cfg(test)]
#[path = "ending_tests.rs"]
mod tests;
