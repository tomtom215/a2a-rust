// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Decomposed task storage traits with explicit capabilities and zero silent
//! degradation.
//!
//! Task persistence is separated into cohesive, object-safe traits:
//!
//! - [`TaskRepository`] — task snapshot CRUD, atomic compare-and-set / delta
//!   writes, and backend health / durability metadata.
//! - [`EventLog`] — explicit per-task ordered event log (all five core log
//!   operations are required, preventing silent drops or missing bounds).
//! - [`IdempotencyStore`] — explicit atomic idempotency key store (all four
//!   core claim/commit/release/holder operations are required, with request
//!   fingerprint binding).
//! - [`EventBus`] — pluggable cross-replica subscription
//!   wakeup bus decoupling live fanout from PostgreSQL `LISTEN`/`NOTIFY`.
//! - [`ArtifactBlobStore`](super::ArtifactBlobStore) — pluggable object-storage
//!   offload for large binary artifact parts.
//!
//! Backends that implement only a subset of these concerns can be composed
//! cleanly with [`CompositeTaskStore`] or wired directly onto
//! [`RequestHandlerBuilder`](crate::RequestHandlerBuilder).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::message::{Message, MessageId};
use a2a_protocol_types::params::ListTasksParams;
use a2a_protocol_types::responses::TaskListResponse;
use a2a_protocol_types::task::{Task, TaskId};

use super::caller_keys::{CallerErasure, ExportedTask};
use super::capability::Durability;
use super::claim::TurnClaimStore;
use super::database::StoreDatabase;
use super::event_bus::EventBus;
use super::holds::EventHold;
use super::task_store::{
    ArtifactDelta, HistoryLimit, IdempotencyClaim, IdempotencyHolder, ParkedPage, ParkedTask,
    RecordedEvent, RequestFingerprint, TaskStore,
};

/// Boxed future returned by decomposed storage trait methods.
pub type StoreFuture<'a, T> = Pin<Box<dyn Future<Output = A2aResult<T>> + Send + 'a>>;

// ── TaskRepository ────────────────────────────────────────────────────────────

