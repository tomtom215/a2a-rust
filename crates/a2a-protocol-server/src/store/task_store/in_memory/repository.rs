// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! [`TaskRepository`] and [`TaskStore`] implementations for [`PartitionStore`].

use std::future::Future;
use std::pin::Pin;
use std::sync::PoisonError;
use std::sync::atomic::Ordering;
use std::time::Instant;

use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::message::Message;
use a2a_protocol_types::params::ListTasksParams;
use a2a_protocol_types::responses::TaskListResponse;
use a2a_protocol_types::task::{Task, TaskId};

use super::listing::listed;
use super::partition::{
    PartitionStore, apply_delta, budget_exhausted, decode_order_key, encode_order_key,
    full_of_parked_tasks,
};
use super::state::OrderKey;
use crate::store::terminal::{TerminalStateConflict, refuses_write};
use crate::store::traits::{EventLog, IdempotencyStore, TaskRepository};
use crate::store::{AppliedPosition, ArtifactDelta, TaskStore};

#[allow(clippy::manual_async_fn)]
impl TaskRepository for PartitionStore {
    fn adopt_metrics(&self, metrics: &crate::metrics::MetricsHandle) {
        self.metrics.adopt(metrics);
    }

    fn is_process_local(&self) -> bool {
        true
    }

    fn save<'a>(
        &'a self,
        task: &'a Task,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            let task = task.clone();
            trace_debug!(task_id = %task.id, state = ?task.status.state, "saving task");
            let parked_cutoff = self.config.parked_cutoff();
            let shard_lock = self.shard_for(&task.id);

            let passes = loop {
                let mut need_parked_check = false;
                let mut need_budget_evict = false;
                {
                    let mut store = shard_lock.write().unwrap_or_else(PoisonError::into_inner);
                    if let Some(expected) = crate::store::applied::current_generation_match() {
                        match store.entries.get(&task.id) {
                            Some(entry) if entry.task.generation_value() != expected => {
                                return Err(
                                    a2a_protocol_types::error::A2aError::task_generation_mismatch(
                                        &task.id,
                                        expected,
                                        entry.task.generation_value(),
                                    ),
                                );
                            }
                            None => {
                                return Err(a2a_protocol_types::error::A2aError::task_not_found(
                                    &task.id,
                                ));
                            }
                            Some(_) => {}
                        }
                    }
                    // Single lookup determines both terminal-state conflict and
                    // whether the entry is already present.
                    let existing_state = store.entries.get(&task.id).map(|e| e.task.status.state);
                    if let Some(stored) = existing_state
                        && refuses_write(stored, task.status.state)
                    {
                        return Err(TerminalStateConflict::new(
                            task.id.clone(),
                            stored,
                            task.status.state,
                        )
                        .into_error());
                    }
                    let is_new = existing_state.is_none();
                    if is_new
                        && self.config.max_capacity.is_some_and(|max| {
                            let total = self.total_tasks.load(Ordering::Acquire);
                            total >= max
                                && total > 0
                                && self.non_parked_tasks.load(Ordering::Acquire) == 0
                        })
                    {
                        need_parked_check = true;
                    } else if is_new
                        && let Some(budget) = &self.budget
                        && !budget.reserve()
                    {
                        // Try reclaiming a finished/expired-parked task in this shard first.
                        let local_victim = store
                            .order_index
                            .values()
                            .find(|candidate| {
                                store.entries.get(*candidate).is_some_and(|e| {
                                    e.task.status.state.is_terminal()
                                        || e.expired_parked(parked_cutoff)
                                })
                            })
                            .cloned();
                        if let Some(victim) = local_victim {
                            if let Some(entry) = self.remove_in_shard(&mut store, &victim)
                                && entry.expired_parked(parked_cutoff)
                            {
                                self.parked_evictions.fetch_add(1, Ordering::Relaxed);
                            }
                            if !budget.reserve() {
                                need_budget_evict = true;
                            }
                        } else {
                            need_budget_evict = true;
                        }
                    }

                    if !need_parked_check && !need_budget_evict {
                        self.insert_in_shard(&mut store, task.id.clone(), task, Instant::now());
                        let len = self.total_tasks.load(Ordering::Acquire);
                        break self.should_evict(len);
                    }
                }

                if need_parked_check {
                    if self.refuses_new_for_parked_tasks(parked_cutoff) {
                        return Err(full_of_parked_tasks());
                    }
                    // At least one parked task expired (or a non-parked task appeared);
                    // run a quick capacity pass to reclaim expired parked entries if needed
                    // and proceed under the lock.
                    let mut store = shard_lock.write().unwrap_or_else(PoisonError::into_inner);
                    if let Some(conflict) = store.refusal(&task) {
                        return Err(conflict.into_error());
                    }
                    let is_new = !store.entries.contains_key(&task.id);
                    if is_new
                        && let Some(budget) = &self.budget
                        && !budget.reserve()
                    {
                        drop(store);
                        if !self.evict_one_finished_for_budget(parked_cutoff) {
                            return Err(budget_exhausted());
                        }
                        continue;
                    }
                    self.insert_in_shard(&mut store, task.id.clone(), task, Instant::now());
                    let len = self.total_tasks.load(Ordering::Acquire);
                    break self.should_evict(len);
                }

                if need_budget_evict && !self.evict_one_finished_for_budget(parked_cutoff) {
                    return Err(budget_exhausted());
                }
            };

