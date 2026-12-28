// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Sharded single-partition task store ([`PartitionStore`]), constructors,
//! shard routing, idempotency key leasing, and artifact-delta helpers.

use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher as _;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Instant;

use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::message::MessageId;
use a2a_protocol_types::task::{Task, TaskId};

use super::budget::TaskBudget;
use super::state::{OrderKey, StoreData, TaskEntry};
use crate::metrics::{self, MetricsHandle};
use crate::store::{
    ArtifactDelta, DEFAULT_IDEMPOTENCY_PENDING_LEASE, IdempotencyClaim, IdempotencyHolder,
    TaskStoreConfig,
};

/// Power of two so shard lookup uses a single bitmask.
/// Number of synchronous lock shards for task records and secondary indexes.
pub(super) const STORE_SHARDS: usize = 16;

/// Number of synchronous lock shards for the decoupled idempotency-key index.
pub(super) const IDEMPOTENCY_SHARDS: usize = 16;

/// In-memory [`TaskStore`] backed by sharded, pre-allocated [`HashMap`]s with
/// secondary indexes guarded by synchronous [`std::sync::RwLock`]s (never held
/// across `.await`).
///
/// Suitable for testing and single-process deployments. Data is lost when the
/// process exits.
///
/// Each shard pre-allocates its share of `max_capacity` (default 10,000) to
/// prevent latency spikes from table resizing under load.
///
/// ## Indexing strategy
///
/// | Index | Structure | Purpose |
/// |---|---|---|
/// | Primary | Sharded `HashMap<TaskId, TaskEntry>` | O(1) concurrent get/save |
/// | Order | Per-shard `BTreeMap<(i64, u64), TaskId>` | O(log n + page\_size) update-order pagination |
/// | Context | Per-shard `HashMap<String, BTreeMap<(i64, u64), TaskId>>` | O(log m + page\_size) filtered list |
/// | Idempotency | Sharded `HashMap<String, IndexedKey>` | O(1) decoupled idempotency claims |
///
/// # Eviction behavior
///
/// Eviction runs every N writes (configurable via
/// [`TaskStoreConfig::eviction_interval`]) and whenever the store exceeds
/// `max_capacity`. If the system goes idle (no `save()` calls), completed
/// tasks persist in memory past their TTL.
///
/// **Operators should call [`run_eviction()`](Self::run_eviction) periodically**
/// (e.g. every 60 seconds via `tokio::time::interval`) to ensure timely
/// cleanup of terminal tasks during idle periods.
#[derive(Debug)]
pub(crate) struct PartitionStore {
    pub(super) shard_seed: u64,
    pub(super) shards: Box<[RwLock<StoreData>; STORE_SHARDS]>,
    pub(super) idempotency: Box<[RwLock<HashMap<String, IndexedKey>>; IDEMPOTENCY_SHARDS]>,
    pub(super) idempotency_count: AtomicUsize,
    pub(super) next_seq: AtomicU64,
    pub(super) total_tasks: AtomicUsize,
    /// Number of stored tasks whose state is NOT interrupted (working or
    /// terminal). Lets the hot save path answer `refuses_for_parked_tasks` in
    /// O(1) without scanning shards whenever any non-parked task exists.
    pub(super) non_parked_tasks: AtomicUsize,
    pub(super) budget: Option<Arc<TaskBudget>>,
    pub(super) live_evictions: AtomicU64,
    pub(super) parked_evictions: AtomicU64,
    pub(super) config: TaskStoreConfig,
    /// Where an event this store did not record is reported. See
    /// [`with_metrics`](InMemoryTaskStore::with_metrics).
    pub(super) metrics: MetricsHandle,
    /// Counter for amortized eviction (only run every `EVICTION_INTERVAL` writes).
    pub(super) write_count: AtomicU64,
    /// Prevents multiple concurrent eviction sweeps.
    pub(super) eviction_in_progress: AtomicBool,
    /// What attached streams still owe from each task's log; see
    /// [`log_bound`].
    pub(crate) holds: crate::store::EventHolds,
    /// Pending lease duration for uncommitted idempotency claims.
    pub(super) pending_lease: std::time::Duration,
}

impl Default for PartitionStore {
    fn default() -> Self {
        Self::new()
    }
}

/// Default pre-allocation capacity when no `max_capacity` is configured.
const DEFAULT_INITIAL_CAPACITY: usize = 256;

