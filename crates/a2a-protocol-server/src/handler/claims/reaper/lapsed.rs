// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Ends a task parked at `input-required` or `auth-required` whose lease
//! lapsed (COR-08, E03 R8).
//!
//! A leased turn is watched while it runs (`handler::lease`), and its
//! watcher stops it once the lease lapses. A turn that parks ends, and its
//! watch with it; the lease stays for the turn that continues the task. So a
//! child whose parent died while it waited for an answer stayed parked: its
//! deadline was read by nobody until the parent continued it, and that
//! parent was gone.
//!
//! Each look therefore also asks the lease store for lapsed leases
//! ([`LeaseStore::lapsed_leases`]). For each one whose task no turn here
//! runs, it takes the task's claim (the lease is kept under the claim's
//! scope, the task's partition), so no continuation starts meanwhile and no
//! second replica ends the task too, and reads the task and the lease again
//! under it. A task still parked behind a lapsed lease is canceled as
//! `CancelTask` cancels one: the executor's `cancel` hook is run, the status
//! is stored `canceled` with the cause `lease-lapsed` (extension
//! `cancel/v1`), and the ending is written to the task's log (and so to its
//! audit chain) and sent to its webhooks. Then the lease and the claim are
//! released.
//!
//! A lapsed lease of a task that is running is left alone: the turn's own
//! watcher stops it, or, if its replica died, the abandoned-task pass ends
//! it. One of a task that has finished, or no longer exists, is kept for
//! [`LEASE_SWEEP_MARGIN`], so an operator reading the table after an
//! incident still finds it, and deleted by the first look that reads it
//! after that. A row is deleted only by a look that has read its task: the
//! sweep that deleted every row past the margin unread also deleted the
//! lease of a parked task no look had reached yet, and with it the only
//! record that the task was owed an ending.
//!
//! # Every lapsed lease is read in turn
//!
//! A look reads the most recently lapsed [`BATCH`] first, so a lease that
//! has just lapsed is acted on at once. Rows it cannot act on (a finished
//! task's, kept for the margin; a task a turn runs; one claimed elsewhere)
//! stay in that page, so when the page is full the look also reads the
//! page after where its last look stopped, and the next look the page after
//! that, back to the start once a page comes back short. However many rows
//! there are, each is read within as many looks as there are pages, and none
//! is deleted before it is read.
//!
//! # The ending stays inside the claim
//!
//! The claim is taken for the claim's time to live and is not renewed. The
//! reads before the hook, and the hook itself, must end within half of it,
//! measured from before the claim was asked for: the hook is given what is
//! left of that half, and a look whose reads used it all gives the task up
//! until its next look. So the hook has returned, or been dropped, while the
//! claim still holds, and a second replica cannot take the claim and run the
//! hook again while the first one's still runs. The writes after it are
//! fenced by the claim.
//!

use std::sync::{Arc, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

use a2a_protocol_types::cancel_cause::CancelCause;
use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
use a2a_protocol_types::message::{Message, MessageId, MessageRole};
use a2a_protocol_types::task::{Task, TaskId, TaskState, TaskStatus};

use super::super::TurnClaims;
use super::{BATCH, LEASE_SWEEP_MARGIN, Reaper};
use crate::handler::ExecutorTurn;
use crate::handler::messaging::terminal::TerminalTracking;
use crate::request_context::RequestContext;
use crate::store::LeaseStore;
use crate::store::lease::{LapsedLease, now_unix_ms};
use crate::store::tenant::TenantContext;

/// What a look did with one lapsed lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ending {
    /// The task was canceled; whether its ending is still owed.
    Ended { owed: bool },
    /// Its task has finished, or is gone: nothing is owed to it.
    Nothing,
    /// Not now: the task is running, is claimed elsewhere, could not be read
    /// or written, or is no longer behind a lapsed lease. A later look reads
    /// it again.
    Later,
}

/// Whether a lease lapsed at `deadline_ms` lapsed longer ago than
/// [`LEASE_SWEEP_MARGIN`] at `now_ms`: one that lapsed exactly the margin ago
/// is kept, as the sweep kept it.
pub(super) fn past_the_margin(deadline_ms: i64, now_ms: i64) -> bool {
    let margin = i64::try_from(LEASE_SWEEP_MARGIN.as_millis()).unwrap_or(i64::MAX);
    deadline_ms < now_ms.saturating_sub(margin)
}

