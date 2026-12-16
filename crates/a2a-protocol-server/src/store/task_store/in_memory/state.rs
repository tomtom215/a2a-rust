// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Per-shard in-memory task state ([`StoreData`], [`TaskEntry`]) and index
//! key types ([`OrderKey`], [`ExpiryKey`]).

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::Instant;

use a2a_protocol_types::message::Message;
use a2a_protocol_types::task::{Task, TaskId, TaskStatus};

use super::budget::TaskBudget;
#[cfg(test)]
use super::partition::IndexedKey;
use super::partition::now_unix_millis;
use crate::store::terminal::{TerminalStateConflict, refuses_write};
use crate::store::{AppliedPosition, RecordedEvent};

/// Sort key for the update-order indexes: `(status timestamp in Unix millis,
/// monotonic write sequence)`.
///
/// The first component implements the spec-required "sorted by status
/// timestamp descending" ordering of `list()` (§3.1.4); the second breaks
/// ties deterministically (same-millisecond updates) and keeps every key
/// unique, which also makes the pair a collision-free pagination cursor.
/// Tasks whose status carries no parseable timestamp fall back to the write
/// wall-clock, preserving "most recently written first" for them.
pub(super) type OrderKey = (i64, u64);

/// `expiry_index` key: when the entry was last written, then the entry's
/// `OrderKey` sequence. The sequence is unique per entry, so two entries
/// written in the same clock tick still get distinct keys.
pub(super) type ExpiryKey = (Instant, u64);

/// Entry in the in-memory task store, tracking creation time for TTL eviction.
#[derive(Debug, Clone)]
pub(super) struct TaskEntry {
    /// The stored task.
    pub(super) task: Task,
    /// When this entry was last written (for TTL-based eviction).
    pub(super) last_updated: Instant,
    /// This entry's position in the update-order indexes.
    pub(super) order_key: OrderKey,
    /// Immutable creation-order key for A2A v1.1 `ListTasks` pagination.
    pub(super) created_key: OrderKey,
    /// The task's event log, ordered by `seq`.
    ///
    /// Held on the entry rather than in a map of its own so it shares the
    /// entry's lifetime exactly: eviction and `delete` both go through
    /// [`StoreData::remove`], and a log outliving its task would be a leak
    /// keyed by a client-reachable id.
    ///
    /// A `VecDeque` and not a `Vec` because
    /// [`TaskStoreConfig::max_events_per_task`] drops from the *front*: at the
    /// shipped bound a `Vec::remove(0)` would memmove 511 `RecordedEvent`s on
    /// every append past the bound, turning a memory fix into a throughput
    /// one. Both ends are O(1) here, and the middle is never touched — an
    /// append out of order is the rare path.
    pub(super) log: VecDeque<RecordedEvent>,
    /// The log position the stored task reflects
    /// ([`TaskStore::get_with_position`]): set by a write made inside
    /// [`AppliedPosition::scope`](crate::store::AppliedPosition), kept by
    /// any other.
    pub(super) applied: Option<u64>,
}

impl TaskEntry {
    /// Whether this task is parked (`input-required` or `auth-required`) and
    /// was last written at or before `cutoff`: a wait nobody has answered for
    /// as long as [`TaskStoreConfig::parked_task_ttl`] allows. `false` without
    /// a cutoff, which is how an unset TTL reads: nothing parked expires.
    pub(super) fn expired_parked(&self, cutoff: Option<Instant>) -> bool {
        cutoff.is_some_and(|cutoff| {
            self.task.status.state.is_interrupted() && self.last_updated <= cutoff
        })
    }
}