/// Core task snapshot repository: CRUD, atomic delta/CAS persistence, health,
/// and tenant/caller lifecycle metadata.
///
/// Intentionally excludes event logging ([`EventLog`]), idempotency key storage
/// ([`IdempotencyStore`]), and cross-replica wakeups ([`EventBus`]) so custom
/// backends never inherit silently degrading defaults for capabilities they do
/// not implement.
pub trait TaskRepository: Send + Sync + 'static {
    /// Saves (creates or updates) a task.
    ///
    /// Shipped stores atomically refuse writes that would move a stored
    /// terminal task to another state via
    /// [`TerminalStateConflict`](crate::store::TerminalStateConflict).
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) on storage
    /// failure or terminal-state conflict.
    fn save<'a>(&'a self, task: &'a Task) -> StoreFuture<'a, ()>;

    /// Retrieves a task by its ID, returning `Ok(None)` if absent.
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) on storage
    /// failure.
    fn get<'a>(&'a self, id: &'a TaskId) -> StoreFuture<'a, Option<Task>>;

    /// Retrieves a task together with the event-log sequence position its
    /// stored snapshot reflects, if tracked by the backend.
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) on storage
    /// failure.
    #[allow(clippy::type_complexity)]
    fn get_with_position<'a>(
        &'a self,
        id: &'a TaskId,
    ) -> StoreFuture<'a, Option<(Task, Option<u64>)>> {
        Box::pin(async move { Ok(self.get(id).await?.map(|task| (task, None))) })
    }

    /// Lists tasks matching `params`, ordered by status timestamp descending.
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) on storage
    /// failure.
    fn list<'a>(&'a self, params: &'a ListTasksParams) -> StoreFuture<'a, TaskListResponse>;

    /// Atomically inserts `task` only if no task with the same ID exists.
    ///
    /// Returns `Ok(true)` if inserted or `Ok(false)` if already present.
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) on storage
    /// failure.
    fn insert_if_absent<'a>(&'a self, task: &'a Task) -> StoreFuture<'a, bool>;

    /// Deletes a task by its ID.
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) on storage
    /// failure.
    fn delete<'a>(&'a self, id: &'a TaskId) -> StoreFuture<'a, ()>;

    /// Returns the total number of tasks in the active partition.
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) on storage
    /// failure.
    fn count(&self) -> StoreFuture<'_, u64> {
        Box::pin(async { Ok(0) })
    }

    /// Probes whether the backend can accept writes right now.
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) when
    /// unreachable or read-only.
    fn health(&self) -> StoreFuture<'_, ()> {
        Box::pin(async move { self.count().await.map(|_| ()) })
    }

    /// Whether [`health`](Self::health) actively verifies backend reachability.
    fn health_verified(&self) -> bool {
        false
    }

    /// Lists tasks parked at `input-required` or `auth-required` across all
    /// partitions in `(partition, id)` order after `after`, up to `limit`.
    ///
    /// Returns `Ok(None)` when the backend does not index parked tasks.
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) on storage
    /// failure.
    fn parked_tasks<'a>(&'a self, after: Option<&'a ParkedTask>, limit: usize) -> ParkedPage<'a> {
        let _ = (after, limit);
        Box::pin(async { Ok(None) })
    }

    /// Whether [`parked_tasks`](Self::parked_tasks) lists parked tasks instead
    /// of returning `Ok(None)`.
    fn lists_parked_tasks(&self) -> bool {
        false
    }

    /// Whether this repository partitions all stored records by
    /// [`TenantContext::partition`](crate::store::TenantContext::partition).
    ///
    /// Defaults to `false` (fail-closed for custom stores). All bundled stores
    /// partition natively and return `true`.
    fn isolates_tenants(&self) -> bool {
        false
    }

    /// OpenTelemetry database metadata for tracing spans, if backed by a
    /// database.
    fn database(&self) -> Option<StoreDatabase> {
        None
    }

    /// Shared turn-claim store for multi-replica fencing, if supported.
    fn turn_claims(&self) -> Option<Arc<dyn TurnClaimStore>> {
        None
    }

    /// Adopts the handler's metrics handle unless the store was given its own.
    fn adopt_metrics(&self, metrics: &crate::metrics::MetricsHandle) {
        let _ = metrics;
    }

    /// Whether state lives strictly inside the current process.
    fn is_process_local(&self) -> bool {
        false
    }

    /// Durability guarantee of stored task snapshots.
    fn durability(&self) -> Durability {
        Durability::from_process_local(self.is_process_local())
    }

    /// Whether task payload content is authenticated-encrypted at rest.
    fn seals_content(&self) -> bool {
        false
    }

    /// Persists an incremental artifact change already applied to `task`.
    ///
    /// Defaults to [`save`](Self::save).
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) on storage
    /// failure or terminal-state conflict.
    fn save_artifact_delta<'a>(
        &'a self,
        task: &'a Task,
        delta: ArtifactDelta,
    ) -> StoreFuture<'a, ()> {
        let _ = delta;
        self.save(task)
    }

    /// Persists a status-only change already applied to `task`.
    ///
    /// Defaults to [`save`](Self::save).
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) on storage
    /// failure or terminal-state conflict.
    fn save_status_delta<'a>(&'a self, task: &'a Task) -> StoreFuture<'a, ()> {
        self.save(task)
    }

    /// Attempts an in-place artifact delta without rewriting unchanged parts.
    ///
    /// Returns `Ok(true)` if applied in place or `Ok(false)` when the caller
    /// should fall back to [`save`](Self::save).
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) on storage
    /// failure or terminal-state conflict.
    fn try_save_artifact_delta<'a>(
        &'a self,
        _task: &'a Task,
        _delta: ArtifactDelta,
    ) -> StoreFuture<'a, bool> {
        Box::pin(async move { Ok(false) })
    }

    /// Attempts an in-place status delta without rewriting unchanged parts.
    ///
    /// Returns `Ok(true)` if applied in place or `Ok(false)` when the caller
    /// should fall back to [`save`](Self::save).
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) on storage
    /// failure or terminal-state conflict.
    fn try_save_status_delta<'a>(&'a self, _task: &'a Task) -> StoreFuture<'a, bool> {
        Box::pin(async move { Ok(false) })
    }

    /// Persists `task` while appending `messages` to its stored history and
    /// enforcing `limit`.
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) on storage
    /// failure, terminal-state conflict, or continuation CAS conflict.
    fn save_appending_history<'a>(
        &'a self,
        task: &'a Task,
        messages: &'a [Message],
        limit: HistoryLimit,
    ) -> StoreFuture<'a, ()> {
        Box::pin(async move {
            let stored = if let Some(cas) = crate::store::applied::current_continuation_cas() {
                let Some((existing, pos)) = self.get_with_position(&task.id).await? else {
                    return Err(crate::store::applied::ContinuationCas::conflict_error(
                        &task.id,
                    ));
                };
                if crate::store::terminal::refuses_write(existing.status.state, task.status.state) {
                    return Err(crate::store::TerminalStateConflict::new(
                        task.id.clone(),
                        existing.status.state,
                        task.status.state,
                    )
                    .into_error());
                }
                let last_msg = existing
                    .history
                    .as_deref()
                    .and_then(|h| h.last())
                    .map(|m| m.id.0.as_str());
                if !cas.matches_stored(&existing.status.state.to_string(), pos, last_msg) {
                    return Err(crate::store::applied::ContinuationCas::conflict_error(
                        &task.id,
                    ));
                }
                Some(existing)
            } else {
                self.get(&task.id).await?
            };
            let mut history = stored.and_then(|s| s.history).unwrap_or_default();
            history.extend_from_slice(messages);
            limit.trim(&mut history);
            let mut merged = task.clone();
            merged.history = Some(history);
            self.save(&merged).await
        })
    }

    /// Removes every caller-isolated partition belonging to `caller` across
    /// all tenants.
    ///
    /// # Errors
    ///
    /// Returns `unsupported_operation` if the backend does not support caller
    /// erasure, or a storage error.
    fn erase_caller_partitions<'a>(&'a self, _caller: &'a str) -> StoreFuture<'a, CallerErasure> {
        Box::pin(async {
            Err(a2a_protocol_types::error::A2aError::unsupported_operation(
                "this task repository does not support caller partition erasure",
            ))
        })
    }

    /// Exports all tasks stored in `caller`'s isolated partitions across every
    /// tenant.
    ///
    /// # Errors
    ///
    /// Returns `unsupported_operation` if the backend does not support caller
    /// export, or a storage error.
    fn export_caller<'a>(&'a self, _caller: &'a str) -> StoreFuture<'a, Vec<ExportedTask>> {
        Box::pin(async {
            Err(a2a_protocol_types::error::A2aError::unsupported_operation(
                "this task repository does not support caller data export",
            ))
        })
    }
}

