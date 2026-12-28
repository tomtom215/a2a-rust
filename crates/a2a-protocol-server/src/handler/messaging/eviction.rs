// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Registering a task's cancellation token, with an O(1) age-indexed
//! stale-token sweep that keeps the map bounded without scanning all live
//! tokens on every send.
//!
//! The token goes in BEFORE the task is saved: a task that exists in the store
//! with no token has a window in which a concurrent `CancelTask` silently fails
//! to cancel. When the map reaches [`HandlerLimits::max_cancellation_tokens`],
//! registration inspects at most [`SWEEP_BATCH_LIMIT`] oldest/cancelled entries
//! from [`TokenEvictionQueue`] in O(1) time instead of performing an O(N) full
//! table scan on every `SendMessage`.
//!
//! [`HandlerLimits::max_cancellation_tokens`]: crate::handler::HandlerLimits::max_cancellation_tokens

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use a2a_protocol_types::task::TaskId;
use tokio_util::sync::CancellationToken;

use super::super::{CancellationEntry, ExecutorTurn, RequestHandler};
use super::decisions::{evict_aged_token, token_aged, token_still_evictable};
use crate::store::tenant::{PartitionedTaskKey, TenantContext};

/// Maximum number of candidate entries inspected per `SendMessage` when the
/// cancellation token map is at or above `max_cancellation_tokens`.
const SWEEP_BATCH_LIMIT: usize = 64;

/// Backoff before re-probing aged tokens whose queues were all confirmed live,
/// preventing repeated async queue-liveness checks on every send when a server
/// legitimately runs more than `max_cancellation_tokens` long-lived tasks.
const AGED_LIVE_REPROBE_COOLDOWN: Duration = Duration::from_secs(1);

/// Age-ordered eviction queue paired with `RequestHandler::cancellation_tokens`.
///
/// Entries are appended in monotonic registration order (`created_at`), so the
/// front always holds the oldest un-requeued token and an un-aged front entry
/// terminates the sweep in O(1).
#[derive(Debug, Default)]
pub(crate) struct TokenEvictionQueue {
    /// Monotonically age-ordered registration log `(created_at, key)`.
    order: VecDeque<(Instant, PartitionedTaskKey)>,
    /// Keys explicitly cancelled via `CancelTask` for O(1) targeted eviction.
    cancelled: VecDeque<PartitionedTaskKey>,
    /// Earliest instant at which another batch of aged tokens should be probed
    /// after a full batch was confirmed live.
    next_aged_reprobe: Option<Instant>,
}

impl TokenEvictionQueue {
    /// Records a newly cancelled key for O(1) reclamation when at capacity.
    pub(crate) fn note_cancelled(&mut self, key: PartitionedTaskKey, cap: usize) {
        if self.cancelled.len() < cap.max(SWEEP_BATCH_LIMIT) {
            self.cancelled.push_back(key);
        }
    }

    /// Clears all tracked eviction metadata (used during handler shutdown).
    pub(crate) fn clear(&mut self) {
        self.order.clear();
        self.cancelled.clear();
        self.next_aged_reprobe = None;
    }

    /// Appends `(created_at, key)` and lazily discards up to 2 dead entries
    /// from the front so memory stays bounded in O(1) amortized time even when
    /// the map stays below `max_cancellation_tokens` over millions of tasks.
    fn record_insert(
        &mut self,
        created_at: Instant,
        key: PartitionedTaskKey,
        tokens: &HashMap<PartitionedTaskKey, CancellationEntry>,
        max_tokens: usize,
    ) {
        let mut pruned = 0;
        while pruned < 2
            && let Some((ts, front_key)) = self.order.front()
        {
            let alive = tokens
                .get(front_key)
                .is_some_and(|entry| entry.created_at == *ts);
            if alive {
                break;
            }
            self.order.pop_front();
            pruned += 1;
        }
        self.order.push_back((created_at, key));
        let compact_threshold = tokens
            .len()
            .saturating_mul(4)
            .max(max_tokens.saturating_mul(2))
            .max(SWEEP_BATCH_LIMIT * 4);
        if self.order.len() > compact_threshold {
            self.order
                .retain(|(ts, k)| tokens.get(k).is_some_and(|entry| entry.created_at == *ts));
        }
    }
}

