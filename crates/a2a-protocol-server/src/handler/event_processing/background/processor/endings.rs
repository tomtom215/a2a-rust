// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! How the processor tells a task's ending that no queued event carried: to
//! its webhooks first, durably, and then to its log; and what it leaves owed
//! when it cannot (adversarial review N06, 2026-11-13).

use a2a_protocol_types::error::A2aError;
use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
use a2a_protocol_types::task::TaskStatus;

use super::Processor;
use crate::handler::event_processing::ending::{Written, ending_written};
use crate::store::{ClaimLost, TerminalStateConflict};

impl Processor<'_> {
    /// The executor panicked: a task it left running is marked `Failed`,
    /// unless it is already finished — here, or by another writer.
    pub(in super::super) async fn executor_panicked(&mut self) {
        self.fail_here(&crate::handler::event_processing::end_status::FailReason::Panicked)
            .await;
    }

    /// Ends the task `failed` for `reason`, a cause the executor did not
    /// report (a panic; an update the store did not take, X-10), unless it is
    /// already finished, here or by another writer. Anything but the store
    /// holding the status leaves the ending owed, so the turn's claim stays
    /// for the reaper.
    pub(super) async fn fail_here(
        &mut self,
        reason: &crate::handler::event_processing::end_status::FailReason<'_>,
    ) {
        if matches!(self.stopped, Some(super::stopped::Stopped::Superseded(_)))
            || self.last_task.status.state.is_terminal()
        {
            return;
        }
        let failed_event =
            crate::handler::event_processing::failure_event(&mut self.last_task, reason);
        // The ending's rows are reserved before it is saved, settled by the
        // state the task is stored in: a stop between the save and the record
        // leaves rows another replica arms, not a failed task nobody announces.
        let reservation = self
            .deps
            .push
            .reserve_ending(self.task_id, &failed_event)
            .await;
        if reservation
            .as_ref()
            .is_some_and(super::super::Reservation::refused)
        {
            return;
        }
        let task = &self.last_task;
        let saved = crate::handler::event_processing::persisting(
            self.deps.limits.store_write_retry,
            self.deps.metrics,
            crate::metrics::persistence_operation::FAILED_STATE,
            || self.deps.task_store.save(task),
        )
        .await;
        // An error is not proof the save did not land: read back, as every
        // path that writes an ending does (FUP-02). Until R-005 the rows were
        // released on any error, and a task the store holds as failed was
        // never announced.
        let written = match saved {
            Err(e)
                if TerminalStateConflict::from_error(&e).is_some()
                    || ClaimLost::from_error(&e).is_some() =>
            {
                Written::NotStored(e)
            }
            saved => ending_written(self.deps.task_store, &self.last_task, saved).await,
        };
        match written {
            Written::Stored => {}
            Written::NotStored(e) => {
                if let Some(reservation) = reservation {
                    reservation.release_now().await;
                }
                return self.not_saved(&e).await;
            }
            // The rows stay, and the worker settles them from the store.
            Written::Unsettled(e) => return self.not_saved(&e).await,
        }
        // Saved: the webhooks hear what the store now holds, and the log
        // records it. Not before, and not when the save failed, or they would
        // be told of a state the task is not in (audit D-03).
        let StreamResponse::StatusUpdate(failed) = failed_event else {
            return;
        };
        self.announce(failed.status, reservation).await;
    }

    /// A `Failed` status [`fail_here`](Self::fail_here) wrote was not saved,
    /// or not known to be. Unless another writer ended the task or took the
    /// turn over, the task is left running with nothing to finish it: its
    /// ending is owed, and the turn's claim kept for the reaper (until
    /// 2026-12-03 a panicked turn's claim was released here).
    async fn not_saved(&mut self, e: &A2aError) {
        if let Some(conflict) = TerminalStateConflict::from_error(e) {
            self.supersede(&conflict, None, false).await;
            return;
        }
        if ClaimLost::from_error(e).is_some() {
            self.lose_claim(None, false).await;
            return;
        }
        trace_error!(
            task_id = %self.task_id,
            error = %e,
            "background processor: the task's failed status was not stored; its ending is left to the reaper"
        );
        self.deps.metrics.on_persistence_error(
            crate::metrics::persistence_operation::FAILED_STATE,
            e.metric_label(),
        );
        crate::handler::event_processing::note_ending_owed();
    }

    /// Tells the task's webhooks how it ended, unless this processor already
    /// did, and records the ending in its log at the next position.
    pub(super) async fn announce(
        &mut self,
        status: TaskStatus,
        reserved: Option<super::super::Reservation>,
    ) {
        let event = StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
            self.task_id.clone(),
            self.last_task.context_id.clone(),
            status,
        ));
        // Recorded in the outbox before it is logged, when there is one (see
        // `PushLanes::record_now`): a stop in between leaves the log without
        // the ending, which the reaper completes, not a log with it and
        // webhooks that were never told.
        let (recorded, durable) = match reserved {
            // Reserved before the status was saved: armed now that it is stored.
            Some(reservation) if !self.pushed_terminal => (true, reservation.arm_now().await),
            Some(reservation) => {
                reservation.release_now().await;
                (true, true)
            }
            None if self.pushed_terminal => (false, true),
            None => self.record_ending(&event).await,
        };
        // Not queued durably: the ending stays out of the log, which is what
        // the reaper looks for, and the claim is kept for it (N06).
        if durable {
            crate::handler::event_processing::append_ending_after(
                self.deps.task_store,
                self.task_id,
                &event,
                self.deps.metrics,
                self.deps.limits.store_write_retry,
                self.seen,
            )
            .await;
        } else {
            crate::handler::event_processing::note_ending_owed();
        }
        if !self.pushed_terminal {
            if !recorded {
                self.deps.push.push(self.task_id, &event);
            }
            self.pushed_terminal = true;
        }
        self.ended = true;
    }

    /// Records the ending's deliveries in the outbox: whether the outbox took
    /// them at all (`false`: there is none, and the caller pushes the event
    /// itself), and whether they are durable, or none was owed (N06).
    pub(super) async fn record_ending(&self, event: &StreamResponse) -> (bool, bool) {
        self.deps
            .push
            .record_now(self.task_id, event)
            .await
            .map_or((false, true), |recorded| (true, recorded.is_durable()))
    }
}
