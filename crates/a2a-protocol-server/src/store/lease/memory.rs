// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! [`LeaseStore`] in memory: one process's leases.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use a2a_protocol_types::error::A2aResult;

use super::{LapsedLease, LeaseStore, deadline_lapsed};

/// One lease.
#[derive(Debug, Clone, Copy)]
struct Entry {
    ttl_ms: i64,
    deadline_ms: i64,
    /// The deadline [`LeaseStore::expire`] marked, if any: the lease is
    /// expired while its deadline is still this one.
    expired_at: Option<i64>,
    /// The grant's generation ([`LeaseStore::grant_fenced`]).
    generation: u64,
}

impl Entry {
    fn expired(&self) -> bool {
        self.expired_at == Some(self.deadline_ms)
    }
}

type Leases = HashMap<(String, String), Entry>;

/// Leases kept in memory, shared by every handler holding a clone.
#[derive(Debug, Clone, Default)]
pub struct InMemoryLeaseStore {
    leases: Arc<Mutex<Leases>>,
    /// The last generation granted, for every key in the store: one counter,
    /// so a key released and granted again never repeats a generation.
    generations: Arc<std::sync::atomic::AtomicU64>,
}

impl InMemoryLeaseStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn map(&self) -> std::sync::MutexGuard<'_, Leases> {
        self.leases.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn key(tenant: &str, task: &str) -> (String, String) {
    (tenant.to_owned(), task.to_owned())
}

type Fut<'a, T> = Pin<Box<dyn Future<Output = A2aResult<T>> + Send + 'a>>;

impl LeaseStore for InMemoryLeaseStore {
    fn serves_the_reaper(&self) -> bool {
        true
    }

    fn is_process_local(&self) -> bool {
        true
    }

    fn fences_grants(&self) -> bool {
        true
    }