/// Where the next look's second page starts: after this lease, or at the
/// start.
pub type LapsedCursor = std::sync::Mutex<Option<LapsedLease>>;

impl Reaper {
    /// Ends each parked task whose lease lapsed, and deletes the lapsed rows
    /// nothing is owed to once they are past the margin; see the module
    /// documentation.
    pub(super) async fn end_lapsed_parked(&self, claims: &TurnClaims) {
        let Some(leases) = &self.leases else { return };
        let now = now_unix_ms();
        let Some(head) = self.list_lapsed(&**leases, now, None).await else {
            return;
        };
        self.read_lapsed(claims, &**leases, now, &head).await;
        let Some(last) = head.last().filter(|_| head.len() == BATCH) else {
            // Every lapsed lease was in this page: the walk starts over.
            *self
                .lapsed_cursor
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = None;
            return;
        };
        // The further on of where the last look stopped and this page's end:
        // a cursor the head has since reached (rows before it were deleted)
        // is not read twice.
        let cursor = self
            .lapsed_cursor
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let after = cursor.map_or_else(
            || last.clone(),
            |cursor| {
                std::cmp::max_by(cursor, last.clone(), |a, b| {
                    a.order_key().cmp(&b.order_key())
                })
            },
        );
        let Some(page) = self.list_lapsed(&**leases, now, Some(&after)).await else {
            return;
        };
        self.read_lapsed(claims, &**leases, now, &page).await;
        *self
            .lapsed_cursor
            .lock()
            .unwrap_or_else(PoisonError::into_inner) =
            page.last().filter(|_| page.len() == BATCH).cloned();
    }

    /// One page of lapsed leases, or `None` when the store cannot be read.
    async fn list_lapsed(
        &self,
        leases: &dyn LeaseStore,
        now: i64,
        after: Option<&LapsedLease>,
    ) -> Option<Vec<LapsedLease>> {
        leases
            .lapsed_leases(now, after, BATCH)
            .await
            .inspect_err(|_e| {
                trace_warn!(error = %_e, "lapsed leases not listed; retrying next look");
            })
            .ok()
    }

    /// Acts on each lease of `page`: ends its task if it is parked, and
    /// deletes the row if nothing is owed to it and it is past the margin.
    async fn read_lapsed(
        &self,
        claims: &TurnClaims,
        leases: &dyn LeaseStore,
        now: i64,
        page: &[LapsedLease],
    ) {
        for lease in page {
            // A turn here runs the task: its watcher stops it.
            if claims.holds_task(&lease.task_id) {
                continue;
            }
            let ending = self
                .end_parked(claims, leases, &lease.tenant, &lease.task_id)
                .await;
            if ending == Ending::Nothing && past_the_margin(lease.deadline_ms, now) {
                // Unconditional: a finished task, or one that is gone, is
                // granted no new lease, so the row is the one just read.
                if let Err(_e) = leases.release(&lease.tenant, &lease.task_id).await {
                    trace_warn!(task_id = %lease.task_id, error = %_e, "lapsed lease not deleted; retrying when it is next read");
                }
            }
        }
    }

    /// Takes the claim of one task with a lapsed lease, ends it if it is
    /// still parked, and releases the claim.
    async fn end_parked(
        &self,
        claims: &TurnClaims,
        leases: &dyn LeaseStore,
        partition: &str,
        task_id: &str,
    ) -> Ending {
        let token = uuid::Uuid::new_v4().to_string();
        // Before the claim is asked for: the store starts its time to live at
        // some moment after this, so the hook's bound never overstates it.
        let hook_by = Instant::now() + claims.ttl / 2;
        match claims
            .store
            .claim(partition, task_id, &claims.owner, &token, claims.ttl)
            .await
        {
            Ok(true) => {}
            // A turn runs it (its watcher stops it) or a send continues it.
            Ok(false) => return Ending::Later,
            Err(_e) => {
                trace_warn!(task_id, error = %_e, "parked task with a lapsed lease not claimed");
                return Ending::Later;
            }
        }
        let ending = TenantContext::scope_partition(partition, &token, async {
            self.settle_reservations(task_id).await;
            self.cancel_parked(leases, task_id, hook_by).await
        })
        .await;
        // Ended, and its ending not durable: the claim stays, and the next
        // look completes the ending of the now finished task (N05).
        if ending == (Ending::Ended { owed: true }) {
            return ending;
        }
        if let Err(_e) = claims.store.release(&token).await {
            trace_warn!(task_id, error = %_e, "reaper's claim not released; it expires");
        }
        ending
    }

