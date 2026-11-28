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
    task_id: &TaskId,
    token: &str,
    started: Instant,
    lost: Option<CancellationToken>,
) {
    claims.held().insert(
        token.to_owned(),
        Held {
            task_id: task_id.clone(),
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
        task_id: &TaskId,
        token: String,
        started: Instant,
        lost: &CancellationToken,
    ) -> TurnClaim {
        register(self, task_id, &token, started, Some(lost.clone()));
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
