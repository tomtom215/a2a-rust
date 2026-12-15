// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Unified partition-isolated in-memory [`TaskStore`].
//!
//! Uses a dedicated lock-free fast path (`default_partition`) for the single-tenant
//! default partition `""` while dynamically allocating isolated [`PartitionStore`]
//! instances per non-empty [`TenantContext::partition()`].

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::message::{Message, MessageId};
use a2a_protocol_types::params::ListTasksParams;
use a2a_protocol_types::responses::TaskListResponse;
use a2a_protocol_types::task::{Task, TaskId};
use tokio::sync::RwLock;

use super::PartitionStore;
use crate::metrics::MetricsHandle;
use crate::store::caller_keys::{CallerErasure, ExportedTask};
use crate::store::holds::{EventHold, EventHolds};
use crate::store::task_store::{
    ArtifactDelta, HistoryLimit, IdempotencyClaim, IdempotencyHolder, ParkedPage, ParkedTask,
    RecordedEvent, RequestFingerprint, TaskBudget, TaskStore, TaskStoreConfig, TenantStoreConfig,
};
use crate::store::tenant::TenantContext;
use crate::store::traits::{EventLog, IdempotencyStore, StoreFuture, TaskRepository};

/// Partition-isolated in-memory [`TaskStore`] backed by 64-shard storage per
/// partition.
///
/// Operations scope automatically to [`TenantContext::partition()`]:
/// - Single-tenant deployments (`partition == ""`) execute directly against
///   the pre-allocated default partition with zero outer lock or map lookup.
/// - Multi-tenant and caller-isolated deployments isolate each partition into
///   its own sharded store with optional per-tenant overrides, a `max_tenants`
///   bound, and an optional global `max_total_tasks` budget.
#[derive(Debug)]
pub struct InMemoryTaskStore {
    default_partition: Arc<PartitionStore>,
    default_active: AtomicBool,
    pub(super) partitions: RwLock<HashMap<String, Arc<PartitionStore>>>,
    config: TenantStoreConfig,
    overrides: HashMap<String, TaskStoreConfig>,
    metrics: MetricsHandle,
    budget: Option<Arc<TaskBudget>>,
    holds: std::sync::Mutex<HashMap<String, EventHolds>>,
    pending_lease: std::time::Duration,
}

impl Default for InMemoryTaskStore {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryTaskStore {
    /// Creates a new empty in-memory task store with default configuration.
    #[must_use]
    pub fn new() -> Self {
        Self::with_config(TaskStoreConfig::default())
    }

    /// Creates a new in-memory task store using `config` for the default
    /// partition and for every tenant partition without an explicit override.
    #[must_use]
    pub fn with_config(config: TaskStoreConfig) -> Self {
        let tenant_cfg = TenantStoreConfig::default().with_per_tenant(config.clone());
        let default_partition = Arc::new(PartitionStore::with_config(config));
        Self {
            default_partition,
            default_active: AtomicBool::new(false),
            partitions: RwLock::new(HashMap::new()),
            config: tenant_cfg,
            overrides: HashMap::new(),
            metrics: MetricsHandle::default(),
            budget: None,
            holds: std::sync::Mutex::default(),
            pending_lease: crate::store::DEFAULT_IDEMPOTENCY_PENDING_LEASE,
        }
    }

    /// Creates a new in-memory task store with multi-tenant limits (`max_tenants`,
    /// `max_total_tasks`, and per-tenant [`TaskStoreConfig`]).
    #[must_use]
    pub fn with_tenant_config(config: TenantStoreConfig) -> Self {
        let budget = config
            .max_total_tasks
            .map(|max| Arc::new(TaskBudget::new(max)));
        let default_partition = Arc::new(PartitionStore::partition(
            config.per_tenant.clone(),
            budget.clone(),
        ));
        Self {
            default_partition,
            default_active: AtomicBool::new(false),
            partitions: RwLock::new(HashMap::new()),
            config,
            overrides: HashMap::new(),
            metrics: MetricsHandle::default(),
            budget,
            holds: std::sync::Mutex::default(),
            pending_lease: crate::store::DEFAULT_IDEMPOTENCY_PENDING_LEASE,
        }
    }

