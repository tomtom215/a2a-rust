// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Ends the parked tasks of a halted scope (X2-7).
//!
//! A halt fires the tokens of the turns that run; a task parked at
//! `input-required` or `auth-required` has no turn, so nothing reached it,
//! and it stayed parked, refused, for good. While any halt is in force, each
//! look reads one page of the store's parked tasks
//! ([`TaskStore::parked_tasks`], every partition, in order, the next look
//! going on from where this one stopped) and ends each one a halt covers as
//! the lapsed-lease pass ends a task (`lapsed`): read before the claim, the
//! claim taken and held renewed, the task read again under it and still
//! parked and still halted, the executor's `cancel` hook within its budget,
//! then `canceled` with the cause `halted`, fenced by the claim, and the
//! ending logged and announced. A claim held elsewhere (a turn, another
//! replica's pass) leaves the task for a later look, so two replicas never
//! end it twice; one that dies mid-ending leaves its claim, and the
//! abandoned-claim look or a later pass finishes (`lapsed_tests::persistent`
//! for the lease's case).
//!
//! Each replica acts on the halts it has read: those given to it, and with a
//! halt store those it polled. A store that cannot list parked tasks
//! (`None`, a store of your own that keeps the default) is reported once and
//! its parked tasks stay parked, as before. The hook runs at least once, not
//! exactly once: a replica that dies after it runs leaves the next pass to
//! run it again.

use std::sync::{Arc, PoisonError};

use futures_util::StreamExt as _;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use a2a_protocol_extensions::cancel_cause::CancelCause;
use a2a_protocol_extensions::lineage::Lineage;
use a2a_protocol_types::task::{Task, TaskId};

use super::super::TurnClaims;
use super::lapsed::Ending;
use super::{BATCH, CONCURRENCY, Reaper};
use crate::handler::halt::Halts;
use crate::store::ParkedTask;
use crate::store::tenant::{CALLER_SEPARATOR, TenantContext};

/// What the halted pass reads: the handler's halts, and where its next
/// look starts.
#[derive(Default)]
pub struct HaltedPass {
    halts: Arc<std::sync::RwLock<Halts>>,
    cursor: std::sync::Mutex<Option<ParkedTask>>,
    unlisted_reported: std::sync::atomic::AtomicBool,
}

impl HaltedPass {
    /// Reads `halts`, the handler's.
    pub fn new(halts: Arc<std::sync::RwLock<Halts>>) -> Self {
        Self {
            halts,
            ..Self::default()
        }
    }

    fn halts(&self) -> std::sync::RwLockReadGuard<'_, Halts> {
        self.halts.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn cursor(&self) -> std::sync::MutexGuard<'_, Option<ParkedTask>> {
        self.cursor.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Why a halt covers `task` in `tenant` (and optional `caller`), if one does.
    fn covers(&self, tenant: &str, caller: Option<&str>, task: &Task) -> bool {
        let root = Lineage::of_task(task)
            .ok()
            .flatten()
            .map_or_else(|| task.context_id.0.clone(), |lineage| lineage.root);
        self.halts()
            .reason_for_turn(tenant, &root, caller)
            .is_some()
    }
}

/// The tenant and optional isolated caller a partition belongs to.
fn split_partition(partition: &str) -> (&str, Option<&str>) {
    partition
        .split_once(CALLER_SEPARATOR)
        .map_or((partition, None), |(tenant, caller)| (tenant, Some(caller)))
}

impl Reaper {
    /// One halted pass; see the module documentation. `None` once the
    /// handler is gone.
    pub async fn look_halted(&self) -> Option<()> {
        let claims = self.claims.upgrade()?;
        if self.halted.halts().is_empty() {
            *self.halted.cursor() = None;
            return Some(());
        }
        let after = self.halted.cursor().clone();
        let page = match self.task_store.parked_tasks(after.as_ref(), BATCH).await {
            Ok(Some(page)) => page,
            Ok(None) => {
                if !self
                    .halted
                    .unlisted_reported
                    .swap(true, std::sync::atomic::Ordering::Relaxed)
                {
                    trace_warn!(
                        "the task store cannot list its parked tasks (TaskStore::parked_tasks): a \
                         halt does not end them, and they stay parked until cancelled (X2-7)"
                    );
                }
                return Some(());
            }
            Err(_e) => {
                trace_warn!(error = %_e, "parked tasks not listed for the halts in force; retrying next pass");
                return Some(());
            }
        };
        futures_util::stream::iter(&page)
            .for_each_concurrent(CONCURRENCY, |parked| self.end_halted(&claims, parked))
            .await;
        *self.halted.cursor() = page.last().filter(|_| page.len() == BATCH).cloned();
        Some(())
    }

    /// Ends `parked` if a halt covers it; see the module documentation.
    async fn end_halted(&self, claims: &Arc<TurnClaims>, parked: &ParkedTask) {
        let (partition, task_id) = (parked.partition.as_str(), parked.task_id.as_str());
        let (tenant, caller) = split_partition(partition);
        // A turn here runs it in this partition, or no halt can cover it: nothing to read.
        if claims.holds_task(partition, task_id) || !self.halted.halts().may_cover(tenant) {
            return;
        }
        let read = TenantContext::scope_partition(partition, "", async {
            self.task_store.get(&TaskId::new(task_id)).await
        })
        .await;
        match read {
            Ok(Some(task))
                if task.status.state.is_interrupted()
                    && self.halted.covers(tenant, caller, &task) => {}
            _ => return,
        }
        let token = uuid::Uuid::new_v4().to_string();
        let started = Instant::now();
        match claims
            .store
            .claim(partition, task_id, &claims.owner, &token, claims.ttl)
            .await
        {
            Ok(true) => {}
            Ok(false) => return,
            Err(_e) => {
                trace_warn!(task_id, error = %_e, "halted parked task not claimed");
                return;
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
            self.cancel_halted(tenant, caller, task_id, &lost, claims.ttl)
                .await
        })
        .await;
        if ending.keeps_claim() {
            held.keep_for_repair();
            drop(held);
        } else {
            held.release_now().await;
        }
    }

    /// Under the claim: cancels the task if it is still parked and still
    /// halted.
    async fn cancel_halted(
        &self,
        tenant: &str,
        caller: Option<&str>,
        task_id: &str,
        lost: &CancellationToken,
        ttl: std::time::Duration,
    ) -> Ending {
        let task = match self.task_store.get(&TaskId::new(task_id)).await {
            Ok(Some(task)) => task,
            Ok(None) => return Ending::Nothing,
            Err(_e) => {
                trace_warn!(task_id, error = %_e, "halted parked task not read under its claim");
                return Ending::Later;
            }
        };
        // Ended since the read before the claim: completed under it, as the
        // lapsed pass does (X2-20); released without it, the claim was the
        // last record that the ending was owed (FUP-02).
        if task.status.state.is_terminal() {
            return if self.complete_ending(task_id).await {
                Ending::Nothing
            } else {
                Ending::Ended { owed: true }
            };
        }
        if !task.status.state.is_interrupted() || !self.halted.covers(tenant, caller, &task) {
            return Ending::Later;
        }
        self.cancel_parked_task(task, CancelCause::Halted, lost, ttl)
            .await
    }
}