    fn grant<'a>(
        &'a self,
        tenant: &'a str,
        task: &'a str,
        ttl_ms: i64,
        deadline_ms: i64,
    ) -> Fut<'a, ()> {
        let granted = self.grant_fenced(tenant, task, ttl_ms, deadline_ms);
        Box::pin(async move { granted.await.map(|_| ()) })
    }

    fn grant_fenced<'a>(
        &'a self,
        tenant: &'a str,
        task: &'a str,
        ttl_ms: i64,
        deadline_ms: i64,
    ) -> Fut<'a, Option<u64>> {
        // Raised and stored under the map's lock: two grants of one key
        // cannot both see one generation.
        let mut leases = self.map();
        let generation = self
            .generations
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        leases.insert(
            key(tenant, task),
            Entry {
                ttl_ms,
                deadline_ms,
                expired_at: None,
                generation,
            },
        );
        drop(leases);
        Box::pin(async move { Ok(Some(generation)) })
    }

    fn release_fenced<'a>(
        &'a self,
        tenant: &'a str,
        task: &'a str,
        generation: u64,
    ) -> Fut<'a, bool> {
        let mut leases = self.map();
        let key = key(tenant, task);
        let released = leases
            .get(&key)
            .is_some_and(|lease| lease.generation == generation)
            && leases.remove(&key).is_some();
        drop(leases);
        Box::pin(async move { Ok(released) })
    }

    fn renew<'a>(&'a self, tenant: &'a str, task: &'a str, now_ms: i64) -> Fut<'a, bool> {
        let renewed = self
            .map()
            .get_mut(&key(tenant, task))
            .filter(|lease| !lease.expired())
            .map(|lease| lease.deadline_ms = now_ms.saturating_add(lease.ttl_ms))
            .is_some();
        Box::pin(async move { Ok(renewed) })
    }

    fn deadline<'a>(&'a self, tenant: &'a str, task: &'a str) -> Fut<'a, Option<i64>> {
        let deadline = self.map().get(&key(tenant, task)).map(|l| l.deadline_ms);
        Box::pin(async move { Ok(deadline) })
    }

    fn release<'a>(&'a self, tenant: &'a str, task: &'a str) -> Fut<'a, ()> {
        self.map().remove(&key(tenant, task));
        Box::pin(async { Ok(()) })
    }

    fn sweep(&self, now_ms: i64, lapsed_for_ms: i64) -> Fut<'_, u64> {
        let cutoff = now_ms.saturating_sub(lapsed_for_ms);
        let mut leases = self.map();
        let before = leases.len();
        leases.retain(|_, lease| lease.deadline_ms >= cutoff);
        let swept = u64::try_from(before - leases.len()).unwrap_or(u64::MAX);
        drop(leases);
        Box::pin(async move { Ok(swept) })
    }

    fn expire<'a>(&'a self, tenant: &'a str, task: &'a str, deadline_ms: i64) -> Fut<'a, bool> {
        let now = super::now_unix_ms();
        let expired = self
            .map()
            .get_mut(&key(tenant, task))
            .filter(|lease| lease.deadline_ms == deadline_ms && deadline_lapsed(deadline_ms, now))
            .map(|lease| lease.expired_at = Some(deadline_ms))
            .is_some();
        Box::pin(async move { Ok(expired) })
    }

    /// Zero: this store keeps nothing across a restart, so nothing from
    /// before an upgrade.
    fn pre_partition_leases(&self) -> Fut<'_, Option<u64>> {
        Box::pin(async { Ok(Some(0)) })
    }

    fn lapsed_leases<'a>(
        &'a self,
        now_ms: i64,
        after: Option<&'a LapsedLease>,
        limit: usize,
    ) -> Fut<'a, Vec<LapsedLease>> {
        let listed = self.lapsed_grants(now_ms, after, limit);
        Box::pin(async move { Ok(listed.await?.into_iter().map(|(l, _)| l).collect()) })
    }

    fn lapsed_grants<'a>(
        &'a self,
        now_ms: i64,
        after: Option<&'a LapsedLease>,
        limit: usize,
    ) -> Fut<'a, super::LapsedGrants> {
        let mut lapsed: Vec<(LapsedLease, Option<u64>)> = self
            .map()
            .iter()
            .filter(|(_, lease)| deadline_lapsed(lease.deadline_ms, now_ms))
            .map(|((tenant, task_id), lease)| {
                let listed = LapsedLease {
                    tenant: tenant.clone(),
                    task_id: task_id.clone(),
                    deadline_ms: lease.deadline_ms,
                };
                (listed, Some(lease.generation))
            })
            .filter(|(l, _)| after.is_none_or(|after| l.order_key() > after.order_key()))
            .collect();
        lapsed.sort_unstable_by(|a, b| a.0.order_key().cmp(&b.0.order_key()));
        lapsed.truncate(limit);
        Box::pin(async move { Ok(lapsed) })
    }

    fn expire_grant<'a>(
        &'a self,
        tenant: &'a str,
        task: &'a str,
        deadline_ms: i64,
        generation: u64,
    ) -> Fut<'a, bool> {
        let now = super::now_unix_ms();
        let expired = self
            .map()
            .get_mut(&key(tenant, task))
            .filter(|lease| {
                lease.generation == generation
                    && lease.deadline_ms == deadline_ms
                    && deadline_lapsed(deadline_ms, now)
            })
            .map(|lease| lease.expired_at = Some(deadline_ms))
            .is_some();
        Box::pin(async move { Ok(expired) })
    }

    fn release_lapsed<'a>(
        &'a self,
        tenant: &'a str,
        task: &'a str,
        deadline_ms: i64,
        generation: Option<u64>,
    ) -> Fut<'a, bool> {
        let mut leases = self.map();
        let key = key(tenant, task);
        let released = leases.get(&key).is_some_and(|lease| {
            lease.deadline_ms == deadline_ms && generation.is_none_or(|g| lease.generation == g)
        }) && leases.remove(&key).is_some();
        drop(leases);
        Box::pin(async move { Ok(released) })
    }
}