/// The refusal of a new task when the shared budget has no slot and this
/// store holds no finished task to make room with: temporary, so HTTP `503`
/// and gRPC `UNAVAILABLE`.
pub(super) fn budget_exhausted() -> a2a_protocol_types::error::A2aError {
    a2a_protocol_types::error::A2aError::unavailable(
        "task store full: the total task cap across tenants is reached",
    )
}

/// The refusal of a new task when the store is at `max_capacity` and every task
/// in it is parked waiting for input or authorization, which capacity eviction
/// never removes: temporary, so HTTP `503` and gRPC `UNAVAILABLE`.
pub(super) fn full_of_parked_tasks() -> a2a_protocol_types::error::A2aError {
    a2a_protocol_types::error::A2aError::unavailable(
        "task store full: every task is waiting for input or authorization and none may be evicted",
    )
}

/// The refusal of a new idempotency key when the index is at
/// [`TaskStoreConfig::max_idempotency_keys`] after expiring what it could:
/// temporary, so HTTP `503` and gRPC `RESOURCE_EXHAUSTED` (the send path
/// answers it as overloaded), and nothing runs.
pub(super) fn idempotency_index_full() -> a2a_protocol_types::error::A2aError {
    a2a_protocol_types::error::A2aError::unavailable(
        "idempotency index full: no new idempotency key can be accepted until held keys expire",
    )
}

/// Current wall-clock time in Unix milliseconds — the order-key fallback for
/// tasks whose status carries no parseable timestamp.
#[allow(clippy::cast_possible_truncation)]
pub(super) fn now_unix_millis() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

/// Encodes an [`OrderKey`] as the opaque `millis:seq` page token.
pub(super) fn encode_order_key((millis, seq): OrderKey) -> String {
    format!("{millis}:{seq}")
}

/// Decodes a `millis:seq` page token; `None` for malformed tokens.
pub fn decode_order_key(token: &str) -> Option<OrderKey> {
    let (millis, seq) = token.split_once(':')?;
    Some((millis.parse().ok()?, seq.parse().ok()?))
}

