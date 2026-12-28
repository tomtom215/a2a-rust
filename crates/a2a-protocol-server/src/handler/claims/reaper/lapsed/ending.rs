// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Under the claim: the commit point, the hook and the stored ending of one
//! parked task whose lease lapsed (see the parent module).

use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use a2a_protocol_extensions::cancel_cause::CancelCause;

use a2a_protocol_types::message::{Message, MessageId, MessageRole};
use a2a_protocol_types::task::{Task, TaskId};

use super::super::{HOOK_BUDGET, Reaper};
use super::Ending;
use crate::handler::ExecutorTurn;
use crate::handler::messaging::terminal::TerminalTracking;
use crate::request_context::RequestContext;
use crate::store::LeaseStore;
use crate::store::lease::LapsedLease;
use crate::store::tenant::{CALLER_SEPARATOR, TenantContext};

impl Reaper {
    /// Cancels the task if it is parked, its lease is the one listed (its
    /// deadline and, from a store that keeps one, its `generation`) and it
    /// is expired at the commit point; stops, writing nothing more, once
    /// `lost` is cancelled.
    pub(super) async fn cancel_parked(
        &self,
        leases: &dyn LeaseStore,
        lease: &LapsedLease,
        generation: Option<u64>,
        lost: &CancellationToken,
        ttl: Duration,
    ) -> Ending {
        let task_id = lease.task_id.as_str();
        let task = match self.task_store.get(&TaskId::new(task_id)).await {
            Ok(Some(task)) => task,
            // Gone (deleted, or purged by `parked_max_age`), or, keyed by the
            // tenant alone on a handler that isolates callers, possibly a
            // lease from before leases were keyed by partition.
            Ok(None) if self.callers_isolated && !lease.tenant.contains(CALLER_SEPARATOR) => {
                return Ending::Unresolved;
            }
            Ok(None) => return Ending::Nothing,
            Err(_e) => {
                trace_warn!(task_id, error = %_e, "parked task with a lapsed lease not read");
                return Ending::Later;
            }
        };
        if task.status.state.is_terminal() {
            // It finished after the read before the claim: a claim taken
            // over from a replica that stored the ending meanwhile and
            // stopped before logging and announcing it, or a turn that ended.
            // Complete the ending under this claim, as the abandoned-claim
            // look would; released without it, the claim was the last
            // record that the ending was owed (X2-20).
            return if self.complete_ending(task_id).await {
                Ending::Nothing
            } else {
                Ending::Ended { owed: true }
            };
        }
        if !task.status.state.is_interrupted() {
            return Ending::Later;
        }
        // The commit point: the grant the list showed is expired at its
        // deadline, or a renewal, a new grant or a release came first. A new
        // grant at the same deadline is told apart by its generation (R-032).
        let partition = TenantContext::partition();
        let expired = match generation {
            Some(generation) => {
                leases
                    .expire_grant(&partition, task_id, lease.deadline_ms, generation)
                    .await
            }
            None => leases.expire(&partition, task_id, lease.deadline_ms).await,
        };
        match expired {
            Ok(true) => {}
            Ok(false) => return Ending::Later,
            Err(_e) => {
                trace_warn!(task_id, error = %_e, "lapsed lease not expired; the task stays parked");
                return Ending::Later;
            }
        }
        self.cancel_parked_task(task, CancelCause::LeaseLapsed, lost, ttl)
            .await
    }

    /// Runs the executor's `cancel` hook for a parked `task` and stores it
    /// canceled with `cause`, under a claim held renewed: the lapsed-lease
    /// pass's ending, and the halted pass's (`halted`).
    pub(in crate::handler::claims::reaper) async fn cancel_parked_task(
        &self,
        task: Task,
        cause: CancelCause,
        lost: &CancellationToken,
        ttl: Duration,
    ) -> Ending {
        if !self
            .run_cancel_hook(&task, cause, lost, ttl.saturating_mul(HOOK_BUDGET))
            .await
        {
            return Ending::Later;
        }
        // The claim's fence refuses the write if another replica holds the
        // claim now; this stops before it when this replica knows already.
        if lost.is_cancelled() {
            return Ending::Later;
        }
        self.store_ending(task, cause).await
    }