// ── EventLog ──────────────────────────────────────────────────────────────────

/// Explicit per-task ordered event log for durable replay and `Last-Event-ID`
/// stream resumption.
///
/// Every core operation (`append_event`, `last_event_seq`, `read_events`,
/// `earliest_event_seq`, `trim_event_log`) is required so no implementation
/// can silently drop events or omit truncation bounds.
pub trait EventLog: Send + Sync + 'static {
    /// Idempotently appends `event` at 1-based position `seq` in `task_id`'s
    /// log.
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) on storage
    /// failure.
    fn append_event<'a>(
        &'a self,
        task_id: &'a TaskId,
        seq: u64,
        event: &'a StreamResponse,
    ) -> StoreFuture<'a, ()>;

    /// Returns the highest sequence position recorded for `task_id`, or `0` if
    /// empty.
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) on storage
    /// failure.
    fn last_event_seq<'a>(&'a self, task_id: &'a TaskId) -> StoreFuture<'a, u64>;

    /// Reads up to `limit` recorded events strictly after `after_seq`, ordered
    /// by sequence ascending.
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) on storage
    /// failure.
    fn read_events<'a>(
        &'a self,
        task_id: &'a TaskId,
        after_seq: u64,
        limit: usize,
    ) -> StoreFuture<'a, Vec<RecordedEvent>>;

    /// Returns the lowest sequence position still retained for `task_id`, or
    /// `Ok(None)` when the log holds no events (or cannot report a lower bound).
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) on storage
    /// failure.
    fn earliest_event_seq<'a>(&'a self, task_id: &'a TaskId) -> StoreFuture<'a, Option<u64>>;

    /// Drops events with sequence `< below` for `task_id` and returns how many
    /// were deleted.
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) on storage
    /// failure.
    fn trim_event_log<'a>(&'a self, task_id: &'a TaskId, below: u64) -> StoreFuture<'a, u64>;

    /// Whether a replay starting strictly after `after_seq` can be served
    /// without a truncation gap.
    ///
    /// # Errors
    ///
    /// Propagates any [`earliest_event_seq`](Self::earliest_event_seq) error.
    fn event_log_covers<'a>(
        &'a self,
        task_id: &'a TaskId,
        after_seq: u64,
    ) -> StoreFuture<'a, bool> {
        Box::pin(async move {
            Ok(self
                .earliest_event_seq(task_id)
                .await?
                .is_none_or(|earliest| earliest <= after_seq.saturating_add(1)))
        })
    }

    /// Places a temporary retention hold on events after `after` for an active
    /// slow stream. Unbounded logs (such as SQL backends) return `None`.
    fn hold_events(&self, _task_id: &TaskId, _after: u64) -> Option<EventHold> {
        None
    }
}

