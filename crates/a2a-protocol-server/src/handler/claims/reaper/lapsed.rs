// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Ends a task parked at `input-required` or `auth-required` whose lease
//! lapsed (COR-08, E03 R8).
//!
//! A leased turn is watched while it runs (`handler::lease`), and its watcher
//! stops it once the lease lapses. A turn that parks ends, and its watch with
//! it; the lease stays for the turn that continues the task. So a child
//! whose parent died while it waited for an answer stayed parked: nobody read
//! its deadline. The reaper's parked pass ([`Reaper::look_parked`]) reads it.
//!
//! # One task
//!
//! For a lapsed lease whose task no turn here runs, the pass takes the task's
//! turn claim (the lease is kept under the claim's scope, the task's
//! partition) and holds it as a turn does: the renewer extends it, and if it
//! is taken over or goes unproven for four fifths of its time to live, the
//! token the pass waits on is cancelled and the pass stops, writing nothing
//! more (`TurnClaims::hold_for_reaper`). Under the claim it reads the task. A
//! parked one is then expired at the deadline the list showed
//! ([`LeaseStore::expire`]): the commit point. A renewal that came first moved
//! the deadline, and the pass leaves the task; one that comes after is
//! refused, and so does not report a lease the child no longer has. A
//! continuation needs the claim the pass holds, so it waits, and then finds
//! the task canceled. After the commit point the task is canceled as
//! `CancelTask` cancels one: the executor's `cancel` hook, for at most
//! [`HOOK_BUDGET`](super::HOOK_BUDGET) times the claim's time to live; the
//! status `canceled` with the cause `lease-lapsed`, fenced by the claim; the
//! ending in the log, the audit chain and the webhooks. Then the lease and the
//! claim are released.
//!
//! The hook can have effects outside the SDK, and the SDK does not make them
//! happen once. While the claim is this replica's no other replica runs the
//! hook for the task; a replica that dies, or loses the claim, after the hook
//! began and before the status was stored leaves the lease expired and the
//! task parked, and the next pass to take the claim runs the hook again. A
//! hook must be idempotent, as a `CancelTask` a client repeats already
//! requires.
//!
//! # What is kept
//!
//! A lease whose task is not yet ended (claimed elsewhere, a read or write
//! that failed, ownership lost, the hook interrupted) stays, expired or not,
//! and a later pass reads it again: until the task is stored ended, the row
//! is the record that the task is owed an ending. Once the status is stored
//! the lease is released, and what may still be owed (the ending in the log
//! and to the webhooks, when the announce failed) is recorded by the claim
//! the pass keeps for repair, which the abandoned-claim look's
//! `finish_ended` completes once it is stale, on a claim store that lists
//! such claims (the SQL ones, `TurnClaimStore::ended_unreleased`). A later
//! parked pass finds the task finished and does not complete its ending
//! (ENG07-D9, 2026-11-29, where this paragraph said the lease recorded that
//! too).
//! A lease of a task that is running is left to the turn's own watcher, or to
//! the abandoned-task pass if its replica died. A lease of a task that has
//! finished, or no longer exists, is kept for [`LEASE_SWEEP_MARGIN`] (an
//! operator reading the table after an incident still finds it) and then
//! deleted by the first pass that reads it.
//!
//! Except one keyed by the tenant alone, on a handler that isolates callers,
//! whose task this pass cannot find: it may be a lease granted before leases
//! were kept under the partition (2026-11-26), and the task's partition
//! cannot be read from it. It is kept, and reported on every pass (a warning
//! and the lease event [`UNRESOLVED`](crate::metrics::control::lease::UNRESOLVED)),
//! for an operator to drain; the handler's readiness refuses traffic while the
//! store holds such leases ([`LeaseStore::pre_partition_leases`]).
//!
//! # Every lapsed lease is read in turn
//!
//! A pass reads the most recently lapsed [`BATCH`] first, so a lease that has
//! just lapsed is acted on at once. Rows it cannot act on stay in that page,
//! so when the page is full the pass also reads the page after where its last
//! pass stopped, and the next pass the page after that, back to the start
//! once a page comes back short. However many rows there are, each is read
//! within as many passes as there are pages, and none is deleted before it is
//! read. The leases of a page are read [`CONCURRENCY`] at a time, so a hook
//! that hangs holds up its own task and not the others, and the pass runs on
//! a loop of its own, so it holds up neither the abandoned-task pass nor the
//! completion of endings ([`Reaper::run`]).
//!
//! [`LEASE_SWEEP_MARGIN`]: super::LEASE_SWEEP_MARGIN

