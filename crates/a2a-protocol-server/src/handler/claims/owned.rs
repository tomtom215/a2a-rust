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

/// What [`TurnClaims::mark_ending_owed`] found.
pub enum OwedMarker {
    /// Taken: the token of the claim row that records the ending as owed.
    Taken(String),
    /// Another holder has the task's claim, and with it the ending.
    Held,
    /// The claim store did not answer: nothing records the ending.
    Unavailable,
}

impl TurnClaims {
    /// Takes a claim on `task_id` that nothing renews and no turn holds, as
    /// the record that its ending is owed, before something other than a
    /// turn writes that ending and tells it (an unattended `CancelTask`,
    /// ENG07-D4: taken before its terminal write, so no step lies between
    /// the write and the record). Held, it also shows that no turn held the
    /// task's claim when it was taken. Told,
    /// the caller hands the token to [`ending_told`](Self::ending_told); not
    /// told, it keeps the row, which goes stale after the time to live, and
    /// the reaper's `finish_ended` completes the ending, as it does for a
    /// turn that kept its claim for repair. [`OwedMarker::Held`] when another
    /// holder owes the ending; [`OwedMarker::Unavailable`] when the store
    /// could not be asked, so nothing records the ending (R-008).
    pub(crate) async fn mark_ending_owed(&self, task_id: &TaskId) -> OwedMarker {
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
            Ok(true) => OwedMarker::Taken(token),
            Ok(false) => OwedMarker::Held,
            Err(_e) => {
                trace_warn!(task_id = %task_id, error = %_e, "the record that a task's ending is owed was not taken");
                OwedMarker::Unavailable
            }
        }
    }

    /// The ending [`mark_ending_owed`](Self::mark_ending_owed) recorded as
    /// owed was told: its marker is released.
    pub(crate) async fn ending_told(&self, token: &str) {
        release(self, token).await;
    }
}