    /// Stores `task` canceled with `cause`, releases its lease and
    /// announces the ending: whether that ending is still owed. The
    /// terminal-state rule refuses the write if the task finished meanwhile,
    /// and the claim's fence if the claim was taken over.
    async fn store_ending(&self, task: Task, cause: CancelCause) -> Ending {
        let id = task.id.clone();
        let mut ended = task;
        let status =
            crate::handler::cancel_cause::canceled_status(&ended.id, &ended.context_id, cause);
        crate::handler::event_processing::apply_status_transition(&mut ended, status);
        // An error is not proof the write did not land (FUP-02). Not
        // stored: the task is still parked behind its expired lease, which a
        // later pass reads again. Unknown: the claim stays, as for an ending
        // not told, and the look after it is stale completes the ending of
        // the canceled task (`finish_ended`) or hands a parked one back.
        //
        // The ending's deliveries are reserved before it is written (ENG-07
        // step 4): a stop after the write leaves rows any replica's worker
        // arms from the stored state, as well as the claim. Refused at
        // shutdown, nothing is written and a later pass reads the task again.
        let mut told = match crate::handler::event_processing::ending::Ending::reserve(
            self.ending_sinks(),
            &ended,
        )
        .await
        {
            Ok(told) => told,
            Err(_e) => {
                trace_warn!(task_id = %id, cause = %cause, error = %_e, "parked task's ending not reserved");
                return Ending::Later;
            }
        };
        let written = self.task_store.save_status_delta(&ended).await;
        match told.written(&ended, written).await {
            crate::handler::event_processing::ending::Written::Stored => {
                crate::handler::event_processing::notify_generation_bus(
                    None,
                    &*self.task_store,
                    &id,
                )
                .await;
            }
            crate::handler::event_processing::ending::Written::NotStored(_e) => {
                trace_warn!(task_id = %id, cause = %cause, error = %_e, "parked task not ended");
                return Ending::Later;
            }
            crate::handler::event_processing::ending::Written::Unsettled(_e) => {
                trace_warn!(task_id = %id, cause = %cause, error = %_e, "parked task not known to be ended; its claim is kept");
                return Ending::Unsettled;
            }
        }
        trace_warn!(task_id = %id, cause = %cause, "ended the parked task: canceled");
        if cause == CancelCause::LeaseLapsed {
            self.metrics
                .on_lease(crate::metrics::control::lease::LAPSED);
        }
        self.release_lease(&id.0).await;
        Ending::Ended {
            owed: !told.tell().await,
        }
    }

    /// Runs the executor's `cancel` hook for `task`, as `CancelTask` does for
    /// a task no turn runs, for at most `budget`: whether the pass still owns
    /// the claim afterwards. A hook that refuses, or does not return in time,
    /// is logged and the task is canceled all the same (a lapse stops a
    /// running turn without asking its executor either); once `lost` is
    /// cancelled the hook's future is dropped and the pass stops. What the
    /// hook writes goes to a live queue of the task if one is open, else
    /// nowhere; the store's status is written by the caller.
    async fn run_cancel_hook(
        &self,
        task: &Task,
        cause: CancelCause,
        lost: &CancellationToken,
        budget: Duration,
    ) -> bool {
        let turn = ExecutorTurn::default();
        if cause == CancelCause::Halted {
            turn.halt();
        } else {
            turn.lapse_lease();
        }
        let writer = TerminalTracking::new(
            self.queues.writer_for_cancel(&task.id).await,
            Arc::new(turn),
        );
        let ctx = RequestContext::new(
            Message::new(
                MessageId::new(uuid::Uuid::new_v4().to_string()),
                MessageRole::User,
                vec![],
            )
            .with_task_id(task.id.clone())
            .with_context_id(task.context_id.clone()),
            task.id.clone(),
            task.context_id.0.clone(),
        );
        tokio::select! {
            biased;
            () = lost.cancelled() => {
                trace_warn!(task_id = %task.id, "the reaper lost the task's claim during its cancel hook; a later pass ends it");
                false
            }
            hooked = tokio::time::timeout(budget, writer.cancel_with(&*self.executor, &ctx)) => {
                match hooked {
                    Ok(Ok(())) => {}
                    Ok(Err(_e)) => {
                        trace_warn!(task_id = %task.id, error = %_e, "the executor's cancel hook failed; the task is canceled");
                    }
                    Err(_) => {
                        trace_warn!(task_id = %task.id, "the executor's cancel hook did not return in time; the task is canceled");
                    }
                }
                true
            }
        }
    }
}
