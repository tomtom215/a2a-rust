// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Companion-crate test driver exposing synchronous `Reaper` passes for
//! multi-store SQLite/PostgreSQL crash-recovery tests in `a2a-protocol-sdk`.

#![allow(missing_docs)]

use std::sync::{Arc, RwLock};
use std::time::Duration;

use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::executor::AgentExecutor;
use crate::handler::PushLanes;
use crate::handler::halt::{HaltScope, Halts};
use crate::limits::HandlerLimits;
use crate::metrics::NoopMetrics;
use crate::push::{InMemoryPushConfigStore, PushConfigStore, PushOutbox, PushSender};
use crate::store::claim::TurnClaimStore;
use crate::store::{LeaseStore, TaskStore};
use crate::streaming::EventQueueManager;

use super::super::TurnClaims;
use super::halted::HaltedPass;
use super::{LapsedCursor, Reaper};

/// Keeps a [`ReaperDriver`]'s turn-claim owner alive until dropped (simulating
/// a replica going away when dropped).
pub struct ClaimsGuard(#[allow(dead_code)] Arc<TurnClaims>);

pub struct ReaperDriver {
    reaper: Reaper,
}

impl ReaperDriver {
    pub fn new(
        tasks: &Arc<dyn TaskStore>,
        leases: Arc<dyn LeaseStore>,
        executor: Arc<dyn AgentExecutor>,
        claim_ttl: Duration,
    ) -> Option<(Self, ClaimsGuard)> {
        let claim_store = tasks.turn_claims()?;
        Some(Self::with_claim_store(
            tasks,
            claim_store,
            leases,
            executor,
            claim_ttl,
        ))
    }

    pub fn with_claim_store(
        tasks: &Arc<dyn TaskStore>,
        claim_store: Arc<dyn TurnClaimStore>,
        leases: Arc<dyn LeaseStore>,
        executor: Arc<dyn AgentExecutor>,
        claim_ttl: Duration,
    ) -> (Self, ClaimsGuard) {
        let claims = Arc::new(TurnClaims::new(
            claim_store,
            Some(uuid::Uuid::new_v4().to_string()),
            claim_ttl,
            claim_ttl / 5,
        ));
        let reaper = Reaper {
            claims: Arc::downgrade(&claims),
            task_store: Arc::clone(tasks),
            push_config_store: Arc::new(InMemoryPushConfigStore::new()),
            push_sender: None,
            push_lanes: PushLanes::default(),
            leases: Some(leases),
            executor,
            queues: EventQueueManager::new(),
            lapsed_cursor: LapsedCursor::default(),
            halted: HaltedPass::default(),
            callers_isolated: false,
            limits: HandlerLimits::default(),
            metrics: Arc::new(NoopMetrics),
        };
        (Self { reaper }, ClaimsGuard(claims))
    }

    pub fn set_task_store(&mut self, tasks: Arc<dyn TaskStore>) {
        self.reaper.task_store = tasks;
    }

    pub fn set_halted(&mut self, scope: &HaltScope, reason: &str) {
        let halts = Arc::new(RwLock::new(Halts::default()));
        if let Ok(mut w) = halts.write() {
            w.set_entry(crate::store::StoredHalt::new(
                scope.clone(),
                reason.to_owned(),
                "",
            ));
        }
        self.reaper.halted = HaltedPass::new(halts);
    }

    pub fn wire_push_outbox(
        &mut self,
        configs: &Arc<dyn PushConfigStore>,
        sender: Arc<dyn PushSender>,
        outbox: Arc<dyn PushOutbox>,
        tasks: &Arc<dyn TaskStore>,
    ) {
        let lanes = PushLanes::with_reservations(
            Arc::clone(configs),
            Some(Arc::clone(&sender)),
            HandlerLimits::default(),
            Arc::new(NoopMetrics),
            TaskTracker::new(),
            Some((outbox, CancellationToken::new())),
            Some(Arc::clone(tasks)),
        );
        self.reaper.push_lanes = lanes;
        self.reaper.push_config_store = Arc::clone(configs);
        self.reaper.push_sender = Some(sender);
    }

    pub async fn look(&self) -> Option<usize> {
        self.reaper.look_batch().await.map(|(ended, _)| ended)
    }

    pub async fn look_parked(&self) -> Option<()> {
        self.reaper.look_parked().await
    }

    pub async fn look_halted(&self) -> Option<()> {
        self.reaper.look_halted().await
    }
}

pub fn start_reaper(handler: &crate::RequestHandler) {
    handler.start_reaper();
}