/// Whether an append landing on an occupied position is a replay of the event
/// already there.
///
/// Compared through the serialized form because [`StreamResponse`] implements
/// no `PartialEq` — the protocol types are wire shapes, and equality on them
/// is not a question the protocol asks anywhere else. The serialization is the
/// log's own round-trip form, so two events the store would record identically
/// compare equal, and anything it would record differently does not.
///
/// A serialization failure answers `false`: the caller then reports a
/// conflict, which is the safe direction — an event wrongly reported as lost
/// costs an alert, one wrongly reported as a replay costs the record.
pub(super) fn is_same_event(stored: &StreamResponse, incoming: &StreamResponse) -> bool {
    match (serde_json::to_vec(stored), serde_json::to_vec(incoming)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

impl PartitionStore {
    /// Reports an event this store did not record.
    ///
    /// Both callers return `Ok(())` — see
    /// [`event_append_error`](crate::metrics::event_append_error) for why
    /// neither can be an error — so this callback and the log line beside it
    /// are the only report that the log is short of an event the agent
    /// emitted. The metric is always compiled; `trace_warn!` is not, because
    /// `tracing` is not a default feature of this crate.
    // `_task_id` and `_seq` because `trace_warn!` compiles to nothing without
    // the `tracing` feature, and the metric callback takes neither: both are
    // unbounded values, and `on_persistence_error` is documented as carrying
    // only low-cardinality discriminants.
    pub(super) fn report_dropped_append(
        &self,
        _task_id: &TaskId,
        _seq: u64,
        error_kind: &'static str,
    ) {
        trace_warn!(
            task_id = %_task_id,
            seq = _seq,
            reason = error_kind,
            "in-memory event log: append recorded nothing; the history skips this position"
        );
        self.metrics
            .on_persistence_error(metrics::persistence_operation::EVENT_APPEND, error_kind);
    }

    fn build_sharded(
        config: TaskStoreConfig,
        per_shard_capacity: usize,
        budget: Option<Arc<TaskBudget>>,
    ) -> Self {
        let shards = Box::new(std::array::from_fn(|_| {
            let mut data = StoreData::with_capacity(per_shard_capacity);
            data.budget.clone_from(&budget);
            RwLock::new(data)
        }));
        let idempotency = Box::new(std::array::from_fn(|_| RwLock::new(HashMap::new())));
        // Seed a fast keyed shard mixer once per store instance from OS entropy
        // via `RandomState` so shard routing is both DoS-resistant and ~2 ns.
        let shard_seed = RandomState::new().hash_one(0x9E37_79B9_7F4A_7C15_u64);
        Self {
            shard_seed,
            shards,
            idempotency,
            idempotency_count: AtomicUsize::new(0),
            next_seq: AtomicU64::new(0),
            total_tasks: AtomicUsize::new(0),
            non_parked_tasks: AtomicUsize::new(0),
            budget,
            live_evictions: AtomicU64::new(0),
            parked_evictions: AtomicU64::new(0),
            config,
            metrics: MetricsHandle::default(),
            write_count: AtomicU64::new(0),
            eviction_in_progress: AtomicBool::new(false),
            holds: crate::store::EventHolds::new(),
            pending_lease: DEFAULT_IDEMPOTENCY_PENDING_LEASE,
        }
    }

    #[inline]
    fn fast_shard_hash(&self, key: &str) -> usize {
        // Keyed 64-bit FNV-1a + finalizer avalanche (per-instance random seed).
        let mut h = self.shard_seed ^ 0xcbf2_9ce4_8422_2325_u64;
        for &b in key.as_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3_u64);
        }
        h ^= h >> 33;
        #[allow(clippy::cast_possible_truncation)]
        {
            h as usize
        }
    }

    #[inline]
    pub(super) fn shard_index(&self, id: &TaskId) -> usize {
        self.fast_shard_hash(&id.0) & (STORE_SHARDS - 1)
    }

    #[inline]
    pub(super) fn shard_for(&self, id: &TaskId) -> &RwLock<StoreData> {
        &self.shards[self.shard_index(id)]
    }

    #[inline]
    pub(super) fn idempotency_shard_for(&self, key: &str) -> &RwLock<HashMap<String, IndexedKey>> {
        &self.idempotency[self.fast_shard_hash(key) & (IDEMPOTENCY_SHARDS - 1)]
    }

    #[inline]
    pub(super) fn note_state_transition(&self, old_non_parked: bool, new_non_parked: bool) {
        match (old_non_parked, new_non_parked) {
            (false, true) => {
                self.non_parked_tasks.fetch_add(1, Ordering::AcqRel);
            }
            (true, false) => {
                self.non_parked_tasks.fetch_sub(1, Ordering::AcqRel);
            }
            _ => {}
        }
    }

    pub(super) fn insert_in_shard(
        &self,
        shard: &mut StoreData,
        task_id: TaskId,
        task: Task,
        now: Instant,
    ) {
        let new_non_parked = !task.status.state.is_interrupted();
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        match shard.upsert_with_seq(task_id, task, now, seq) {
            None => {
                self.total_tasks.fetch_add(1, Ordering::AcqRel);
                if new_non_parked {
                    self.non_parked_tasks.fetch_add(1, Ordering::AcqRel);
                }
            }
            Some(old) => self.note_state_transition(old, new_non_parked),
        }
    }

    pub(super) fn remove_in_shard(&self, shard: &mut StoreData, id: &TaskId) -> Option<TaskEntry> {
        let entry = shard.remove(id)?;
        self.total_tasks.fetch_sub(1, Ordering::AcqRel);
        if !entry.task.status.state.is_interrupted() {
            self.non_parked_tasks.fetch_sub(1, Ordering::AcqRel);
        }
        Some(entry)
    }

    /// Checks whether inserting a new `id` must be refused because the store
    /// is at `max_capacity` and every task across all shards is parked and
    /// un-expired. O(1) fast path whenever below capacity or any non-parked
    /// task exists.
    pub(super) fn refuses_new_for_parked_tasks(&self, parked_cutoff: Option<Instant>) -> bool {
        let Some(max) = self.config.max_capacity else {
            return false;
        };
        let total = self.total_tasks.load(Ordering::Acquire);
        if total < max || total == 0 || self.non_parked_tasks.load(Ordering::Acquire) > 0 {
            return false;
        }
        let mut saw_any = false;
        for shard_lock in self.shards.as_ref() {
            let shard = shard_lock.read().unwrap_or_else(PoisonError::into_inner);
            for entry in shard.entries.values() {
                saw_any = true;
                if !entry.task.status.state.is_interrupted() || entry.expired_parked(parked_cutoff)
                {
                    return false;
                }
            }
        }
        saw_any && self.total_tasks.load(Ordering::Acquire) >= max
    }

    /// Evicts one finished or expired-parked task from across the shards to
    /// free a slot in the shared tenant [`TaskBudget`]. Must be called with no
    /// shard lock held.
    pub(super) fn evict_one_finished_for_budget(&self, cutoff: Option<Instant>) -> bool {
        let mut oldest: Option<(OrderKey, usize, TaskId)> = None;
        for (shard_idx, shard_lock) in self.shards.iter().enumerate() {
            let shard = shard_lock.read().unwrap_or_else(PoisonError::into_inner);
            if let Some((&order_key, id)) = shard.order_index.iter().find(|(_, candidate)| {
                shard
                    .entries
                    .get(*candidate)
                    .is_some_and(|e| e.task.status.state.is_terminal() || e.expired_parked(cutoff))
            }) && oldest
                .as_ref()
                .is_none_or(|(best_k, _, _)| order_key < *best_k)
            {
                oldest = Some((order_key, shard_idx, id.clone()));
            }
        }
        let Some((_, victim_shard, victim_id)) = oldest else {
            return false;
        };
        let mut shard = self.shards[victim_shard]
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let still_evictable = shard
            .entries
            .get(&victim_id)
            .is_some_and(|e| e.task.status.state.is_terminal() || e.expired_parked(cutoff));
        if !still_evictable {
            return false;
        }
        if let Some(entry) = self.remove_in_shard(&mut shard, &victim_id) {
            if entry.expired_parked(cutoff) {
                self.parked_evictions.fetch_add(1, Ordering::Relaxed);
            }
            true
        } else {
            false
        }
    }

    /// Creates a new empty in-memory task store with default configuration.
    ///
    /// Default: max 10,000 tasks, 1-hour TTL for terminal tasks.
    /// Each shard is pre-allocated with its share of `max_capacity`
    /// to prevent resize-induced latency spikes during operation.
    #[must_use]
    pub fn new() -> Self {
        let config = TaskStoreConfig::default();
        let capacity = config.max_capacity.unwrap_or(DEFAULT_INITIAL_CAPACITY);
        Self::build_sharded(config, capacity.div_ceil(STORE_SHARDS), None)
    }

    /// Creates a new in-memory task store with custom configuration.
    ///
    /// Each shard is pre-allocated with its share of `config.max_capacity`
    /// (or a sensible default if `None`) to prevent resize-induced latency spikes.
    #[must_use]
    pub fn with_config(config: TaskStoreConfig) -> Self {
        let capacity = config.max_capacity.unwrap_or(DEFAULT_INITIAL_CAPACITY);
        Self::build_sharded(config, capacity.div_ceil(STORE_SHARDS), None)
    }

    /// Sets how long an uncommitted (`Pending`) idempotency key claim is held
    /// before a retry may reclaim it after a crash between claim and initial
    /// task save. Defaults to [`DEFAULT_IDEMPOTENCY_PENDING_LEASE`].
    #[must_use]
    pub const fn with_idempotency_pending_lease(mut self, lease: std::time::Duration) -> Self {
        self.pending_lease = lease;
        self
    }

    /// One partition of a tenant-aware store: `config`, counted against
    /// `budget` when there is one, without pre-allocating `max_capacity`
    /// upfront so transient or junk tenant ids do not reserve memory before
    /// storing tasks.
    pub(crate) fn partition(config: TaskStoreConfig, budget: Option<Arc<TaskBudget>>) -> Self {
        Self::build_sharded(config, 0, budget)
    }

    /// How many tasks the primary maps have room for without growing.
    #[cfg(test)]
    #[allow(clippy::unused_async, clippy::unused_async_trait_impl)]
    pub(crate) async fn reserved_capacity(&self) -> usize {
        self.shards
            .iter()
            .map(|s| {
                s.read()
                    .unwrap_or_else(PoisonError::into_inner)
                    .entries
                    .capacity()
            })
            .sum()
    }

    /// Sets where this store reports an event it could not record.
    ///
    /// Defaults to [`NoopMetrics`](crate::metrics::NoopMetrics). Two appends
    /// leave the log short of an event the agent emitted and still return
    /// `Ok(())`: one for a task this store no longer holds, and one landing on
    /// a position another writer already took. Neither can be an error — see
    /// [`event_append_error`](crate::metrics::event_append_error) — so this is
    /// how they become visible.
    #[must_use]
    pub fn with_metrics(mut self, metrics: MetricsHandle) -> Self {
        self.metrics = metrics;
        self
    }

    /// How many idempotency keys this store currently holds.
    ///
    /// Not covered by [`count`](TaskStore::count), which counts *tasks*. The
    /// two diverge on purpose: a key deliberately outlives the task it names,
    /// because dropping it would let a delayed retry of the same send execute
    /// a second time — see `StoreData::idempotency_index`. Anything deciding
    /// that a store is finished with therefore has to ask about both.
    #[allow(clippy::unused_async, clippy::unused_async_trait_impl)]
    pub async fn idempotency_key_count(&self) -> usize {
        self.idempotency_count.load(Ordering::Acquire)
    }

    /// Whether this store can be discarded without losing anything.
    ///
    /// `true` only when it holds no tasks **and** no idempotency keys. A
    /// caller that reclaims empty stores — a tenant partition map, say — must
    /// ask this rather than `count() == 0`: an emptied store can still be
    /// holding the keys that stop a retry executing twice, and discarding it
    /// reopens exactly the double execution the keys exist to prevent.
    #[allow(clippy::unused_async, clippy::unused_async_trait_impl)]
    pub async fn is_prunable(&self) -> bool {
        self.total_tasks.load(Ordering::Acquire) == 0
            && self.idempotency_count.load(Ordering::Acquire) == 0
    }
}