// ── IdempotencyStore ──────────────────────────────────────────────────────────

/// Explicit atomic idempotency key store preventing duplicate message
/// execution across retries and replicas.
///
/// All core operations (`claim_idempotency_key_for`, `commit_idempotency_key`,
/// `release_idempotency_key_for`, `idempotency_holder`) are required so no
/// implementation can silently skip commit leases, task-fenced rollbacks, or
/// fingerprint checks.
pub trait IdempotencyStore: Send + Sync + 'static {
    /// Atomically claims `key` for `(message_id, task_id)` bound to
    /// `fingerprint`.
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) on storage
    /// failure.
    fn claim_idempotency_key_for<'a>(
        &'a self,
        key: &'a str,
        message_id: &'a MessageId,
        task_id: &'a TaskId,
        fingerprint: &'a RequestFingerprint,
    ) -> StoreFuture<'a, IdempotencyClaim>;

    /// Atomically claims `key` for `(message_id, task_id)` without a request
    /// content fingerprint.
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) on storage
    /// failure.
    fn claim_idempotency_key<'a>(
        &'a self,
        key: &'a str,
        message_id: &'a MessageId,
        task_id: &'a TaskId,
    ) -> StoreFuture<'a, IdempotencyClaim>;

    /// Whether [`claim_idempotency_key_for`](Self::claim_idempotency_key_for)
    /// persists and verifies request content fingerprints. Defaults to `true`.
    fn binds_request_content(&self) -> bool {
        true
    }

    /// Marks a pending claim for `(key, task_id)` as durably committed.
    ///
    /// Returns `Ok(true)` if `(key, task_id)` still holds the claim, or
    /// `Ok(false)` if a pending lease expired and another writer took over.
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) on storage
    /// failure.
    fn commit_idempotency_key<'a>(
        &'a self,
        key: &'a str,
        task_id: &'a TaskId,
    ) -> StoreFuture<'a, bool>;

    /// Releases `key` unconditionally.
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) on storage
    /// failure.
    fn release_idempotency_key<'a>(&'a self, key: &'a str) -> StoreFuture<'a, ()>;

    /// Releases `key` only if it is currently held for `task_id`.
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) on storage
    /// failure.
    fn release_idempotency_key_for<'a>(
        &'a self,
        key: &'a str,
        task_id: &'a TaskId,
    ) -> StoreFuture<'a, ()>;

    /// Reads the current holder of `key` without claiming it.
    ///
    /// # Errors
    ///
    /// Returns an [`A2aError`](a2a_protocol_types::error::A2aError) on storage
    /// failure.
    fn idempotency_holder<'a>(&'a self, key: &'a str)
    -> StoreFuture<'a, Option<IdempotencyHolder>>;
}

