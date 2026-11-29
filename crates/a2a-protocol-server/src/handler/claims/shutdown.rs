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
    /// logged or announced it yet, and its fenced writes are refused from
    /// then on, its `keep_for_repair` included in effect: the row it would
    /// have kept is gone. So each task is read again once its claim is
    /// released, and one found ended is left an owed-ending claim
    /// ([`mark_ending_owed`](super::TurnClaims::mark_ending_owed)), which the
    /// reaper completes once it is stale, or releases if the log already ends
    /// with it (ENG07-D7, 2026-11-29). Read after the release, the state is
    /// final for this replica's turn: its later terminal write is fenced out.
    /// A task that cannot be read is marked too.
    pub(crate) async fn release_turn_claims(&self, budget: Duration) {
        let Some(claims) = &self.turn_claims else {
            return;
        };
        let held: Vec<(String, super::Held)> = claims.held().drain().collect();
        let release = async {
            for (token, held) in &held {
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