/// Mutates `stored` so it matches `incoming`, copying only what the delta says
/// changed. Returns `false` if the delta does not fit `stored`, in which case
/// `stored` is left untouched and the caller must fall back to a full replace.
///
/// Every field outside the artifact vector is cloned unconditionally: they are
/// small and fixed-size, so there is nothing to gain by being clever, and
/// cloning them keeps the postcondition — `stored` equals `incoming` — easy to
/// see rather than easy to get subtly wrong.
pub(super) fn apply_delta(stored: &mut Task, incoming: &Task, delta: ArtifactDelta) -> bool {
    let (Some(stored_artifacts), Some(incoming_artifacts)) =
        (stored.artifacts.as_mut(), incoming.artifacts.as_ref())
    else {
        return false;
    };

    match delta {
        ArtifactDelta::AppendedParts { index, count } => {
            let (Some(stored_artifact), Some(incoming_artifact)) = (
                stored_artifacts.get_mut(index),
                incoming_artifacts.get(index),
            ) else {
                return false;
            };
            // Same artifact, and the appended tail is actually present.
            //
            // The length check is stated once, as an equation rather than as an
            // equation plus a bound: if `stored + count == incoming` holds then
            // `incoming >= count` follows, so a separate `incoming < count`
            // clause could never be the one to reject. It was there, and
            // mutation testing flagged it — every mutant of it survived,
            // because a redundant condition has no observable behaviour to
            // change. Removing it is the fix; a guard nothing can falsify is
            // not a guard.
            if stored_artifact.id != incoming_artifact.id
                || stored_artifact.parts.len() + count != incoming_artifact.parts.len()
            {
                return false;
            }
            let tail = &incoming_artifact.parts[incoming_artifact.parts.len() - count..];
            stored_artifact.parts.extend_from_slice(tail);
            // Appends may merge metadata into the artifact as well.
            stored_artifact
                .metadata
                .clone_from(&incoming_artifact.metadata);
            stored_artifact.start_generation = incoming_artifact.start_generation;
            stored_artifact.end_generation = incoming_artifact.end_generation;
            stored_artifact.role = incoming_artifact.role;
            stored_artifact
                .updated_at
                .clone_from(&incoming_artifact.updated_at);
        }
        ArtifactDelta::Pushed { index } => {
            // The push must land exactly at the end of what is stored.
            if index != stored_artifacts.len() || incoming_artifacts.len() != index + 1 {
                return false;
            }
            let Some(pushed) = incoming_artifacts.get(index) else {
                return false;
            };
            stored_artifacts.push(pushed.clone());
        }
    }

    stored.status.clone_from(&incoming.status);
    stored.metadata.clone_from(&incoming.metadata);
    stored.generation = incoming.generation;
    stored.updated_at.clone_from(&incoming.updated_at);
    true
}