    /// Cancels the task if it is parked and its lease has lapsed, running the
    /// executor's hook until `hook_by` at the latest.
    async fn cancel_parked(
        &self,
        leases: &dyn LeaseStore,
        task_id: &str,
        hook_by: Instant,
    ) -> Ending {
        let id = TaskId::new(task_id);
        let task = match self.task_store.get(&id).await {
            Ok(Some(task)) => task,
            // Gone (deleted, or purged by `parked_max_age`).
            Ok(None) => return Ending::Nothing,
            Err(_e) => {
                trace_warn!(task_id, error = %_e, "parked task with a lapsed lease not read");
                return Ending::Later;
            }
        };
        if task.status.state.is_terminal() {
            return Ending::Nothing;
        }
        if !task.status.state.is_interrupted() {
            return Ending::Later;
        }
        // Read again under the claim: a continuation granted a new lease, or
        // a renewal moved the deadline, since the list was read.
        match leases.lapsed(&TenantContext::partition(), task_id).await {
            Ok(Some(true)) => {}
            Ok(_) => return Ending::Later,
            Err(_e) => {
                trace_warn!(task_id, error = %_e, "lapsed lease not read again; the task stays parked");
                return Ending::Later;
            }
        }
        let Some(bound) = hook_by
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
        else {
            trace_warn!(
                task_id,
                "the reads took half the claim's time to live; the parked task is ended by a later look"
            );
            return Ending::Later;
        };
        self.run_cancel_hook(&task, bound).await;
        let mut ended = task;
        ended.status = TaskStatus::with_timestamp(TaskState::Canceled);
        crate::handler::cancel_cause::stamp_status(
            &mut ended.status,
            &ended.id,
            &ended.context_id,
            Some(CancelCause::LeaseLapsed),
        );
        // The terminal-state rule refuses it if the task finished meanwhile,
        // and the fence if a send took the claim over since.
        if let Err(_e) = self.task_store.save_status_delta(&ended).await {
            trace_warn!(task_id, error = %_e, "parked task with a lapsed lease not ended");
            return Ending::Later;
        }
        trace_warn!(task_id, "lease lapsed; ended the parked task: canceled");
        self.metrics
            .on_lease(crate::metrics::control::lease::LAPSED);
        self.release_lease(task_id).await;
        let event = StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
            id.clone(),
            ended.context_id.clone(),
            ended.status,
        ));
        Ending::Ended {
            owed: !self.announce(&id, &event).await,
        }
    }

    /// Runs the executor's `cancel` hook for `task`, as `CancelTask` does for
    /// a task no turn runs, bounded by `bound` (what is left of half the
    /// claim's time to live; see the module documentation). What the
    /// hook writes goes to a live queue of the task if one is open, else
    /// nowhere; the store's status is written by the caller. A hook that
    /// refuses is logged and the task is canceled all the same: a lapse
    /// stops a running turn without asking its executor either.
    async fn run_cancel_hook(&self, task: &Task, bound: Duration) {
        let turn = ExecutorTurn::default();
        turn.lapse_lease();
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
        match tokio::time::timeout(bound, writer.cancel_with(&*self.executor, &ctx)).await {
            Ok(Ok(())) => {}
            Ok(Err(_e)) => {
                trace_warn!(task_id = %task.id, error = %_e, "the executor's cancel hook failed; the task is canceled");
            }
            Err(_) => {
                trace_warn!(task_id = %task.id, "the executor's cancel hook did not return in time; the task is canceled");
            }
        }
    }
}