    /// Sets how long an uncommitted (`Pending`) idempotency key claim is held
    /// before a retry may reclaim it after a crash.
    #[must_use]
    pub fn with_idempotency_pending_lease(mut self, lease: std::time::Duration) -> Self {
        self.pending_lease = lease;
        if let Some(p) = Arc::get_mut(&mut self.default_partition) {
            p.pending_lease = lease;
        }
        self
    }

    /// Sends every partition's store metrics to `metrics`.
    #[must_use]
    pub fn with_metrics(mut self, metrics: MetricsHandle) -> Self {
        self.metrics = metrics.clone();
        if let Some(p) = Arc::get_mut(&mut self.default_partition) {
            p.metrics = metrics;
        }
        self
    }

    /// Gives `tenant` its own [`TaskStoreConfig`], overriding
    /// [`TenantStoreConfig::per_tenant`] for that tenant alone.
    #[must_use]
    pub fn with_tenant_override(
        mut self,
        tenant: impl Into<String>,
        config: TaskStoreConfig,
    ) -> Self {
        let tenant = tenant.into();
        if tenant.is_empty() && !self.default_active.load(Ordering::Acquire) {
            self.default_partition = Arc::new(
                PartitionStore::partition(config.clone(), self.budget.clone())
                    .with_metrics(self.metrics.clone())
                    .with_idempotency_pending_lease(self.pending_lease),
            );
        }
        self.overrides.insert(tenant, config);
        self
    }

    /// Tasks held across every partition when `max_total_tasks` is configured,
    /// or `None` when unbounded globally.
    #[must_use]
    pub fn total_tasks(&self) -> Option<usize> {
        self.budget.as_ref().map(|b| b.held())
    }

    /// Number of active tenant partitions currently allocated.
    pub async fn tenant_count(&self) -> usize {
        self.partitions.read().await.len()
            + usize::from(self.default_active.load(Ordering::Acquire))
    }

    /// Event-log holds on the default partition (for unit tests).
    #[cfg(test)]
    pub(crate) fn holds(&self) -> &EventHolds {
        &self.default_partition.holds
    }

    /// Number of non-terminal (live) tasks evicted in the current partition due
    /// to capacity overflow.
    pub async fn live_evictions(&self) -> u64 {
        match self.get_existing_partition().await {
            Some(store) => store.live_evictions().await,
            None => 0,
        }
    }

    /// Number of expired parked tasks evicted in the current partition.
    pub async fn parked_evictions(&self) -> u64 {
        match self.get_existing_partition().await {
            Some(store) => store.parked_evictions().await,
            None => 0,
        }
    }

    /// Runs background eviction on the current partition (or the default
    /// partition outside a tenant scope).
    pub async fn run_eviction(&self) {
        if let Some(store) = self.get_existing_partition().await {
            store.run_eviction().await;
        }
    }

    /// Runs eviction across all active partitions.
    pub async fn run_eviction_all(&self) {
        self.default_partition.run_eviction().await;
        let stores: Vec<_> = self.partitions.read().await.values().cloned().collect();
        for store in stores {
            store.run_eviction().await;
        }
    }

    /// Returns how many idempotency keys the current partition currently holds.
    pub async fn idempotency_key_count(&self) -> usize {
        match self.get_existing_partition().await {
            Some(store) => store.idempotency_key_count().await,
            None => 0,
        }
    }

    /// Whether the current partition holds neither tasks nor idempotency keys.
    pub async fn is_prunable(&self) -> bool {
        match self.get_existing_partition().await {
            Some(store) => store.is_prunable().await,
            None => true,
        }
    }

    /// Removes empty tenant partitions to reclaim memory and `max_tenants` slots.
    pub async fn prune_empty_tenants(&self) {
        let mut stores = self.partitions.write().await;
        if self.default_active.load(Ordering::Acquire) && self.default_partition.is_prunable().await
        {
            self.default_active.store(false, Ordering::Release);
        }
        let mut empty_tenants = Vec::new();
        for (tenant, store) in stores.iter() {
            if store.is_prunable().await {
                empty_tenants.push(tenant.clone());
            }
        }
        for tenant in empty_tenants {
            self.partition_holds().remove(&tenant);
            stores.remove(&tenant);
        }
    }