/// A held key: the message and task it was claimed for, when, what the send
/// asked for (`None` through `claim_idempotency_key`), and the pending lease
/// deadline (`None` once committed).
pub(super) type IndexedKey = (
    MessageId,
    TaskId,
    Instant,
    Option<crate::store::RequestFingerprint>,
    Option<Instant>,
);

impl PartitionStore {
    pub(super) fn try_reserve_idempotency_slot(&self) -> bool {
        let Some(max) = self.config.max_idempotency_keys else {
            self.idempotency_count.fetch_add(1, Ordering::AcqRel);
            return true;
        };
        let mut cur = self.idempotency_count.load(Ordering::Acquire);
        loop {
            if cur >= max {
                return false;
            }
            match self.idempotency_count.compare_exchange_weak(
                cur,
                cur + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(actual) => cur = actual,
            }
        }
    }

    pub(super) fn expire_idempotency_in_map(
        map: &mut HashMap<String, IndexedKey>,
        ttl: Option<std::time::Duration>,
        now: Instant,
    ) -> usize {
        let before = map.len();
        map.retain(|_, (_, _, claimed_at, _, pending_until)| {
            pending_until.is_none_or(|until| now < until)
                && ttl.is_none_or(|t| now.duration_since(*claimed_at) < t)
        });
        before - map.len()
    }