use std::sync::{Arc, PoisonError};

use futures_util::StreamExt as _;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use a2a_protocol_types::task::TaskId;

use super::super::TurnClaims;
use super::{BATCH, CONCURRENCY, LEASE_SWEEP_MARGIN, Reaper};
use crate::store::LeaseStore;
use crate::store::lease::{LapsedLease, now_unix_ms};
use crate::store::tenant::TenantContext;

mod ending;

/// What a pass did with one lapsed lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ending {
    /// The task was canceled; whether its ending is still owed.
    Ended { owed: bool },
    /// Its task has finished, or is gone: nothing is owed to it.
    Nothing,
    /// Possibly a lease from before leases were keyed by partition, whose
    /// task cannot be found: kept and reported.
    Unresolved,
    /// Not now: a later pass reads it again.
    Later,
    /// Its canceled status may have been stored: the claim is kept, as for
    /// an ending not told (FUP-02).
    Unsettled,
}

impl Ending {
    /// Whether the claim stays, unrenewed, for a later look to complete
    /// what may be owed.
    pub(super) const fn keeps_claim(self) -> bool {
        matches!(self, Self::Ended { owed: true } | Self::Unsettled)
    }
}

/// Whether a lease lapsed at `deadline_ms` lapsed longer ago than
/// [`LEASE_SWEEP_MARGIN`] at `now_ms`: one that lapsed exactly the margin ago
/// is kept, as the sweep kept it.
pub(super) fn past_the_margin(deadline_ms: i64, now_ms: i64) -> bool {
    let margin = i64::try_from(LEASE_SWEEP_MARGIN.as_millis()).unwrap_or(i64::MAX);
    deadline_ms < now_ms.saturating_sub(margin)
}

/// Where the next pass's second page starts: after this lease, or at the
/// start.
pub type LapsedCursor = std::sync::Mutex<Option<LapsedLease>>;

impl Reaper {
    /// One parked pass: ends each parked task whose lease lapsed, and
    /// deletes the lapsed rows nothing is owed to once they are past the
    /// margin; see the module documentation. `None` once the handler is gone.
    pub async fn look_parked(&self) -> Option<()> {
        let claims = self.claims.upgrade()?;
        let Some(leases) = &self.leases else {
            return Some(());
        };
        let now = now_unix_ms();
        let Some(head) = self.list_lapsed(&**leases, now, None).await else {
            return Some(());
        };
        self.read_lapsed(&claims, &**leases, now, &head).await;
        let Some((last, _)) = head.last().filter(|_| head.len() == BATCH) else {
            // Every lapsed lease was in this page: the walk starts over.
            *self.cursor() = None;
            return Some(());
        };
        // The further on of where the last pass stopped and this page's end:
        // a cursor the head has since reached (rows before it were deleted)
        // is not read twice.
        let cursor = self.cursor().clone();
        let after = cursor.map_or_else(
            || last.clone(),
            |cursor| {
                std::cmp::max_by(cursor, last.clone(), |a, b| {
                    a.order_key().cmp(&b.order_key())
                })
            },
        );
        let Some(page) = self.list_lapsed(&**leases, now, Some(&after)).await else {
            return Some(());
        };
        self.read_lapsed(&claims, &**leases, now, &page).await;
        *self.cursor() = page
            .last()
            .filter(|_| page.len() == BATCH)
            .map(|(lease, _)| lease.clone());
        Some(())
    }

    fn cursor(&self) -> std::sync::MutexGuard<'_, Option<LapsedLease>> {
        self.lapsed_cursor
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// One page of lapsed leases, each with the generation of the grant
    /// read (R-032), or `None` when the store cannot be read.
    async fn list_lapsed(
        &self,
        leases: &dyn LeaseStore,
        now: i64,
        after: Option<&LapsedLease>,
    ) -> Option<Vec<(LapsedLease, Option<u64>)>> {
        leases
            .lapsed_grants(now, after, BATCH)
            .await
            .inspect_err(|_e| {
                trace_warn!(error = %_e, "lapsed leases not listed; retrying next pass");
            })
            .ok()
    }