    /// Removes every partition belonging to `caller` across all tenants.
    pub async fn erase_caller(&self, caller: &str) -> CallerErasure {
        let mut stores = self.partitions.write().await;
        let theirs: Vec<String> = stores
            .keys()
            .filter(|p| crate::store::caller_keys::is_callers_partition(p, caller))
            .cloned()
            .collect();
        let mut done = CallerErasure::default();
        for partition in theirs {
            if let Some(store) = stores.remove(&partition) {
                self.partition_holds().remove(&partition);
                done.rows += store.erase_all().await;
                done.partitions += 1;
            }
        }
        done
    }

    /// Exports every task in `caller`'s isolated partitions across all tenants.
    pub async fn export_caller(&self, caller: &str) -> Vec<ExportedTask> {
        let mut matched: Vec<(String, Arc<PartitionStore>)> = {
            let stores = self.partitions.read().await;
            stores
                .iter()
                .filter_map(|(p, s)| {
                    crate::store::caller_keys::partition_tenant(p, caller)
                        .map(|t| (t.to_owned(), Arc::clone(s)))
                })
                .collect()
        };
        matched.sort_by(|a, b| a.0.cmp(&b.0));
        let mut out = Vec::new();
        for (tenant, store) in matched {
            for task in store.all_tasks().await {
                out.push(ExportedTask::new(tenant.clone(), task));
            }
        }
        out
    }

    fn partition_holds(&self) -> std::sync::MutexGuard<'_, HashMap<String, EventHolds>> {
        self.holds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    async fn get_or_create_partition(&self) -> A2aResult<Arc<PartitionStore>> {
        let tenant = TenantContext::partition();
        if tenant.is_empty() {
            if !self.default_active.load(Ordering::Acquire) {
                let active_non_default = self.partitions.read().await.len();
                if active_non_default >= self.config.max_tenants {
                    return Err(a2a_protocol_types::error::A2aError::internal(format!(
                        "tenant limit exceeded: max {} tenants",
                        self.config.max_tenants
                    )));
                }
                self.default_active.store(true, Ordering::Release);
            }
            return Ok(Arc::clone(&self.default_partition));
        }

        let config_tenant = TenantContext::current();
        {
            let stores = self.partitions.read().await;
            if let Some(store) = stores.get(&tenant) {
                return Ok(Arc::clone(store));
            }
        }

        let mut stores = self.partitions.write().await;
        if let Some(store) = stores.get(&tenant) {
            return Ok(Arc::clone(store));
        }
        let active = stores.len() + usize::from(self.default_active.load(Ordering::Acquire));
        if active >= self.config.max_tenants {
            return Err(a2a_protocol_types::error::A2aError::internal(format!(
                "tenant limit exceeded: max {} tenants",
                self.config.max_tenants
            )));
        }

        let store = Arc::new(
            PartitionStore::partition(
                self.overrides
                    .get(&config_tenant)
                    .unwrap_or(&self.config.per_tenant)
                    .clone(),
                self.budget.clone(),
            )
            .with_metrics(self.metrics.clone())
            .with_idempotency_pending_lease(self.pending_lease),
        );
        self.partition_holds()
            .insert(tenant.clone(), store.holds.clone());
        stores.insert(tenant, Arc::clone(&store));
        drop(stores);
        Ok(store)
    }

    async fn get_existing_partition(&self) -> Option<Arc<PartitionStore>> {
        let tenant = TenantContext::partition();
        if tenant.is_empty() {
            return Some(Arc::clone(&self.default_partition));
        }
        self.partitions.read().await.get(&tenant).map(Arc::clone)
    }
}

impl TaskRepository for InMemoryTaskStore {
    fn adopt_metrics(&self, metrics: &MetricsHandle) {
        self.metrics.adopt(metrics);
        self.default_partition.adopt_metrics(metrics);
    }

    fn is_process_local(&self) -> bool {
        true
    }

    fn isolates_tenants(&self) -> bool {
        true
    }

    fn health_verified(&self) -> bool {
        true
    }

    fn lists_parked_tasks(&self) -> bool {
        true
    }