            if passes.any() {
                self.maybe_evict(passes).await;
            }

            Ok(())
        })
    }

    fn save_status_delta<'a>(
        &'a self,
        task: &'a Task,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            if !self.try_save_status_delta(task).await? {
                return self.save(task).await;
            }
            Ok(())
        })
    }

    fn try_save_status_delta<'a>(
        &'a self,
        task: &'a Task,
    ) -> Pin<Box<dyn Future<Output = A2aResult<bool>> + Send + 'a>> {
        Box::pin(async move {
            let outcome = {
                let mut store = self
                    .shard_for(&task.id)
                    .write()
                    .unwrap_or_else(PoisonError::into_inner);
                if let Some(expected) = crate::store::applied::current_generation_match() {
                    match store.entries.get(&task.id) {
                        Some(entry) if entry.task.generation_value() != expected => {
                            return Err(
                                a2a_protocol_types::error::A2aError::task_generation_mismatch(
                                    &task.id,
                                    expected,
                                    entry.task.generation_value(),
                                ),
                            );
                        }
                        None => {
                            return Err(a2a_protocol_types::error::A2aError::task_not_found(
                                &task.id,
                            ));
                        }
                        Some(_) => {}
                    }
                }
                if let Some(conflict) = store.refusal(task) {
                    return Err(conflict.into_error());
                }
                let old_non_parked = store
                    .entries
                    .get(&task.id)
                    .map(|e| !e.task.status.state.is_interrupted());
                let new_non_parked = !task.status.state.is_interrupted();
                let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
                let applied = store.update_status_delta_with_seq(task, Instant::now(), seq);
                if applied && let Some(old) = old_non_parked {
                    self.note_state_transition(old, new_non_parked);
                }
                let len = self.total_tasks.load(Ordering::Acquire);
                applied.then(|| self.should_evict(len))
            };
            let Some(passes) = outcome else {
                return Ok(false);
            };
            trace_debug!(task_id = %task.id, "applied status delta in place");
            if passes.any() {
                self.maybe_evict(passes).await;
            }
            Ok(true)
        })
    }

    fn save_artifact_delta<'a>(
        &'a self,
        task: &'a Task,
        delta: ArtifactDelta,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            if !self.try_save_artifact_delta(task, delta).await? {
                return self.save(task).await;
            }
            Ok(())
        })
    }

    fn try_save_artifact_delta<'a>(
        &'a self,
        task: &'a Task,
        delta: ArtifactDelta,
    ) -> Pin<Box<dyn Future<Output = A2aResult<bool>> + Send + 'a>> {
        Box::pin(async move {
            let outcome = {
                let mut store = self
                    .shard_for(&task.id)
                    .write()
                    .unwrap_or_else(PoisonError::into_inner);
                if let Some(expected) = crate::store::applied::current_generation_match() {
                    match store.entries.get(&task.id) {
                        Some(entry) if entry.task.generation_value() != expected => {
                            return Err(
                                a2a_protocol_types::error::A2aError::task_generation_mismatch(
                                    &task.id,
                                    expected,
                                    entry.task.generation_value(),
                                ),
                            );
                        }
                        None => {
                            return Err(a2a_protocol_types::error::A2aError::task_not_found(
                                &task.id,
                            ));
                        }
                        Some(_) => {}
                    }
                }
                if let Some(conflict) = store.refusal(task) {
                    return Err(conflict.into_error());
                }
                let old_non_parked = store
                    .entries
                    .get(&task.id)
                    .map(|e| !e.task.status.state.is_interrupted());
                let applied = store.entries.get_mut(&task.id).is_some_and(|entry| {
                    let applied = apply_delta(&mut entry.task, task, delta);
                    if applied {
                        entry.applied = AppliedPosition::current().or(entry.applied);
                    }
                    applied
                });
                if applied {
                    if let Some(old) = old_non_parked {
                        self.note_state_transition(old, !task.status.state.is_interrupted());
                    }
                    store.touch(&task.id, Instant::now());
                }
                let len = self.total_tasks.load(Ordering::Acquire);
                applied.then(|| self.should_evict(len))
            };

            let Some(passes) = outcome else {
                return Ok(false);
            };
            trace_debug!(task_id = %task.id, "applied artifact delta in place");
            if passes.any() {
                self.maybe_evict(passes).await;
            }
            Ok(true)
        })
    }

    fn save_appending_history<'a>(
        &'a self,
        task: &'a Task,
        messages: &'a [Message],
        limit: crate::store::HistoryLimit,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            let cas = crate::store::applied::current_continuation_cas();
            let outcome = {
                let mut store = self
                    .shard_for(&task.id)
                    .write()
                    .unwrap_or_else(PoisonError::into_inner);
                if let Some(expected) = crate::store::applied::current_generation_match() {
                    match store.entries.get(&task.id) {
                        Some(entry) if entry.task.generation_value() != expected => {
                            return Err(
                                a2a_protocol_types::error::A2aError::task_generation_mismatch(
                                    &task.id,
                                    expected,
                                    entry.task.generation_value(),
                                ),
                            );
                        }
                        None => {
                            return Err(a2a_protocol_types::error::A2aError::task_not_found(
                                &task.id,
                            ));
                        }
                        Some(_) => {}
                    }
                }
                if let Some(conflict) = store.refusal(task) {
                    return Err(conflict.into_error());
                }
                if let Some(ref cas) = cas {
                    let matched = store.entries.get(&task.id).is_some_and(|entry| {
                        let last_msg = entry
                            .task
                            .history
                            .as_deref()
                            .and_then(|h| h.last())
                            .map(|m| m.id.0.as_str());
                        cas.matches_stored(
                            &entry.task.status.state.to_string(),
                            entry.applied,
                            last_msg,
                        )
                    });
                    if !matched {
                        return Err(crate::store::applied::ContinuationCas::conflict_error(
                            &task.id,
                        ));
                    }
                }
                let old_non_parked = store
                    .entries
                    .get(&task.id)
                    .map(|e| !e.task.status.state.is_interrupted());
                let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
                let applied =
                    store.append_history_with_seq(task, messages, limit, Instant::now(), seq);
                if applied && let Some(old) = old_non_parked {
                    self.note_state_transition(old, !task.status.state.is_interrupted());
                }
                let len = self.total_tasks.load(Ordering::Acquire);
                applied.then(|| self.should_evict(len))
            };

            let Some(passes) = outcome else {
                return self.save(task).await;
            };
            trace_debug!(task_id = %task.id, "appended history in place");
            if passes.any() {
                self.maybe_evict(passes).await;
            }
            Ok(())
        })
    }

    fn get<'a>(
        &'a self,
        id: &'a TaskId,
    ) -> Pin<Box<dyn Future<Output = A2aResult<Option<Task>>> + Send + 'a>> {
        trace_debug!(task_id = %id, "fetching task");
        let result = {
            let store = self
                .shard_for(id)
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            store.entries.get(id).map(|e| e.task.clone())
        };
        Box::pin(std::future::ready(Ok(result)))
    }

    fn get_with_position<'a>(
        &'a self,
        id: &'a TaskId,
    ) -> Pin<Box<dyn Future<Output = A2aResult<Option<(Task, Option<u64>)>>> + Send + 'a>> {
        let result = {
            let store = self
                .shard_for(id)
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            store.entries.get(id).map(|e| (e.task.clone(), e.applied))
        };
        Box::pin(std::future::ready(Ok(result)))
    }

    #[allow(clippy::too_many_lines, clippy::option_if_let_else)]
    fn list<'a>(
        &'a self,
        params: &'a ListTasksParams,
    ) -> Pin<Box<dyn Future<Output = A2aResult<TaskListResponse>> + Send + 'a>> {
        Box::pin(async move {
            // Treat page_size of 0 as "use default"; clamp to MAX_PAGE_SIZE.
            let page_size = match params.page_size {
                Some(0) | None => 50_usize,
                Some(n) => (n.min(self.config.max_page_size)) as usize,
            };

            let cursor_key: Option<OrderKey> = match params.page_token.as_deref() {
                None => None,
                Some(tok) => match decode_order_key(tok) {
                    Some(key) => Some(key),
                    None => return Err(crate::store::pagination::unrecognised_token()),
                },
            };

            let list_order = crate::store::applied::current_list_order();
            let after_millis = match params.status_timestamp_after.as_deref() {
                None => None,
                Some(ts) => match a2a_protocol_types::parse_iso8601_to_unix_millis(ts) {
                    Some(millis) => Some(millis),
                    None => {
                        return Ok(TaskListResponse::new(Vec::new()));
                    }
                },
            };

            let lower = match (list_order, after_millis) {
                (crate::store::applied::ListOrder::UpdatedAt, Some(millis)) => {
                    std::ops::Bound::Included((millis, 0))
                }
                _ => std::ops::Bound::Unbounded,
            };

            let upper = match cursor_key {
                Some(c) => std::ops::Bound::Excluded(c),
                None => std::ops::Bound::Unbounded,
            };
            let range_empty = matches!(
                (lower, upper),
                (std::ops::Bound::Included(lo), std::ops::Bound::Excluded(hi)) if lo >= hi
            );

            // Phase 1: collect only lightweight `(OrderKey, shard_idx, TaskId)`
            // keys across shards (zero `Task` clones for entries that will not
            // make the final page), plus each shard's exact `total_size`.
            let take = page_size + 1;
            let mut key_candidates: Vec<(OrderKey, usize, TaskId)> = Vec::new();
            let mut total_size: usize = 0;

            for (shard_idx, shard_lock) in self.shards.iter().enumerate() {
                let store = shard_lock.read().unwrap_or_else(PoisonError::into_inner);
                let index = match (list_order, &params.context_id) {
                    (crate::store::applied::ListOrder::UpdatedAt, Some(ctx)) => {
                        store.context_index.get(ctx.as_str())
                    }
                    (crate::store::applied::ListOrder::UpdatedAt, None) => Some(&store.order_index),
                    (crate::store::applied::ListOrder::CreatedAt, Some(ctx)) => {
                        store.created_context_index.get(ctx.as_str())
                    }
                    (crate::store::applied::ListOrder::CreatedAt, None) => {
                        Some(&store.created_index)
                    }
                };
                let Some(index) = index else {
                    continue;
                };
                let matches_filters = |id: &TaskId| -> bool {
                    if params.status.is_none()
                        && (list_order == crate::store::applied::ListOrder::UpdatedAt
                            || after_millis.is_none())
                    {
                        return true;
                    }
                    let Some(entry) = store.entries.get(id) else {
                        return false;
                    };
                    if let Some(ref status) = params.status
                        && entry.task.status.state != *status
                    {
                        return false;
                    }
                    if list_order == crate::store::applied::ListOrder::CreatedAt
                        && let Some(min_ms) = after_millis
                        && entry.order_key.0 < min_ms
                    {
                        return false;
                    }
                    true
                };
                if !range_empty {
                    key_candidates.extend(
                        index
                            .range((lower, upper))
                            .rev()
                            .filter(|&(_key, id)| matches_filters(id))
                            .map(|(key, id)| (*key, shard_idx, id.clone()))
                            .take(take),
                    );
                }
                let shard_total = if params.status.is_none()
                    && (list_order == crate::store::applied::ListOrder::UpdatedAt
                        || after_millis.is_none())
                {
                    match lower {
                        std::ops::Bound::Unbounded => index.len(),
                        std::ops::Bound::Included(_) | std::ops::Bound::Excluded(_) => {
                            index.range((lower, std::ops::Bound::Unbounded)).count()
                        }
                    }
                } else {
                    index
                        .range((lower, std::ops::Bound::Unbounded))
                        .filter(|(_, id)| matches_filters(id))
                        .count()
                };
                total_size = total_size.saturating_add(shard_total);
            }

            // Select the exact global top `page_size` (+1 to detect next page)
            // BEFORE cloning any `Task` payloads.
            key_candidates.sort_unstable_by_key(|a| std::cmp::Reverse(a.0));
            let has_next_page =
                crate::store::pagination::has_next_page(key_candidates.len(), page_size);
            key_candidates.truncate(page_size);
            let win_len = key_candidates.len();
            let last_key = key_candidates.last().map(|(k, _, _)| *k);

            // Phase 2: materialize ONLY the winning `<= page_size` tasks,
            // grouping winners by shard in-place (one Vec, zero extra `TaskId`
            // clones) so each touched shard is read-locked at most once.
            let mut indexed: Vec<(usize, usize, TaskId)> = key_candidates
                .into_iter()
                .enumerate()
                .map(|(pos, (_, shard_idx, id))| (shard_idx, pos, id))
                .collect();
            indexed.sort_unstable_by_key(|(shard_idx, _, _)| *shard_idx);

            let mut slots: Vec<Option<Task>> = vec![None; win_len];
            let mut idx = 0;
            while idx < indexed.len() {
                let shard_idx = indexed[idx].0;
                let store = self.shards[shard_idx]
                    .read()
                    .unwrap_or_else(PoisonError::into_inner);
                while idx < indexed.len() && indexed[idx].0 == shard_idx {
                    let (_, pos, ref id) = indexed[idx];
                    if let Some(entry) = store.entries.get(id) {
                        slots[pos] = Some(listed(&entry.task, params.history_length));
                    }
                    idx += 1;
                }
            }

            let tasks: Vec<Task> = slots.into_iter().flatten().collect();
            let next_page_token = if has_next_page && !tasks.is_empty() {
                last_key.map_or_else(String::new, encode_order_key)
            } else {
                String::new()
            };

            let total_size = u32::try_from(total_size).unwrap_or(u32::MAX);
            let mut response = TaskListResponse::new(tasks);
            response.next_page_token = next_page_token;
            #[allow(clippy::cast_possible_truncation)]
            {
                response.page_size = page_size as u32;
            }
            response.total_size = total_size;
            Ok(response)
        })
    }

    fn insert_if_absent<'a>(
        &'a self,
        task: &'a Task,
    ) -> Pin<Box<dyn Future<Output = A2aResult<bool>> + Send + 'a>> {
        Box::pin(async move {
            let task = task.clone();
            let parked_cutoff = self.config.parked_cutoff();
            let shard_lock = self.shard_for(&task.id);

            let (inserted, passes) = loop {
                let mut need_parked_check = false;
                let mut need_budget_evict = false;
                {
                    let mut store = shard_lock.write().unwrap_or_else(PoisonError::into_inner);
                    if store.entries.contains_key(&task.id) {
                        return Ok(false);
                    }
                    if self.config.max_capacity.is_some_and(|max| {
                        let total = self.total_tasks.load(Ordering::Acquire);
                        total >= max
                            && total > 0
                            && self.non_parked_tasks.load(Ordering::Acquire) == 0
                    }) {
                        need_parked_check = true;
                    } else if let Some(budget) = &self.budget
                        && !budget.reserve()
                    {
                        let local_victim = store
                            .order_index
                            .values()
                            .find(|candidate| {
                                store.entries.get(*candidate).is_some_and(|e| {
                                    e.task.status.state.is_terminal()
                                        || e.expired_parked(parked_cutoff)
                                })
                            })
                            .cloned();
                        if let Some(victim) = local_victim {
                            if let Some(entry) = self.remove_in_shard(&mut store, &victim)
                                && entry.expired_parked(parked_cutoff)
                            {
                                self.parked_evictions.fetch_add(1, Ordering::Relaxed);
                            }
                            if !budget.reserve() {
                                need_budget_evict = true;
                            }
                        } else {
                            need_budget_evict = true;
                        }
                    }

                    if !need_parked_check && !need_budget_evict {
                        self.insert_in_shard(&mut store, task.id.clone(), task, Instant::now());
                        let len = self.total_tasks.load(Ordering::Acquire);
                        break (true, self.should_evict(len));
                    }
                }

                if need_parked_check {
                    if self.refuses_new_for_parked_tasks(parked_cutoff) {
                        return Err(full_of_parked_tasks());
                    }
                    let mut store = shard_lock.write().unwrap_or_else(PoisonError::into_inner);
                    if store.entries.contains_key(&task.id) {
                        return Ok(false);
                    }
                    if let Some(budget) = &self.budget
                        && !budget.reserve()
                    {
                        drop(store);
                        if !self.evict_one_finished_for_budget(parked_cutoff) {
                            return Err(budget_exhausted());
                        }
                        continue;
                    }
                    self.insert_in_shard(&mut store, task.id.clone(), task, Instant::now());
                    let len = self.total_tasks.load(Ordering::Acquire);
                    break (true, self.should_evict(len));
                }

                if need_budget_evict && !self.evict_one_finished_for_budget(parked_cutoff) {
                    return Err(budget_exhausted());
                }
            };

            if passes.any() {
                self.maybe_evict(passes).await;
            }
            Ok(inserted)
        })
    }

    fn delete<'a>(
        &'a self,
        id: &'a TaskId,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            let mut store = self
                .shard_for(id)
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            self.remove_in_shard(&mut store, id);
            Ok(())
        })
    }

    fn count<'a>(&'a self) -> Pin<Box<dyn Future<Output = A2aResult<u64>> + Send + 'a>> {
        Box::pin(async move { Ok(self.total_tasks.load(Ordering::Acquire) as u64) })
    }

    fn health_verified(&self) -> bool {
        true
    }

    fn lists_parked_tasks(&self) -> bool {
        true
    }

    fn parked_tasks<'a>(
        &'a self,
        after: Option<&'a crate::store::ParkedTask>,
        limit: usize,
    ) -> Pin<Box<dyn Future<Output = A2aResult<Option<Vec<crate::store::ParkedTask>>>> + Send + 'a>>
    {
        Box::pin(async move {
            let mut parked_snapshot = Vec::new();
            for shard_lock in self.shards.as_ref() {
                let data = shard_lock.read().unwrap_or_else(PoisonError::into_inner);
                for (id, entry) in &data.entries {
                    if entry.task.status.state.is_interrupted() {
                        parked_snapshot.push((id.0.clone(), entry.task.clone()));
                    }
                }
            }
            let tasks = parked_snapshot.iter().map(|(id, t)| (id.as_str(), t));
            let page = crate::store::task_store::parked::unpartitioned(tasks, after, limit);
            Ok(Some(page))
        })
    }
}

impl TaskStore for PartitionStore {
    fn event_log(&self) -> Option<&dyn EventLog> {
        Some(self)
    }

    fn idempotency_store(&self) -> Option<&dyn IdempotencyStore> {
        Some(self)
    }
}