    /// Acts on each lease of `page`, [`CONCURRENCY`] at a time.
    async fn read_lapsed(
        &self,
        claims: &Arc<TurnClaims>,
        leases: &dyn LeaseStore,
        now: i64,
        page: &[(LapsedLease, Option<u64>)],
    ) {
        futures_util::stream::iter(page)
            .for_each_concurrent(CONCURRENCY, |(lease, generation)| {
                self.read_one(claims, leases, now, lease, *generation)
            })
            .await;
    }

    /// Ends `lease`'s task if it is parked; deletes the row if nothing is
    /// owed to it and it is past the margin; reports it if it cannot tell.
    /// Each change is fenced by the grant read, `lease`'s deadline and
    /// `generation`: a grant made since is left as it is (R-032).
    async fn read_one(
        &self,
        claims: &Arc<TurnClaims>,
        leases: &dyn LeaseStore,
        now: i64,
        lease: &LapsedLease,
        generation: Option<u64>,
    ) {
        // A turn here runs the task in this partition: its watcher stops it.
        if claims.holds_task(&lease.tenant, &lease.task_id) {
            return;
        }
        match self.end_parked(claims, leases, lease, generation).await {
            Ending::Nothing if past_the_margin(lease.deadline_ms, now) => {
                // Fenced by the grant read, not by the task's state: until
                // R-032 this deleted by key, on the belief that a finished or
                // missing task is granted no new lease.
                let released = leases.release_lapsed(
                    &lease.tenant,
                    &lease.task_id,
                    lease.deadline_ms,
                    generation,
                );
                if let Err(_e) = released.await {
                    trace_warn!(task_id = %lease.task_id, error = %_e, "lapsed lease not deleted; retrying when it is next read");
                }
            }
            Ending::Unresolved => {
                trace_warn!(
                    task_id = %lease.task_id,
                    "a lapsed lease keyed by the tenant alone names no task this handler can find: \
                     it may have been granted before leases were kept under the caller's partition, \
                     and it is kept until an operator drains it (ADR 0020)"
                );
                self.metrics
                    .on_lease(crate::metrics::control::lease::UNRESOLVED);
            }
            _ => {}
        }
    }

    /// Takes the claim of one task with a lapsed lease, holds it renewed,
    /// ends the task if it is still parked, and releases the claim.
    async fn end_parked(
        &self,
        claims: &Arc<TurnClaims>,
        leases: &dyn LeaseStore,
        lease: &LapsedLease,
        generation: Option<u64>,
    ) -> Ending {
        let (partition, task_id) = (lease.tenant.as_str(), lease.task_id.as_str());
        // Read before the claim: a task that has finished is not claimed.
        // If a replica stopped after storing its ending and before logging
        // it, its stale claim is the abandoned-claim look's record that the
        // ending is owed; taken here and released, it was lost (X2-20). A
        // read that fails, or finds nothing, is decided under the claim.
        let read = TenantContext::scope_partition(partition, "", async {
            self.task_store.get(&TaskId::new(task_id)).await
        })
        .await;
        if matches!(&read, Ok(Some(task)) if task.status.state.is_terminal()) {
            return Ending::Nothing;
        }
        let token = uuid::Uuid::new_v4().to_string();
        // Before the claim is asked for: the store starts its time to live at
        // some moment after this, so the proof is never overstated.
        let started = Instant::now();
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
        let lost = CancellationToken::new();
        let held = claims.hold_for_reaper(
            partition,
            &TaskId::new(task_id),
            token.clone(),
            started,
            &lost,
        );
        let ending = TenantContext::scope_partition(partition, &token, async {
            self.settle_reservations(task_id).await;
            self.cancel_parked(leases, lease, generation, &lost, claims.ttl)
                .await
        })
        .await;
        if ending.keeps_claim() {
            // Ended, and its ending not durable: the claim stays, unrenewed,
            // and a later pass completes the ending of the now finished task
            // (N05).
            held.keep_for_repair();
            drop(held);
        } else {
            held.release_now().await;
        }
        ending
    }
}