    fn save<'a>(&'a self, task: &'a Task) -> StoreFuture<'a, ()> {
        Box::pin(async move {
            if TenantContext::partition().is_empty() && self.default_active.load(Ordering::Acquire)
            {
                return self.default_partition.save(task).await;
            }
            let store = self.get_or_create_partition().await?;
            store.save(task).await
        })
    }

    fn get<'a>(&'a self, id: &'a TaskId) -> StoreFuture<'a, Option<Task>> {
        Box::pin(async move {
            if TenantContext::partition().is_empty() {
                return self.default_partition.get(id).await;
            }
            match self.get_existing_partition().await {
                Some(store) => store.get(id).await,
                None => Ok(None),
            }
        })
    }

    fn get_with_position<'a>(
        &'a self,
        id: &'a TaskId,
    ) -> StoreFuture<'a, Option<(Task, Option<u64>)>> {
        Box::pin(async move {
            if TenantContext::partition().is_empty() {
                return self.default_partition.get_with_position(id).await;
            }
            match self.get_existing_partition().await {
                Some(store) => store.get_with_position(id).await,
                None => Ok(None),
            }
        })
    }

    fn list<'a>(&'a self, params: &'a ListTasksParams) -> StoreFuture<'a, TaskListResponse> {
        Box::pin(async move {
            if TenantContext::partition().is_empty() {
                return self.default_partition.list(params).await;
            }
            match self.get_existing_partition().await {
                Some(store) => store.list(params).await,
                None => Ok(TaskListResponse::new(Vec::new())),
            }
        })
    }

    fn insert_if_absent<'a>(&'a self, task: &'a Task) -> StoreFuture<'a, bool> {
        Box::pin(async move {
            if TenantContext::partition().is_empty() && self.default_active.load(Ordering::Acquire)
            {
                return self.default_partition.insert_if_absent(task).await;
            }
            let store = self.get_or_create_partition().await?;
            store.insert_if_absent(task).await
        })
    }

    fn delete<'a>(&'a self, id: &'a TaskId) -> StoreFuture<'a, ()> {
        Box::pin(async move {
            if TenantContext::partition().is_empty() {
                return self.default_partition.delete(id).await;
            }
            match self.get_existing_partition().await {
                Some(store) => store.delete(id).await,
                None => Ok(()),
            }
        })
    }

    fn count(&self) -> StoreFuture<'_, u64> {
        Box::pin(async move {
            if TenantContext::partition().is_empty() {
                return self.default_partition.count().await;
            }
            match self.get_existing_partition().await {
                Some(store) => store.count().await,
                None => Ok(0),
            }
        })
    }

    fn save_artifact_delta<'a>(
        &'a self,
        task: &'a Task,
        delta: ArtifactDelta,
    ) -> StoreFuture<'a, ()> {
        Box::pin(async move {
            if TenantContext::partition().is_empty() && self.default_active.load(Ordering::Acquire)
            {
                return self
                    .default_partition
                    .save_artifact_delta(task, delta)
                    .await;
            }
            let store = self.get_or_create_partition().await?;
            store.save_artifact_delta(task, delta).await
        })
    }

    fn try_save_artifact_delta<'a>(
        &'a self,
        task: &'a Task,
        delta: ArtifactDelta,
    ) -> StoreFuture<'a, bool> {
        Box::pin(async move {
            if TenantContext::partition().is_empty() && self.default_active.load(Ordering::Acquire)
            {
                return self
                    .default_partition
                    .try_save_artifact_delta(task, delta)
                    .await;
            }
            let store = self.get_or_create_partition().await?;
            store.try_save_artifact_delta(task, delta).await
        })
    }

    fn save_status_delta<'a>(&'a self, task: &'a Task) -> StoreFuture<'a, ()> {
        Box::pin(async move {
            if TenantContext::partition().is_empty() && self.default_active.load(Ordering::Acquire)
            {
                return self.default_partition.save_status_delta(task).await;
            }
            let store = self.get_or_create_partition().await?;
            store.save_status_delta(task).await
        })
    }

    fn try_save_status_delta<'a>(&'a self, task: &'a Task) -> StoreFuture<'a, bool> {
        Box::pin(async move {
            if TenantContext::partition().is_empty() && self.default_active.load(Ordering::Acquire)
            {
                return self.default_partition.try_save_status_delta(task).await;
            }
            let store = self.get_or_create_partition().await?;
            store.try_save_status_delta(task).await
        })
    }

    fn save_appending_history<'a>(
        &'a self,
        task: &'a Task,
        messages: &'a [Message],
        limit: HistoryLimit,
    ) -> StoreFuture<'a, ()> {
        Box::pin(async move {
            if TenantContext::partition().is_empty() && self.default_active.load(Ordering::Acquire)
            {
                return self
                    .default_partition
                    .save_appending_history(task, messages, limit)
                    .await;
            }
            let store = self.get_or_create_partition().await?;
            store.save_appending_history(task, messages, limit).await
        })
    }

    fn parked_tasks<'a>(&'a self, after: Option<&'a ParkedTask>, limit: usize) -> ParkedPage<'a> {
        Box::pin(async move {
            let mut stores: Vec<(String, Arc<PartitionStore>)> = self
                .partitions
                .read()
                .await
                .iter()
                .map(|(partition, store)| (partition.clone(), Arc::clone(store)))
                .collect();
            stores.push((String::new(), Arc::clone(&self.default_partition)));
            stores.sort_unstable_by(|a, b| a.0.cmp(&b.0));

            let mut page = Vec::new();
            for (partition, store) in stores {
                if page.len() >= limit || after.is_some_and(|a| partition < a.partition) {
                    continue;
                }
                let within = after
                    .filter(|a| a.partition == partition)
                    .map(|a| ParkedTask {
                        partition: String::new(),
                        task_id: a.task_id.clone(),
                    });
                let found = store
                    .parked_tasks(within.as_ref(), limit - page.len())
                    .await?
                    .unwrap_or_default();
                for mut item in found {
                    item.partition.clone_from(&partition);
                    page.push(item);
                }
            }
            Ok(Some(page))
        })
    }

    fn erase_caller_partitions<'a>(&'a self, caller: &'a str) -> StoreFuture<'a, CallerErasure> {
        Box::pin(async move { Ok(Self::erase_caller(self, caller).await) })
    }

    fn export_caller<'a>(&'a self, caller: &'a str) -> StoreFuture<'a, Vec<ExportedTask>> {
        Box::pin(async move { Ok(Self::export_caller(self, caller).await) })
    }
}

