// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Freeing this replica's turn claims at shutdown.

use std::time::Duration;

use crate::handler::RequestHandler;
use crate::store::tenant::TenantContext;

impl RequestHandler {
    /// Releases every claim this handler holds, so the tasks it was running
    /// can continue on another replica at once rather than after the claims'
    /// time to live: for shutdown, within `budget`. An executor still
    /// running then has its next write refused, as after a takeover.
    ///
    /// A turn that stored its task's ending before the release may not have
    /// logged or announced it yet, and once its claim is gone its fenced
    /// writes are refused, and the row that said the ending is owed with it.
    /// So the claim is released unless its task is stored ended, in one
    /// atomic step ([`TurnClaimStore::release_unless_ended`](crate::store::TurnClaimStore::release_unless_ended)):
    /// a claim behind an ended task is kept, the turn can still append its
    /// ending under it, and the reaper completes what is left once it is
    /// stale. A process killed at any point leaves the claim or no claim
    /// behind a task that had not ended; there is no step between them
    /// (ENG07-D7, the review of 2026-11-29).
    ///
    /// A store that cannot decide (no task table: the in-memory claims)
    /// releases, reads the task again, and leaves an owed-ending claim
    /// ([`mark_ending_owed`](super::TurnClaims::mark_ending_owed)) behind one
    /// found ended or unreadable. Read after the release, the state is final
    /// for this replica's turn, whose later terminal write is fenced out.
    /// Such a store is process-local, so a process killed between the two
    /// steps loses the claims with it.
    ///
    /// A turn that has ended releases its own claim from a spawned task (its
    /// [`TurnClaim`](super::TurnClaim) is dropped where nothing can wait), and
    /// until that task runs the claim is still among the held ones. Those
    /// releases are waited for first, within `budget`: read before them, a
    /// claim its turn is letting go was taken for one that may owe its ending
    /// and kept, and a process exiting after shutdown left its task claimed
    /// for the time to live.
    pub(crate) async fn release_turn_claims(&self, budget: Duration) {
        let Some(claims) = &self.turn_claims else {
            return;
        };
        let release = async {
            claims.releasing.close();
            claims.releasing.wait().await;
            let held: Vec<(String, super::Held)> = claims.held().drain().collect();
            for (token, held) in &held {
                match claims.store.release_unless_ended(token).await {
                    Ok(crate::store::ClaimRelease::Unsupported) => {}
                    Ok(_) => continue,
                    Err(_e) => {
                        trace_warn!(
                            error = %_e,
                            "turn claim not released at shutdown; its task waits for it to expire"
                        );
                        continue;
                    }
                }
                if let Err(_e) = claims.store.release(token).await {
                    trace_warn!(
                        error = %_e,
                        "turn claim not released at shutdown; its task waits for it to expire"
                    );
                    continue;
                }
                TenantContext::scope_partition(&held.partition, "", async {
                    let ended = match self.task_store.get(&held.task_id).await {
                        Ok(Some(task)) => task.status.state.is_terminal(),
                        Ok(None) => false,
                        Err(_) => true,
                    };
                    if ended {
                        claims.mark_ending_owed(&held.task_id).await;
                    }
                })
                .await;
            }
        };
        if tokio::time::timeout(budget, release).await.is_err() {
            trace_warn!("turn claims not all released within the shutdown budget");
        }
    }
}

#[cfg(test)]
#[path = "shutdown_tests.rs"]
mod tests;
