// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! [`IdempotencyStore`] and [`EventLog`] implementations for [`PartitionStore`].

use std::future::Future;
use std::pin::Pin;
use std::sync::PoisonError;
use std::sync::atomic::Ordering;
use std::time::Instant;

use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::message::MessageId;
use a2a_protocol_types::task::TaskId;

use super::partition::{PartitionStore, is_same_event};
use crate::metrics;
use crate::store::traits::{EventLog, IdempotencyStore};
use crate::store::{IdempotencyClaim, IdempotencyHolder, RecordedEvent};

#[allow(clippy::manual_async_fn)]
impl IdempotencyStore for PartitionStore {
    fn claim_idempotency_key<'a>(
        &'a self,
        key: &'a str,
        message_id: &'a MessageId,
        task_id: &'a TaskId,
    ) -> Pin<Box<dyn Future<Output = A2aResult<IdempotencyClaim>> + Send + 'a>> {
        Box::pin(async move { self.claim_key(key, message_id, task_id, None) })
    }

    fn claim_idempotency_key_for<'a>(
        &'a self,
        key: &'a str,
        message_id: &'a MessageId,
        task_id: &'a TaskId,
        fingerprint: &'a crate::store::RequestFingerprint,
    ) -> Pin<Box<dyn Future<Output = A2aResult<IdempotencyClaim>> + Send + 'a>> {
        Box::pin(async move { self.claim_key(key, message_id, task_id, Some(fingerprint)) })
    }

    fn binds_request_content(&self) -> bool {
        true
    }

    fn release_idempotency_key<'a>(
        &'a self,
        key: &'a str,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            let mut shard = self
                .idempotency_shard_for(key)
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            if shard.remove(key).is_some() {
                self.idempotency_count.fetch_sub(1, Ordering::AcqRel);
            }
            Ok(())
        })
    }

    fn release_idempotency_key_for<'a>(
        &'a self,
        key: &'a str,
        task_id: &'a TaskId,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            let mut shard = self
                .idempotency_shard_for(key)
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            if shard
                .get(key)
                .is_some_and(|(_, held_task, ..)| held_task == task_id)
                && shard.remove(key).is_some()
            {
                self.idempotency_count.fetch_sub(1, Ordering::AcqRel);
            }
            Ok(())
        })
    }

    fn commit_idempotency_key<'a>(
        &'a self,
        key: &'a str,
        task_id: &'a TaskId,
    ) -> Pin<Box<dyn Future<Output = A2aResult<bool>> + Send + 'a>> {
        Box::pin(async move {
            let mut shard = self
                .idempotency_shard_for(key)
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            let committed =
                shard
                    .get_mut(key)
                    .is_some_and(|(_, held_task, _, _, pending_until)| {
                        if held_task == task_id {
                            *pending_until = None;
                            true
                        } else {
                            false
                        }
                    });
            Ok(committed)
        })
    }

    fn idempotency_holder<'a>(
        &'a self,
        key: &'a str,
    ) -> Pin<Box<dyn Future<Output = A2aResult<Option<IdempotencyHolder>>> + Send + 'a>> {
        Box::pin(async move {
            let now = Instant::now();
            let shard = self
                .idempotency_shard_for(key)
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            let holder =
                shard
                    .get(key)
                    .and_then(|(message, task, _, fingerprint, pending_until)| {
                        if pending_until.is_some_and(|until| now >= until) {
                            return None;
                        }
                        Some(
                            IdempotencyHolder::new(message.clone(), task.clone())
                                .with_fingerprint(*fingerprint)
                                .with_pending(pending_until.is_some()),
                        )
                    });
            Ok(holder)
        })
    }
}

#[allow(clippy::manual_async_fn)]
impl EventLog for PartitionStore {
    fn append_event<'a>(
        &'a self,
        task_id: &'a TaskId,
        seq: u64,
        event: &'a StreamResponse,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            let mut forced = 0;
            let conflict = {
                let mut store = self
                    .shard_for(task_id)
                    .write()
                    .unwrap_or_else(PoisonError::into_inner);
                let Some(entry) = store.entries.get_mut(task_id) else {
                    drop(store);
                    self.report_dropped_append(
                        task_id,
                        seq,
                        metrics::event_append_error::TASK_ABSENT,
                    );
                    return Ok(());
                };
                match entry.log.binary_search_by_key(&seq, |e| e.seq) {
                    Err(at) => {
                        entry.log.insert(
                            at,
                            RecordedEvent {
                                seq,
                                event: event.clone(),
                            },
                        );
                        forced = self.bound_log(task_id, &mut entry.log);
                        false
                    }
                    Ok(at) => !is_same_event(&entry.log[at].event, event),
                }
            };
            if forced > 0 {
                self.report_forced_trim(task_id, forced);
            }
            if conflict {
                self.report_dropped_append(
                    task_id,
                    seq,
                    metrics::event_append_error::POSITION_CONFLICT,
                );
            }
            Ok(())
        })
    }

    fn hold_events(&self, task_id: &TaskId, after: u64) -> Option<crate::store::EventHold> {
        Some(self.holds.hold(task_id, after))
    }

    fn earliest_event_seq<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> Pin<Box<dyn Future<Output = A2aResult<Option<u64>>> + Send + 'a>> {
        Box::pin(async move {
            let store = self
                .shard_for(task_id)
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            Ok(store
                .entries
                .get(task_id)
                .and_then(|e| e.log.front())
                .map(|e| e.seq))
        })
    }

    fn trim_event_log<'a>(
        &'a self,
        task_id: &'a TaskId,
        below: u64,
    ) -> Pin<Box<dyn Future<Output = A2aResult<u64>> + Send + 'a>> {
        Box::pin(async move {
            let mut store = self
                .shard_for(task_id)
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            let dropped = store.entries.get_mut(task_id).map_or(0, |entry| {
                let before = entry.log.len();
                entry.log.retain(|event| event.seq >= below);
                before - entry.log.len()
            });
            Ok(u64::try_from(dropped).unwrap_or(u64::MAX))
        })
    }

    fn last_event_seq<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> Pin<Box<dyn Future<Output = A2aResult<u64>> + Send + 'a>> {
        Box::pin(async move {
            let store = self
                .shard_for(task_id)
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            Ok(store
                .entries
                .get(task_id)
                .and_then(|e| e.log.back())
                .map_or(0, |e| e.seq))
        })
    }

    fn read_events<'a>(
        &'a self,
        task_id: &'a TaskId,
        after_seq: u64,
        limit: usize,
    ) -> Pin<Box<dyn Future<Output = A2aResult<Vec<RecordedEvent>>> + Send + 'a>> {
        Box::pin(async move {
            let store = self
                .shard_for(task_id)
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            let found = store.entries.get(task_id).map_or_else(Vec::new, |entry| {
                entry
                    .log
                    .iter()
                    .filter(|e| e.seq > after_seq)
                    .take(limit)
                    .cloned()
                    .collect()
            });
            Ok(found)
        })
    }
}