impl EventLog for InMemoryTaskStore {
    fn append_event<'a>(
        &'a self,
        task_id: &'a TaskId,
        seq: u64,
        event: &'a StreamResponse,
    ) -> StoreFuture<'a, ()> {
        Box::pin(async move {
            if TenantContext::partition().is_empty() && self.default_active.load(Ordering::Acquire)
            {
                return self
                    .default_partition
                    .append_event(task_id, seq, event)
                    .await;
            }
            let store = self.get_or_create_partition().await?;
            store.append_event(task_id, seq, event).await
        })
    }

    fn last_event_seq<'a>(&'a self, task_id: &'a TaskId) -> StoreFuture<'a, u64> {
        Box::pin(async move {
            if TenantContext::partition().is_empty() {
                return self.default_partition.last_event_seq(task_id).await;
            }
            match self.get_existing_partition().await {
                Some(store) => store.last_event_seq(task_id).await,
                None => Ok(0),
            }
        })
    }

    fn read_events<'a>(
        &'a self,
        task_id: &'a TaskId,
        after_seq: u64,
        limit: usize,
    ) -> StoreFuture<'a, Vec<RecordedEvent>> {
        Box::pin(async move {
            if TenantContext::partition().is_empty() {
                return self
                    .default_partition
                    .read_events(task_id, after_seq, limit)
                    .await;
            }
            match self.get_existing_partition().await {
                Some(store) => store.read_events(task_id, after_seq, limit).await,
                None => Ok(Vec::new()),
            }
        })
    }

    fn earliest_event_seq<'a>(&'a self, task_id: &'a TaskId) -> StoreFuture<'a, Option<u64>> {
        Box::pin(async move {
            if TenantContext::partition().is_empty() {
                return self.default_partition.earliest_event_seq(task_id).await;
            }
            match self.get_existing_partition().await {
                Some(store) => store.earliest_event_seq(task_id).await,
                None => Ok(None),
            }
        })
    }

    fn trim_event_log<'a>(&'a self, task_id: &'a TaskId, below: u64) -> StoreFuture<'a, u64> {
        Box::pin(async move {
            if TenantContext::partition().is_empty() {
                return self.default_partition.trim_event_log(task_id, below).await;
            }
            match self.get_existing_partition().await {
                Some(store) => store.trim_event_log(task_id, below).await,
                None => Ok(0),
            }
        })
    }

    fn hold_events(&self, task_id: &TaskId, after: u64) -> Option<EventHold> {
        let partition = TenantContext::partition();
        if partition.is_empty() {
            return self.default_partition.hold_events(task_id, after);
        }
        let holds = self.partition_holds().get(&partition).cloned();
        holds.map(|holds| holds.hold(task_id, after))
    }
}

