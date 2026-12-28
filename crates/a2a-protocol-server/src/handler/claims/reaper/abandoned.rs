// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The abandoned-claim look's ending of one task its replica left running:
//! taken under a claim of the reaper's own, failed if it still runs, and the
//! ending of one that ended meanwhile completed (`Reaper::look`).

use a2a_protocol_types::task::{TaskId, TaskState};

use super::super::TurnClaims;
use super::{REASON, Reaper};
use crate::store::ClaimedAbandoned;
use crate::store::tenant::TenantContext;

impl Reaper {
    /// Ends one task already claimed by
    /// [`TurnClaimStore::take_abandoned_batch`](crate::store::TurnClaimStore::take_abandoned_batch).
    /// Returns whether the task was transitioned to failed.
    pub(super) async fn end_claimed(&self, claims: &TurnClaims, claimed: ClaimedAbandoned) -> bool {
        let ClaimedAbandoned {
            scope,
            task_id,
            token,
        } = claimed;
        let (ended, owed) = TenantContext::scope_partition(&scope, &token, async {
            self.settle_reservations(&task_id).await;
            self.fail(&task_id).await
        })
        .await;
        // Ended, and its ending not durable: the claim stays, and the next
        // look completes the ending of the now finished task (N05).
        if owed {
            return ended;
        }
        if let Err(_e) = claims.store.release(&token).await {
            trace_warn!(task_id, error = %_e, "reaper's claim not released; it expires");
        }
        ended
    }

    /// Ends the task `failed`, if it is still running, and sends its
    /// webhooks the event: whether it ended it, and whether its ending is
    /// still owed (not durably logged and queued).
    async fn fail(&self, task_id: &str) -> (bool, bool) {
        let id = TaskId::new(task_id);
        let mut task = match self.task_store.get(&id).await {
            Ok(Some(task)) => task,
            Ok(None) => return (false, false),
            // Unread, it is still owed: the claim stays, and the next look
            // after it is stale reads it again (FUP-02). Released, it was the
            // last record of a task nothing else would end.
            Err(_e) => {
                trace_warn!(task_id, error = %_e, "abandoned task not read; its claim is kept");
                return (false, true);
            }
        };
        // Ended since the look selected it: by a writer that may have
        // stopped before logging and announcing the ending, whose claim this
        // one took over. Completed here, as `finish_ended` would; released
        // without it, this claim was the last record that the ending was
        // owed, and no later look found it (FUP-02, as X2-20 for the parked
        // pass). Parked meanwhile, it is not this pass's to end: a lapsed
        // lease, a halt or the next send reaches it.
        if task.status.state.is_terminal() {
            return (false, !self.complete_ending(task_id).await);
        }
        if !matches!(task.status.state, TaskState::Submitted | TaskState::Working) {
            return (false, false);
        }
        let status = crate::handler::event_processing::end_status::failed_status(
            &crate::handler::event_processing::end_status::FailReason::Abandoned(REASON),
            &id,
            &task.context_id,
        );
        crate::handler::event_processing::apply_status_transition(&mut task, status);
        // The terminal-state rule refuses it if the task finished meanwhile,
        // and the fence if a send took the claim over since. Anything but a
        // stored status keeps the claim (FUP-02): the next look after it is
        // stale fails a task still running, or completes the ending of one
        // that ended (`finish_ended`). Released, a write that landed behind
        // a lost reply left a failed task whose ending no look found.
        //
        // The ending's deliveries are reserved before it is written (ENG-07
        // step 4): a stop after the write leaves rows any replica's worker
        // arms from the stored state, as well as the claim.
        let mut ending = match crate::handler::event_processing::ending::Ending::reserve(
            self.ending_sinks(),
            &task,
        )
        .await
        {
            Ok(ending) => ending,
            Err(_e) => {
                trace_warn!(task_id, error = %_e, "abandoned task's ending not reserved; its claim is kept");
                return (false, true);
            }
        };
        let written = self.task_store.save_status_delta(&task).await;
        match ending.written(&task, written).await {
            crate::handler::event_processing::ending::Written::Stored => {
                crate::handler::event_processing::notify_generation_bus(
                    None,
                    &*self.task_store,
                    &id,
                )
                .await;
            }
            crate::handler::event_processing::ending::Written::NotStored(_e)
            | crate::handler::event_processing::ending::Written::Unsettled(_e) => {
                trace_warn!(task_id, error = %_e, "abandoned task not known to be ended; its claim is kept");
                return (false, true);
            }
        }
        trace_warn!(
            task_id,
            "ended a task its replica left running: failed, failure class transient"
        );
        self.metrics
            .on_claim(crate::metrics::control::claim::REAPED);
        self.release_lease(task_id).await;
        (true, !ending.tell().await)
    }
}