    /// The claim behind both of the trait's claims.
    pub(super) fn claim_key(
        &self,
        key: &str,
        message_id: &MessageId,
        task_id: &TaskId,
        fingerprint: Option<&crate::store::RequestFingerprint>,
    ) -> A2aResult<IdempotencyClaim> {
        let now = Instant::now();
        let shard_lock = self.idempotency_shard_for(key);
        let value = (
            message_id.clone(),
            task_id.clone(),
            now,
            fingerprint.copied(),
            Some(crate::deadline::std_after(now, self.pending_lease)),
        );

        {
            let mut shard = shard_lock.write().unwrap_or_else(PoisonError::into_inner);
            if let Some((held_by, held_task, _, held, pending_until)) = shard.get(key) {
                if pending_until.is_none_or(|until| now < until) {
                    let holder = IdempotencyHolder::new(held_by.clone(), held_task.clone())
                        .with_fingerprint(*held)
                        .with_pending(pending_until.is_some());
                    return Ok(holder.answer(message_id, fingerprint));
                }
                shard.remove(key);
                self.idempotency_count.fetch_sub(1, Ordering::AcqRel);
            }
            if self.try_reserve_idempotency_slot() {
                shard.insert(key.to_owned(), value);
                return Ok(IdempotencyClaim::Claimed);
            }
            // Try expiring stale/pending keys in this shard before sweeping others.
            let removed =
                Self::expire_idempotency_in_map(&mut shard, self.config.idempotency_key_ttl, now);
            if removed > 0 {
                self.idempotency_count.fetch_sub(removed, Ordering::AcqRel);
                if self.try_reserve_idempotency_slot() {
                    shard.insert(key.to_owned(), value);
                    return Ok(IdempotencyClaim::Claimed);
                }
            }
        }

        // Sweep expired pending/TTL keys across all shards (one lock at a time).
        let mut reclaimed = 0;
        for s_lock in self.idempotency.as_ref() {
            let mut s = s_lock.write().unwrap_or_else(PoisonError::into_inner);
            let r = Self::expire_idempotency_in_map(&mut s, self.config.idempotency_key_ttl, now);
            drop(s);
            if r > 0 {
                self.idempotency_count.fetch_sub(r, Ordering::AcqRel);
                reclaimed += r;
            }
        }
        if reclaimed == 0 {
            return Err(idempotency_index_full());
        }

        let mut shard = shard_lock.write().unwrap_or_else(PoisonError::into_inner);
        if let Some((held_by, held_task, _, held, pending_until)) = shard.get(key) {
            if pending_until.is_none_or(|until| now < until) {
                let holder = IdempotencyHolder::new(held_by.clone(), held_task.clone())
                    .with_fingerprint(*held)
                    .with_pending(pending_until.is_some());
                return Ok(holder.answer(message_id, fingerprint));
            }
            shard.remove(key);
            self.idempotency_count.fetch_sub(1, Ordering::AcqRel);
        }
        if !self.try_reserve_idempotency_slot() {
            return Err(idempotency_index_full());
        }
        shard.insert(key.to_owned(), value);
        Ok(IdempotencyClaim::Claimed)
    }
}
