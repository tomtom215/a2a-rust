// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! How the processor tells a task's ending that no queued event carried: to
//! its webhooks first, durably, and then to its log; and what it leaves owed
//! when it cannot (adversarial review N06, 2026-11-13).

use a2a_protocol_types::error::A2aError;
use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
use a2a_protocol_types::task::TaskStatus;

use super::Processor;
use crate::handler::event_processing::ending::{Ending, EndingSinks, Written};
use crate::store::{ClaimLost, TerminalStateConflict};

impl<'a> Processor<'a> {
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
        crate::handler::event_processing::failure_event(&mut self.last_task, reason);
        // Through `Ending`, as every path writing an ending no queued event
        // carries (ENG-07 step 4): its rows reserved before the save, so a
        // stop between the save and the record leaves rows another replica
        // arms, not a failed task nobody announces. Refused at shutdown under
        // `DurableProduction` (R-005): nothing is saved.
        let Ok(ending) = Ending::reserve(self.ending_sinks(), &self.last_task).await else {
            return;
        };
        let mut ending = ending.after(self.seen);
        let task = &self.last_task;
        let saved = crate::handler::event_processing::persisting(
            self.deps.limits.store_write_retry,
            self.deps.metrics,
            crate::metrics::persistence_operation::FAILED_STATE,
            || self.deps.task_store.save(task),
        )
        .await;
        // An error is not proof the save did not land: `written` reads back
        // (FUP-02), and removes the rows only when it certainly did not.
        match ending.written(&self.last_task, saved).await {
            // Saved: the webhooks hear what the store now holds, and the log
            // records it. Not before, and not when the save failed, or they
            // would be told of a state the task is not in (audit D-03).
            Written::Stored => {
                if let Some(notifier) = self.generation_notifier {
                    notifier.notify(self.task_id);
                }
                crate::handler::event_processing::notify_generation_bus(
                    self.event_bus,
                    self.deps.task_store,
                    self.task_id,
                )
                .await;
                self.announce(ending).await;
            }
            // Refused (another writer ended it, or took the turn over), or
            // not stored, or not known to be: `not_saved` says which.
            Written::NotStored(e) | Written::Unsettled(e) => self.not_saved(&e).await,
        }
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
    /// did, and records the ending in its log past what the run has seen.
    /// Whatever is left untold (a recording that is not durable, a failed
    /// append) is left owed, so the turn's claim stays for the reaper (N06).
    pub(super) async fn announce(&mut self, ending: Ending<'_>) {
        let told = if self.pushed_terminal {
            ending.told_webhooks().await
        } else {
            ending.tell().await
        };
        if !told {
            crate::handler::event_processing::note_ending_owed();
        }
        self.pushed_terminal = true;
        self.ended = true;
    }

    /// Tells `status`, an ending already stored by another writer, as
    /// [`announce`](Self::announce) does: no write of its own to reserve for.
    pub(super) async fn announce_stored(&mut self, status: TaskStatus) {
        let event = StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
            self.task_id.clone(),
            self.last_task.context_id.clone(),
            status,
        ));
        let ending = Ending::unreserved(self.ending_sinks(), self.task_id.clone(), event);
        self.announce(ending.after(self.seen)).await;
    }

    /// Where this processor's endings are told: its own lanes, which always
    /// deliver (`deliver_push_bg` is never reached from here).
    pub(super) const fn ending_sinks(&self) -> EndingSinks<'a> {
        EndingSinks {
            task_store: self.deps.task_store,
            push_config_store: None,
            push_sender: None,
            push_lanes: self.deps.push,
            limits: self.deps.limits,
            metrics: self.deps.metrics,
        }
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