// ── CompositeTaskStore ────────────────────────────────────────────────────────

/// Composes separate [`TaskRepository`], optional [`EventLog`], optional
/// [`IdempotencyStore`], and optional [`EventBus`] backends into a single
/// [`TaskStore`].
///
/// Enables polyglot deployments (for example `DynamoDB` task snapshots +
/// Redis idempotency + NATS `JetStream` event bus) without requiring any single
/// adapter to implement unrelated traits.
pub struct CompositeTaskStore {
    repository: Arc<dyn TaskRepository>,
    event_log: Option<Arc<dyn EventLog>>,
    idempotency: Option<Arc<dyn IdempotencyStore>>,
    event_bus: Option<Arc<dyn EventBus>>,
}

impl std::fmt::Debug for CompositeTaskStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompositeTaskStore")
            .field("has_event_log", &self.event_log.is_some())
            .field("has_idempotency", &self.idempotency.is_some())
            .field("has_event_bus", &self.event_bus.is_some())
            .finish_non_exhaustive()
    }
}

impl CompositeTaskStore {
    /// Creates a composite store backed solely by `repository` (no event log,
    /// no idempotency store, no event bus).
    #[must_use]
    pub fn new(repository: impl TaskRepository) -> Self {
        Self::from_arc(Arc::new(repository))
    }

    /// Creates a composite store from an already-shared [`TaskRepository`].
    #[must_use]
    pub fn from_arc(repository: Arc<dyn TaskRepository>) -> Self {
        Self {
            repository,
            event_log: None,
            idempotency: None,
            event_bus: None,
        }
    }

    /// Attaches an explicit [`EventLog`] backend.
    #[must_use]
    pub fn with_event_log(mut self, log: impl EventLog) -> Self {
        self.event_log = Some(Arc::new(log));
        self
    }

    /// Attaches a shared [`EventLog`] backend.
    #[must_use]
    pub fn with_event_log_arc(mut self, log: Arc<dyn EventLog>) -> Self {
        self.event_log = Some(log);
        self
    }

    /// Attaches an explicit [`IdempotencyStore`] backend.
    #[must_use]
    pub fn with_idempotency_store(mut self, store: impl IdempotencyStore) -> Self {
        self.idempotency = Some(Arc::new(store));
        self
    }

    /// Attaches a shared [`IdempotencyStore`] backend.
    #[must_use]
    pub fn with_idempotency_store_arc(mut self, store: Arc<dyn IdempotencyStore>) -> Self {
        self.idempotency = Some(store);
        self
    }

    /// Attaches an explicit [`EventBus`] backend.
    #[must_use]
    pub fn with_event_bus(mut self, bus: impl EventBus) -> Self {
        self.event_bus = Some(Arc::new(bus));
        self
    }

    /// Attaches a shared [`EventBus`] backend.
    #[must_use]
    pub fn with_event_bus_arc(mut self, bus: Arc<dyn EventBus>) -> Self {
        self.event_bus = Some(bus);
        self
    }
}

impl TaskRepository for CompositeTaskStore {
    fn save<'a>(&'a self, task: &'a Task) -> StoreFuture<'a, ()> {
        self.repository.save(task)
    }