/// Internal data structure holding the primary store and secondary indexes.
///
/// All three collections are protected by a single `RwLock` to guarantee
/// consistency between the primary store and its indexes without the risk
/// of deadlocks from multiple independent locks.
#[derive(Debug)]
pub(super) struct StoreData {
    /// Primary storage: O(1) get/save by `TaskId`.
    pub(super) entries: HashMap<TaskId, TaskEntry>,
    /// Update-order index keyed by [`OrderKey`]: `(status millis, seq) → TaskId`.
    /// Iterated in reverse for the spec-required "sorted by status timestamp
    /// descending" ordering (§3.1.4), giving O(log n + page\_size) cursor
    /// pagination without an O(n log n) per-call sort. Because the key is
    /// unique, it is also a collision-free pagination cursor.
    pub(super) order_index: BTreeMap<OrderKey, TaskId>,
    /// Secondary index: `context_id` string → ([`OrderKey`] → `TaskId`), so a
    /// context-filtered `list()` is O(log m + page\_size) in that context's
    /// tasks *and* returns them in the same order.
    pub(super) context_index: HashMap<String, BTreeMap<OrderKey, TaskId>>,
    /// Immutable creation-order index for A2A v1.1 `ListTasks` pagination.
    pub(super) created_index: BTreeMap<OrderKey, TaskId>,
    /// Secondary creation-order index grouped by `context_id`.
    pub(super) created_context_index: HashMap<String, BTreeMap<OrderKey, TaskId>>,
    /// Write-order index keyed by [`ExpiryKey`]: `(last_updated, seq) → TaskId`.
    ///
    /// The TTL pass asks "which entries were last written at least `ttl`
    /// ago", which is a prefix of this map. Before it existed the pass
    /// answered by visiting every entry, under the write lock, every
    /// `eviction_interval` writes — a full scan of up to `max_capacity`
    /// entries that found nothing in the common case. Measured 2026-10-02 on
    /// the default store at 16 concurrent `SendMessage` callers: disabling
    /// that pass alone raised throughput from 4,269 to 5,881 requests/s.
    ///
    /// `order_index` cannot serve here: it is keyed by the *status*
    /// timestamp, which a caller sets and which need not follow write order.
    pub(super) expiry_index: BTreeMap<ExpiryKey, TaskId>,
    /// Next update-order sequence to assign (used by single-shard unit tests;
    /// sharded `InMemoryTaskStore` uses its atomic `next_seq`).
    #[cfg(test)]
    pub(super) next_seq: u64,
    /// Test-only idempotency map (sharded `InMemoryTaskStore` keeps keys in its
    /// decoupled `idempotency` shards).
    #[cfg(test)]
    pub(super) idempotency_index: HashMap<String, IndexedKey>,
    /// The budget this store's tasks count against beside its own
    /// `max_capacity`, when it is one partition of a tenant-aware store with
    /// a total cap. A slot is taken when a new task id is inserted and given
    /// back in [`remove`](Self::remove), which every eviction, expiry and
    /// delete goes through.
    pub(super) budget: Option<std::sync::Arc<TaskBudget>>,
    #[cfg(test)]
    pub(super) live_evictions: u64,
    #[cfg(test)]
    pub(super) parked_evictions: u64,
}