impl RequestHandler {
    /// Sweeps up to [`SWEEP_BATCH_LIMIT`] stale tokens in O(1) if the map is
    /// at capacity, then inserts `token` for `task_id`, returning the turn
    /// state the executor will report through.
    pub(super) async fn register_cancellation_token(
        &self,
        task_id: &TaskId,
        token: CancellationToken,
        lineage: a2a_protocol_extensions::lineage::Lineage,
        caller: Option<String>,
        inbox: Option<Arc<crate::steering::Inbox>>,
    ) -> Arc<ExecutorTurn> {
        let partition = TenantContext::partition();
        let key = PartitionedTaskKey::new(partition.clone(), task_id.clone());
        let turn = Arc::new(ExecutorTurn::with_inbox(inbox));
        let now = Instant::now();
        let entry = CancellationEntry {
            token,
            created_at: now,
            turn: Arc::clone(&turn),
            partition,
            tenant: TenantContext::current(),
            caller: caller.or_else(TenantContext::caller),
            lineage,
        };

        let max_tokens = self.limits.max_cancellation_tokens;
        let max_age = self.limits.max_token_age;

        // Single write-lock acquisition in the common (below-capacity or no
        // aged-candidate) case. Aged candidates requiring async queue-liveness
        // checks are confirmed outside the lock.
        let aged_candidates = {
            let mut tokens = self.cancellation_tokens.write().await;
            if tokens.len() < max_tokens {
                tokens.insert(key.clone(), entry);
                let mut evict_q = self
                    .token_eviction
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                evict_q.record_insert(now, key, &tokens, max_tokens);
                return turn;
            }

            let aged = self.sweep_bounded_under_lock(&mut tokens, now, max_age);
            if aged.is_empty() {
                tokens.insert(key.clone(), entry);
                let mut evict_q = self
                    .token_eviction
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                evict_q.record_insert(now, key, &tokens, max_tokens);
                return turn;
            }
            aged
        };

        // Confirm aged candidates outside the map lock so queue lookups never
        // stall other sends or cancels.
        let (evictable, still_live) = self.confirm_aged_candidates(aged_candidates).await;

        let evict_now = Instant::now();
        let mut tokens = self.cancellation_tokens.write().await;
        for stale_key in &evictable {
            let evict = tokens
                .get(stale_key)
                .is_some_and(|e| token_still_evictable(e, evict_now, max_age));
            if evict {
                tokens.remove(stale_key);
            }
        }
        tokens.insert(key.clone(), entry);
        {
            let mut evict_q = self
                .token_eviction
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            for (ts, live_key) in &still_live {
                if tokens.get(live_key).is_some_and(|e| e.created_at == *ts) {
                    evict_q.order.push_back((*ts, live_key.clone()));
                }
            }
            if evictable.is_empty() && still_live.len() >= SWEEP_BATCH_LIMIT {
                evict_q.next_aged_reprobe = Some(evict_now + AGED_LIVE_REPROBE_COOLDOWN);
            } else if !evictable.is_empty() {
                evict_q.next_aged_reprobe = None;
            }
            evict_q.record_insert(now, key, &tokens, max_tokens);
        }
        drop(tokens);
        turn
    }

    /// Reclaims up to [`SWEEP_BATCH_LIMIT`] cancelled entries inline and
    /// collects up to [`SWEEP_BATCH_LIMIT`] aged entries for off-lock queue
    /// liveness confirmation, strictly in O(1) work per call.
    fn sweep_bounded_under_lock(
        &self,
        tokens: &mut HashMap<PartitionedTaskKey, CancellationEntry>,
        now: Instant,
        max_age: Duration,
    ) -> Vec<(Instant, PartitionedTaskKey)> {
        let mut evict_q = self
            .token_eviction
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let probe_aged = evict_q.next_aged_reprobe.is_none_or(|at| now >= at);
        let mut removed_any = false;
        let mut aged = Vec::new();

        // 1. Drain explicitly cancelled keys first (O(1) targeted removal).
        for _ in 0..SWEEP_BATCH_LIMIT {
            let Some(key) = evict_q.cancelled.pop_front() else {
                break;
            };
            if tokens.get(&key).is_some_and(|e| e.token.is_cancelled()) {
                tokens.remove(&key);
                removed_any = true;
            }
        }

        // 2. Pop oldest entries from the monotonic registration queue.
        let mut inspected = 0;
        while inspected < SWEEP_BATCH_LIMIT && aged.len() < SWEEP_BATCH_LIMIT {
            let Some((ts, key)) = evict_q.order.pop_front() else {
                break;
            };
            let Some(entry) = tokens.get(&key) else {
                continue;
            };
            if entry.created_at != ts {
                // Replaced by a fresher registration.
                continue;
            }
            inspected += 1;
            if entry.token.is_cancelled() {
                tokens.remove(&key);
                removed_any = true;
            } else if token_aged(now.duration_since(entry.created_at), max_age) {
                if probe_aged {
                    aged.push((ts, key));
                } else {
                    evict_q.order.push_front((ts, key));
                    break;
                }
            } else {
                // Queue is oldest-first: nothing behind this entry can be aged.
                evict_q.order.push_front((ts, key));
                break;
            }
        }

        // 3. Bounded fallback for entries inserted directly into the map
        //    (outside `register_cancellation_token`, e.g. white-box tests).
        if !removed_any && aged.is_empty() && evict_q.order.len() < tokens.len() {
            let mut cancelled_fallback = Vec::new();
            for (key, entry) in tokens.iter().take(SWEEP_BATCH_LIMIT) {
                if entry.token.is_cancelled() {
                    cancelled_fallback.push(key.clone());
                } else if probe_aged && token_aged(now.duration_since(entry.created_at), max_age) {
                    aged.push((entry.created_at, key.clone()));
                }
            }
            for key in cancelled_fallback {
                tokens.remove(&key);
            }
        }

        drop(evict_q);
        aged
    }

    /// Keeps only the aged candidates whose event queue is no longer
    /// registered in that candidate's own partition — i.e. the executor has
    /// finished but the token lingered. A token whose queue is still live is
    /// returned in `still_live` so the task remains cancelable.
    async fn confirm_aged_candidates(
        &self,
        aged: Vec<(Instant, PartitionedTaskKey)>,
    ) -> (Vec<PartitionedTaskKey>, Vec<(Instant, PartitionedTaskKey)>) {
        let mut evictable = Vec::new();
        let mut still_live = Vec::new();
        for (ts, key) in aged {
            let queue_live = self.event_queue_manager.has_queue_for(&key).await;
            if evict_aged_token(queue_live) {
                evictable.push(key);
            } else {
                still_live.push((ts, key));
            }
        }
        (evictable, still_live)
    }
}