    fn get<'a>(&'a self, id: &'a TaskId) -> StoreFuture<'a, Option<Task>> {
        self.repository.get(id)
    }

    fn get_with_position<'a>(
        &'a self,
        id: &'a TaskId,
    ) -> StoreFuture<'a, Option<(Task, Option<u64>)>> {
        self.repository.get_with_position(id)
    }

    fn list<'a>(&'a self, params: &'a ListTasksParams) -> StoreFuture<'a, TaskListResponse> {
        self.repository.list(params)
    }

    fn insert_if_absent<'a>(&'a self, task: &'a Task) -> StoreFuture<'a, bool> {
        self.repository.insert_if_absent(task)
    }

    fn delete<'a>(&'a self, id: &'a TaskId) -> StoreFuture<'a, ()> {
        self.repository.delete(id)
    }

    fn count(&self) -> StoreFuture<'_, u64> {
        self.repository.count()
    }

    fn health(&self) -> StoreFuture<'_, ()> {
        self.repository.health()
    }

    fn health_verified(&self) -> bool {
        self.repository.health_verified()
    }

    fn parked_tasks<'a>(&'a self, after: Option<&'a ParkedTask>, limit: usize) -> ParkedPage<'a> {
        self.repository.parked_tasks(after, limit)
    }

    fn lists_parked_tasks(&self) -> bool {
        self.repository.lists_parked_tasks()
    }

    fn isolates_tenants(&self) -> bool {
        self.repository.isolates_tenants()
    }

    fn database(&self) -> Option<StoreDatabase> {
        self.repository.database()
    }

    fn turn_claims(&self) -> Option<Arc<dyn TurnClaimStore>> {
        self.repository.turn_claims()
    }

    fn adopt_metrics(&self, metrics: &crate::metrics::MetricsHandle) {
        self.repository.adopt_metrics(metrics);
    }

    fn is_process_local(&self) -> bool {
        self.repository.is_process_local()
    }

    fn durability(&self) -> Durability {
        self.repository.durability()
    }

    fn seals_content(&self) -> bool {
        self.repository.seals_content()
    }

    fn save_artifact_delta<'a>(
        &'a self,
        task: &'a Task,
        delta: ArtifactDelta,
    ) -> StoreFuture<'a, ()> {
        self.repository.save_artifact_delta(task, delta)
    }

    fn save_status_delta<'a>(&'a self, task: &'a Task) -> StoreFuture<'a, ()> {
        self.repository.save_status_delta(task)
    }

    fn try_save_artifact_delta<'a>(
        &'a self,
        task: &'a Task,
        delta: ArtifactDelta,
    ) -> StoreFuture<'a, bool> {
        self.repository.try_save_artifact_delta(task, delta)
    }

    fn try_save_status_delta<'a>(&'a self, task: &'a Task) -> StoreFuture<'a, bool> {
        self.repository.try_save_status_delta(task)
    }

    fn save_appending_history<'a>(
        &'a self,
        task: &'a Task,
        messages: &'a [Message],
        limit: HistoryLimit,
    ) -> StoreFuture<'a, ()> {
        self.repository
            .save_appending_history(task, messages, limit)
    }

    fn erase_caller_partitions<'a>(&'a self, caller: &'a str) -> StoreFuture<'a, CallerErasure> {
        self.repository.erase_caller_partitions(caller)
    }

    fn export_caller<'a>(&'a self, caller: &'a str) -> StoreFuture<'a, Vec<ExportedTask>> {
        self.repository.export_caller(caller)
    }
}

impl TaskStore for CompositeTaskStore {
    fn event_log(&self) -> Option<&dyn EventLog> {
        self.event_log.as_deref()
    }

    fn idempotency_store(&self) -> Option<&dyn IdempotencyStore> {
        self.idempotency.as_deref()
    }

    fn event_bus(&self) -> Option<&dyn EventBus> {
        self.event_bus.as_deref()
    }
}