impl StoreData {
    /// Creates a new `StoreData` with pre-allocated capacity.
    pub(super) fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: HashMap::with_capacity(capacity),
            order_index: BTreeMap::new(),
            context_index: HashMap::new(),
            created_index: BTreeMap::new(),
            created_context_index: HashMap::new(),
            expiry_index: BTreeMap::new(),
            #[cfg(test)]
            next_seq: 0,
            #[cfg(test)]
            idempotency_index: HashMap::new(),
            budget: None,
            #[cfg(test)]
            live_evictions: 0,
            #[cfg(test)]
            parked_evictions: 0,
        }
    }

    /// Whether a write of `id` must be refused because the store is at
    /// `max_capacity` and holds nothing that eviction may remove: `id` is new,
    /// the store is full, and every task in it is parked waiting for input or
    /// authorization (audit D-18). A parked task is a person's pending
    /// decision, and capacity eviction does not remove one, unless it has sat
    /// parked since `cutoff` ([`TaskStoreConfig::parked_task_ttl`]).
    ///
    /// The scan stops at the first task that is not parked or has expired, so
    /// a store with almost any other task in it answers at once; it walks the
    /// whole store only in the state where it must refuse.
    #[cfg(test)]
    pub(super) fn refuses_for_parked_tasks(
        &self,
        id: &TaskId,
        max_capacity: Option<usize>,
        cutoff: Option<Instant>,
    ) -> bool {
        max_capacity.is_some_and(|max| self.len() >= max)
            && !self.entries.is_empty()
            && !self.entries.contains_key(id)
            && self.entries.values().all(|entry| {
                entry.task.status.state.is_interrupted() && !entry.expired_parked(cutoff)
            })
    }

    /// Whether a write of `id` may go ahead under the shared budget: always
    /// for a task already held, and for a new one when a slot is free or can
    /// be freed by evicting this store's own oldest terminal task, or its
    /// oldest task parked since `cutoff` ([`TaskStoreConfig::parked_task_ttl`]).
    /// Another partition's tasks are never evicted for it, and a running task
    /// never is.
    #[cfg(test)]
    pub(super) fn admit(&mut self, id: &TaskId, cutoff: Option<Instant>) -> bool {
        let Some(budget) = self.budget.clone() else {
            return true;
        };
        if self.entries.contains_key(id) || budget.reserve() {
            return true;
        }
        let oldest_finished = self
            .order_index
            .values()
            .find(|candidate| {
                self.entries
                    .get(*candidate)
                    .is_some_and(|e| e.task.status.state.is_terminal() || e.expired_parked(cutoff))
            })
            .cloned();
        oldest_finished.is_some_and(|victim| {
            if let Some(entry) = self.remove(&victim)
                && entry.expired_parked(cutoff)
            {
                self.parked_evictions += 1;
            }
            budget.reserve()
        })
    }

    /// The refusal a write of `task` would meet, if the stored copy is
    /// terminal and `task` carries another state.
    ///
    /// Called under the same write lock as the write it guards, which is what
    /// makes the check and the write one atomic step — see
    /// [`crate::store::terminal`].
    pub(super) fn refusal(&self, task: &Task) -> Option<TerminalStateConflict> {
        let stored = self.entries.get(&task.id)?.task.status.state;
        refuses_write(stored, task.status.state)
            .then(|| TerminalStateConflict::new(task.id.clone(), stored, task.status.state))
    }

    /// Returns the number of entries in the store.
    #[cfg(test)]
    #[inline]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    /// Inserts or updates a task, positioning it in the order indexes by its
    /// status timestamp (with a fresh tie-breaking sequence) and maintaining
    /// every index.
    ///
    /// The order position is derived from `task.status.timestamp` (§3.1.4:
    /// list results are sorted by status timestamp descending), so a re-save
    /// that does not change the status — e.g. appending an artifact — keeps
    /// the task's list position instead of spuriously bumping it to the
    /// front. Tasks without a parseable status timestamp are positioned at
    /// the write wall-clock. The old index entries are removed and new ones
    /// inserted, keeping `order_index`/`context_index` in sync.
    #[cfg(test)]
    pub(super) fn insert(&mut self, task_id: TaskId, task: Task, last_updated: Instant) {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.insert_with_seq(task_id, task, last_updated, seq);
    }

    /// Like [`insert`](Self::insert), using a caller-supplied global monotonic
    /// sequence number so `OrderKey` and `ExpiryKey` remain globally unique
    /// and totally ordered across shards.
    ///
    /// Performs a single primary map lookup on updates (mutating the existing
    /// entry in place without extra hash lookups or context-key allocations
    /// when `context_id` is unchanged) and returns `Some(old_was_non_parked)`
    /// for updates or `None` for new inserts.
    pub(super) fn upsert_with_seq(
        &mut self,
        task_id: TaskId,
        mut task: Task,
        last_updated: Instant,
        seq: u64,
    ) -> Option<bool> {
        let millis = task
            .updated_at
            .as_deref()
            .or(task.status.timestamp.as_deref())
            .and_then(a2a_protocol_types::parse_iso8601_to_unix_millis)
            .unwrap_or_else(now_unix_millis);
        let key: OrderKey = (millis, seq);

        if let Some(old) = self.entries.get_mut(&task_id) {
            let old_non_parked = !old.task.status.state.is_interrupted();
            let old_key = old.order_key;
            let created_key = old.created_key;
            // `created_at` is strictly immutable once set.
            if let Some(ref existing_created) = old.task.created_at {
                task.created_at = Some(existing_created.clone());
            }
            self.expiry_index.remove(&(old.last_updated, old_key.1));
            self.order_index.remove(&old_key);

            if old.task.context_id.0 == task.context_id.0 {
                if let Some(map) = self.context_index.get_mut(&old.task.context_id.0) {
                    map.remove(&old_key);
                    map.insert(key, task_id.clone());
                } else {
                    self.context_index
                        .entry(task.context_id.0.clone())
                        .or_default()
                        .insert(key, task_id.clone());
                }
            } else {
                if let Some(map) = self.context_index.get_mut(&old.task.context_id.0) {
                    map.remove(&old_key);
                    if map.is_empty() {
                        self.context_index.remove(&old.task.context_id.0);
                    }
                }
                self.context_index
                    .entry(task.context_id.0.clone())
                    .or_default()
                    .insert(key, task_id.clone());
                if let Some(map) = self.created_context_index.get_mut(&old.task.context_id.0) {
                    map.remove(&created_key);
                    if map.is_empty() {
                        self.created_context_index.remove(&old.task.context_id.0);
                    }
                }
                self.created_context_index
                    .entry(task.context_id.0.clone())
                    .or_default()
                    .insert(created_key, task_id.clone());
            }

            self.expiry_index
                .insert((last_updated, seq), task_id.clone());
            self.order_index.insert(key, task_id);

            old.task = task;
            old.last_updated = last_updated;
            old.order_key = key;
            old.applied = AppliedPosition::current().or(old.applied);
            return Some(old_non_parked);
        }

        // Fresh insert.
        let created_millis = task
            .created_at
            .as_deref()
            .and_then(a2a_protocol_types::parse_iso8601_to_unix_millis)
            .unwrap_or(millis);
        let created_key: OrderKey = (created_millis, seq);
        let applied = AppliedPosition::current();
        self.expiry_index
            .insert((last_updated, seq), task_id.clone());
        self.order_index.insert(key, task_id.clone());
        self.context_index
            .entry(task.context_id.0.clone())
            .or_default()
            .insert(key, task_id.clone());
        self.created_index.insert(created_key, task_id.clone());
        self.created_context_index
            .entry(task.context_id.0.clone())
            .or_default()
            .insert(created_key, task_id.clone());

        self.entries.insert(
            task_id,
            TaskEntry {
                task,
                last_updated,
                order_key: key,
                created_key,
                log: VecDeque::new(),
                applied,
            },
        );
        None
    }

    #[cfg(test)]
    pub(super) fn insert_with_seq(
        &mut self,
        task_id: TaskId,
        task: Task,
        last_updated: Instant,
        seq: u64,
    ) {
        self.upsert_with_seq(task_id, task, last_updated, seq);
    }

    #[cfg(test)]
    pub(super) fn update_status(
        &mut self,
        task_id: &TaskId,
        status: TaskStatus,
        last_updated: Instant,
    ) -> bool {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.update_status_with_seq(task_id, status, last_updated, seq)
    }

    /// Replaces a stored task's status in place, re-keying the indexes.
    ///
    /// [`StoreData::insert`] is the general path and takes the whole task to
    /// do it; a status change needs none of the rest. The order key is derived
    /// from the status timestamp (§3.1.4), so the record still has to move
    /// between keys — but its history, artifacts and log stay exactly where
    /// they are rather than being rebuilt around a new clone.
    ///
    /// Returns `false` when there is no such task, which is the caller's
    /// signal to fall back to a full save rather than drop the transition.
    pub(super) fn update_status_with_seq(
        &mut self,
        task_id: &TaskId,
        status: TaskStatus,
        last_updated: Instant,
        seq: u64,
    ) -> bool {
        let Some(entry) = self.entries.get(task_id) else {
            return false;
        };
        let old_key = entry.order_key;
        let old_expiry: ExpiryKey = (entry.last_updated, old_key.1);
        let ctx = entry.task.context_id.0.clone();

        // Same key derivation as `insert`, including the sequence bump, so a
        // delta and a save order identically against each other.
        let millis = status
            .timestamp
            .as_deref()
            .and_then(a2a_protocol_types::parse_iso8601_to_unix_millis)
            .unwrap_or_else(now_unix_millis);
        let key: OrderKey = (millis, seq);

        self.expiry_index.remove(&old_expiry);
        self.expiry_index
            .insert((last_updated, seq), task_id.clone());
        self.order_index.remove(&old_key);
        if let Some(map) = self.context_index.get_mut(&ctx) {
            map.remove(&old_key);
            if map.is_empty() {
                self.context_index.remove(&ctx);
            }
        }
        self.order_index.insert(key, task_id.clone());
        self.context_index
            .entry(ctx)
            .or_default()
            .insert(key, task_id.clone());

        if let Some(entry) = self.entries.get_mut(task_id) {
            entry.task.status = status;
            entry.order_key = key;
            entry.last_updated = last_updated;
            entry.applied = AppliedPosition::current().or(entry.applied);
        }
        true
    }

    /// Appends to the stored history in place and replaces the rest of the
    /// snapshot, returning `false` when there is no such record.
    ///
    /// The append is the point: the caller hands over only the new messages,
    /// so neither side copies the conversation. Everything else follows
    /// `save`'s contract — the other fields of `task` replace what is stored,
    /// including `artifacts` and `metadata`, so a caller that passes `None`
    /// clears them exactly as a full save would.
    /// Replaces a stored task's status (and v1.1 `generation`, `updated_at`,
    /// and last timeline entry delta) in place, re-keying the update-order
    /// indexes.
    pub(super) fn update_status_delta_with_seq(
        &mut self,
        task: &Task,
        last_updated: Instant,
        seq: u64,
    ) -> bool {
        let Some(entry) = self.entries.get(&task.id) else {
            return false;
        };
        // Compare-and-append for `timeline`: `EncryptedTaskStore` seals only the
        // newest timeline entry and shells earlier ones with placeholders, so we
        // MUST either append only the newest entry or return `false` to fall back
        // to a full `save`.
        let append_entry = match (entry.task.timeline.as_deref(), task.timeline.as_deref()) {
            (None, None) => None,
            (None, Some(incoming)) if incoming.len() == 1 => Some(incoming[0].clone()),
            (Some(stored), Some(incoming)) if stored.len() + 1 == incoming.len() => {
                incoming.last().cloned()
            }
            _ => return false,
        };
        if !self.update_status_with_seq(&task.id, task.status.clone(), last_updated, seq) {
            return false;
        }
        if let Some(entry) = self.entries.get_mut(&task.id) {
            entry.task.generation = task.generation;
            entry.task.updated_at.clone_from(&task.updated_at);
            if let Some(new_te) = append_entry {
                entry
                    .task
                    .timeline
                    .get_or_insert_with(Vec::new)
                    .push(new_te);
            }
        }
        true
    }

    pub(super) fn append_history_with_seq(
        &mut self,
        task: &Task,
        messages: &[Message],
        limit: crate::store::HistoryLimit,
        last_updated: Instant,
        seq: u64,
    ) -> bool {
        // Re-keys the indexes for the new status timestamp, which §3.1.4
        // orders by, and returns false for an absent record.
        if !self.update_status_with_seq(&task.id, task.status.clone(), last_updated, seq) {
            return false;
        }
        let Some(entry) = self.entries.get_mut(&task.id) else {
            return false;
        };
        let mut history = entry.task.history.take().unwrap_or_default();
        history.extend_from_slice(messages);
        limit.trim(&mut history);
        entry.task.history = Some(history);
        entry.task.context_id.clone_from(&task.context_id);
        entry.task.artifacts.clone_from(&task.artifacts);
        entry.task.metadata.clone_from(&task.metadata);
        entry.task.generation = task.generation;
        entry.task.timeline.clone_from(&task.timeline);
        entry.task.updated_at.clone_from(&task.updated_at);
        if entry.task.created_at.is_none() {
            entry.task.created_at.clone_from(&task.created_at);
        }
        true
    }

    /// Records a write to `task_id` at `now` that changes neither its status
    /// nor its list position, re-keying it in `expiry_index` only.
    ///
    /// Every assignment to `last_updated` has to go through here or through
    /// `insert` / `update_status`: an entry whose index key no longer matches
    /// its `last_updated` is invisible to the TTL pass or swept early.
    pub(super) fn touch(&mut self, task_id: &TaskId, now: Instant) {
        let Some(entry) = self.entries.get_mut(task_id) else {
            return;
        };
        let seq = entry.order_key.1;
        let old: ExpiryKey = (entry.last_updated, seq);
        entry.last_updated = now;
        self.expiry_index.remove(&old);
        self.expiry_index.insert((now, seq), task_id.clone());
    }

    /// Removes a task by ID, maintaining all indexes.
    pub(super) fn remove(&mut self, id: &TaskId) -> Option<TaskEntry> {
        if let Some(entry) = self.entries.remove(id) {
            if let Some(budget) = &self.budget {
                budget.release();
            }
            self.expiry_index
                .remove(&(entry.last_updated, entry.order_key.1));
            self.order_index.remove(&entry.order_key);
            self.created_index.remove(&entry.created_key);
            let ctx = &entry.task.context_id.0;
            if let Some(map) = self.context_index.get_mut(ctx) {
                map.remove(&entry.order_key);
                if map.is_empty() {
                    self.context_index.remove(ctx);
                }
            }
            if let Some(map) = self.created_context_index.get_mut(ctx) {
                map.remove(&entry.created_key);
                if map.is_empty() {
                    self.created_context_index.remove(ctx);
                }
            }
            Some(entry)
        } else {
            None
        }
    }
}
