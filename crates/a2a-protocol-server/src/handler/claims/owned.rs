// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Registering a claim with the renewer, for a turn and for the reaper.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use a2a_protocol_types::task::TaskId;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::{Held, TurnClaim, TurnClaims, release};

/// Hands a claim just taken to the renewer, which extends it while it is
/// held and cancels `lost` if the claim is taken over or goes unproven for
/// [`lapse_after`](super::renewal::lapse_after) of its time to live.
pub(super) fn register(
    claims: &Arc<TurnClaims>,
    partition: &str,
    task_id: &TaskId,
    token: &str,
    started: Instant,
    lost: Option<CancellationToken>,
) {
    claims.held().insert(
        token.to_owned(),
        Held {
            task_id: task_id.clone(),
            partition: partition.to_owned(),
            cancel: lost,
            turn: None,
            fresh_at: started,
            lapsed: false,
        },
    );
    claims.start_renewer();
}

impl TurnClaims {
    /// Registers a claim the reaper took on `task_id`, as a turn's is: the
    /// renewer extends it for as long as the reaper holds it, and cancels
    /// `lost` once it can no longer show the claim is this replica's (taken
    /// over, or unproven for four fifths of its time to live). The reaper's
    /// writes are fenced with the token by its own scope
    /// (`TenantContext::scope_partition`), not the request's fence slot.
    pub(crate) fn hold_for_reaper(
        self: &Arc<Self>,
        partition: &str,
        task_id: &TaskId,
        token: String,
        started: Instant,
        lost: &CancellationToken,
    ) -> TurnClaim {
        register(
            self,
            partition,
            task_id,
            &token,
            started,
            Some(lost.clone()),
        );
        TurnClaim {
            claims: Arc::clone(self),
            token,
            keep: AtomicBool::new(false),
        }
    }
}

impl TurnClaim {
    /// Releases the claim now and waits for the store's answer, where a drop
    /// releases it in the background: the reaper's next read of the task
    /// must not find its own claim still there.
    pub(crate) async fn release_now(mut self) {
        let token = std::mem::take(&mut self.token);
        release(&self.claims, &token).await;
    }
}

/// What an unattended `CancelTask` does when the record that its ending is
/// owed cannot be taken (R-008).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnrecordedEnding {
    /// Refused before any change: a strict profile applies
    /// ([`strict_drain`](crate::handler::lease::strict_drain)).
    Refuse,
    /// Accepted, with nothing to recover the ending by but this cancel.
    Proceed,
}

/// What [`TurnClaims::owe_ending`] found.
pub enum OwedMarker {
    /// Taken: the claim that records the ending as owed.
    Taken(OwedEnding),
    /// Another holder has the task's claim, and with it the ending.
    Held,
    /// The claim store did not answer: nothing records the ending.
    Unavailable,
}

/// A claim taken as the record that a task's ending is owed, by a writer
/// that is not a turn (an unattended `CancelTask`). It is renewed while it
/// is held, as a turn's is, so a slow writer keeps it past its time to
/// live; and the writer's task writes are fenced by it
/// ([`fenced`](Self::fenced)), so a writer whose claim was taken over
/// meanwhile changes nothing the new owner holds (FUP-03). Holding it is
/// not proof of owning the task: the fence is.
///
/// Dropped, it is kept: no longer renewed, its row goes stale, and the
/// reaper's `finish_ended` completes an ended task's ending and ends or
/// leaves a task that did not end as it does any task no turn runs. Only
/// [`release`](Self::release) lets it go, once the ending is told or the
/// task is known not to have ended.
pub struct OwedEnding {
    claim: TurnClaim,
    partition: String,
}

impl OwedEnding {
    /// Runs `write` fenced by this claim: a store refuses its task writes
    /// once the claim is another owner's.
    pub(crate) async fn fenced<F: std::future::Future>(&self, write: F) -> F::Output {
        crate::store::tenant::TenantContext::scope_partition(
            &self.partition,
            &self.claim.token,
            write,
        )
        .await
    }

    /// The ending is told, or the task did not end: the claim is released.
    pub(crate) async fn release(self) {
        self.claim.release_now().await;
    }
}

impl TurnClaims {
    /// Claims `task_id` in this request's partition with a new token: the
    /// token when taken.
    async fn take_row(&self, task_id: &TaskId) -> Result<Option<String>, ()> {
        let token = uuid::Uuid::new_v4().to_string();
        match self
            .store
            .claim(
                &crate::store::tenant::TenantContext::partition(),
                &task_id.0,
                &self.owner,
                &token,
                self.ttl,
            )
            .await
        {
            Ok(true) => Ok(Some(token)),
            Ok(false) => Ok(None),
            Err(_e) => {
                trace_warn!(task_id = %task_id, error = %_e, "the record that a task's ending is owed was not taken");
                Err(())
            }
        }
    }

    /// Takes a claim on `task_id` that no turn holds, as the record that its
    /// ending is owed, before something other than a turn writes that
    /// ending and tells it (an unattended `CancelTask`, ENG07-D4: taken
    /// before its hook and its terminal write, R-008). Taken, it also shows
    /// that no turn held the task's claim. [`OwedMarker::Held`] when another
    /// holder owes the ending; [`OwedMarker::Unavailable`] when the store
    /// could not be asked, so nothing records the ending.
    pub(crate) async fn owe_ending(self: &Arc<Self>, task_id: &TaskId) -> OwedMarker {
        let started = Instant::now();
        let partition = crate::store::tenant::TenantContext::partition();
        match self.take_row(task_id).await {
            Ok(Some(token)) => {
                register(self, &partition, task_id, &token, started, None);
                let claim = TurnClaim {
                    claims: Arc::clone(self),
                    token,
                    keep: AtomicBool::new(true),
                };
                OwedMarker::Taken(OwedEnding { claim, partition })
            }
            Ok(None) => OwedMarker::Held,
            Err(()) => OwedMarker::Unavailable,
        }
    }

    /// Leaves a claim row on an ended task whose turn claim shutdown has
    /// just released, as the record that its ending is owed: not renewed,
    /// it goes stale and the reaper completes the ending.
    pub(crate) async fn mark_ending_owed(&self, task_id: &TaskId) {
        let _ = self.take_row(task_id).await;
    }
}