impl IdempotencyStore for InMemoryTaskStore {
    fn claim_idempotency_key<'a>(
        &'a self,
        key: &'a str,
        message_id: &'a MessageId,
        task_id: &'a TaskId,
    ) -> StoreFuture<'a, IdempotencyClaim> {
        Box::pin(async move {
            if TenantContext::partition().is_empty() && self.default_active.load(Ordering::Acquire)
            {
                return self
                    .default_partition
                    .claim_idempotency_key(key, message_id, task_id)
                    .await;
            }
            let store = self.get_or_create_partition().await?;
            store.claim_idempotency_key(key, message_id, task_id).await
        })
    }

    fn claim_idempotency_key_for<'a>(
        &'a self,
        key: &'a str,
        message_id: &'a MessageId,
        task_id: &'a TaskId,
        fingerprint: &'a RequestFingerprint,
    ) -> StoreFuture<'a, IdempotencyClaim> {
        Box::pin(async move {
            if TenantContext::partition().is_empty() && self.default_active.load(Ordering::Acquire)
            {
                return self
                    .default_partition
                    .claim_idempotency_key_for(key, message_id, task_id, fingerprint)
                    .await;
            }
            let store = self.get_or_create_partition().await?;
            store
                .claim_idempotency_key_for(key, message_id, task_id, fingerprint)
                .await
        })
    }

    fn binds_request_content(&self) -> bool {
        true
    }

    fn commit_idempotency_key<'a>(
        &'a self,
        key: &'a str,
        task_id: &'a TaskId,
    ) -> StoreFuture<'a, bool> {
        Box::pin(async move {
            if TenantContext::partition().is_empty() {
                return self
                    .default_partition
                    .commit_idempotency_key(key, task_id)
                    .await;
            }
            match self.get_existing_partition().await {
                Some(store) => store.commit_idempotency_key(key, task_id).await,
                None => Ok(false),
            }
        })
    }

    fn release_idempotency_key<'a>(&'a self, key: &'a str) -> StoreFuture<'a, ()> {
        Box::pin(async move {
            if TenantContext::partition().is_empty() {
                return self.default_partition.release_idempotency_key(key).await;
            }
            match self.get_existing_partition().await {
                Some(store) => store.release_idempotency_key(key).await,
                None => Ok(()),
            }
        })
    }

    fn release_idempotency_key_for<'a>(
        &'a self,
        key: &'a str,
        task_id: &'a TaskId,
    ) -> StoreFuture<'a, ()> {
        Box::pin(async move {
            if TenantContext::partition().is_empty() {
                return self
                    .default_partition
                    .release_idempotency_key_for(key, task_id)
                    .await;
            }
            match self.get_existing_partition().await {
                Some(store) => store.release_idempotency_key_for(key, task_id).await,
                None => Ok(()),
            }
        })
    }

    fn idempotency_holder<'a>(
        &'a self,
        key: &'a str,
    ) -> StoreFuture<'a, Option<IdempotencyHolder>> {
        Box::pin(async move {
            if TenantContext::partition().is_empty() {
                return self.default_partition.idempotency_holder(key).await;
            }
            match self.get_existing_partition().await {
                Some(store) => store.idempotency_holder(key).await,
                None => Ok(None),
            }
        })
    }
}

impl TaskStore for InMemoryTaskStore {
    fn event_log(&self) -> Option<&dyn EventLog> {
        Some(self)
    }

    fn idempotency_store(&self) -> Option<&dyn IdempotencyStore> {
        Some(self)
    }
}
