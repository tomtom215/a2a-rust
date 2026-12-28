// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Task persistence facade and in-memory implementation.
//!
//! Storage capabilities are decomposed into explicit object-safe traits in
//! [`crate::store::traits`]:
//! - [`TaskRepository`] — task snapshot CRUD, atomic delta/CAS updates, and
//!   backend lifecycle metadata.
//! - [`EventLog`] — per-task ordered event log for replay and resumption.
//! - [`IdempotencyStore`] — atomic fingerprint-bound idempotency keys.
//! - [`EventBus`] — pluggable cross-replica subscription wakeup bus.
//! - [`ArtifactBlobStore`](crate::store::ArtifactBlobStore) — pluggable object
//!   storage offload for large binary artifact parts.
//!
//! [`TaskStore`] composes [`TaskRepository`] with optional explicit accessors
//! to [`EventLog`], [`IdempotencyStore`], and [`EventBus`], eliminating silent
//! degradation from unused default methods.

pub(crate) mod in_memory;

use a2a_protocol_types::task::TaskId;

pub use in_memory::InMemoryTaskStore;
pub(crate) use in_memory::TaskBudget;

mod config;
mod history;
pub(crate) mod parked;
mod records;

pub use config::{
    DEFAULT_IDEMPOTENCY_KEY_TTL, DEFAULT_MAX_EVENTS_PER_TASK, DEFAULT_MAX_IDEMPOTENCY_KEYS,
    DEFAULT_MAX_PAGE_SIZE, TaskStoreConfig, TenantStoreConfig,
};
pub use history::HistoryLimit;
pub(crate) use history::TASK_HISTORY_LIMIT;
#[cfg(test)]
pub(crate) use history::{MAX_TASK_HISTORY_BYTES, MAX_TASK_HISTORY_MESSAGES};
pub use parked::{ParkedPage, ParkedTask};
mod fingerprint;
pub use fingerprint::RequestFingerprint;
pub use records::{
    ArtifactDelta, DEFAULT_IDEMPOTENCY_PENDING_LEASE, IdempotencyClaim, IdempotencyHolder,
    RecordedEvent,
};

use super::event_bus::EventBus;
use super::traits::{EventLog, IdempotencyStore, TaskRepository};

/// Unified task storage facade combining a [`TaskRepository`] with explicit
/// optional [`EventLog`], [`IdempotencyStore`], and [`EventBus`] capabilities.
///
/// Custom storage backends should implement [`TaskRepository`] and only the
/// additional capability traits they genuinely support, either implementing
/// `TaskStore` to expose them or composing separate backends through
/// [`CompositeTaskStore`](crate::store::CompositeTaskStore) /
/// [`RequestHandlerBuilder::with_task_repository`](crate::RequestHandlerBuilder::with_task_repository).
///
/// # Example
///
/// ```rust
/// use a2a_protocol_types::error::A2aResult;
/// use a2a_protocol_types::params::ListTasksParams;
/// use a2a_protocol_types::responses::TaskListResponse;
/// use a2a_protocol_types::task::{Task, TaskId};
/// use a2a_protocol_server::store::{StoreFuture, TaskRepository, TaskStore};
///
/// struct NullStore;
///
/// impl TaskRepository for NullStore {
///     fn save<'a>(&'a self, _task: &'a Task) -> StoreFuture<'a, ()> {
///         Box::pin(async { Ok(()) })
///     }
///     fn get<'a>(&'a self, _id: &'a TaskId) -> StoreFuture<'a, Option<Task>> {
///         Box::pin(async { Ok(None) })
///     }
///     fn list<'a>(&'a self, _params: &'a ListTasksParams) -> StoreFuture<'a, TaskListResponse> {
///         Box::pin(async { Ok(TaskListResponse::new(vec![])) })
///     }
///     fn insert_if_absent<'a>(&'a self, _task: &'a Task) -> StoreFuture<'a, bool> {
///         Box::pin(async { Ok(true) })
///     }
///     fn delete<'a>(&'a self, _id: &'a TaskId) -> StoreFuture<'a, ()> {
///         Box::pin(async { Ok(()) })
///     }
/// }
///
/// impl TaskStore for NullStore {}
/// ```
pub trait TaskStore: TaskRepository {
    /// Returns this store's per-task [`EventLog`], if supported.
    fn event_log(&self) -> Option<&dyn EventLog> {
        None
    }

    /// Returns this store's atomic [`IdempotencyStore`], if supported.
    fn idempotency_store(&self) -> Option<&dyn IdempotencyStore> {
        None
    }

    /// Returns this store's built-in [`EventBus`] for live subscription
    /// wakeups, if configured (for example PostgreSQL `LISTEN`/`NOTIFY`).
    fn event_bus(&self) -> Option<&dyn EventBus> {
        None
    }

    /// Whether this store provides an [`EventLog`].
    ///
    /// Derived directly from [`event_log`](Self::event_log); implementors
    /// should not override this method.
    #[must_use]
    fn supports_event_log(&self) -> bool {
        self.event_log().is_some()
    }

    /// Whether this store provides an [`IdempotencyStore`].
    ///
    /// Derived directly from [`idempotency_store`](Self::idempotency_store);
    /// implementors should not override this method.
    #[must_use]
    fn supports_idempotency(&self) -> bool {
        self.idempotency_store().is_some()
    }

    /// Whether this store's [`IdempotencyStore`] persists and verifies request
    /// content fingerprints.
    ///
    /// Derived directly from [`idempotency_store`](Self::idempotency_store);
    /// implementors should not override this method.
    #[must_use]
    fn binds_request_content(&self) -> bool {
        self.idempotency_store()
            .is_some_and(IdempotencyStore::binds_request_content)
    }

    /// Registers a wakeup watch on this store's [`EventBus`] scoped to the
    /// current [`TenantContext::partition`](crate::store::TenantContext::partition).
    ///
    /// Derived directly from [`event_bus`](Self::event_bus); implementors
    /// should not override this method.
    #[must_use]
    fn watch_event_log(&self, task_id: &TaskId) -> Option<crate::store::LogWatch> {
        self.event_bus()
            .and_then(|bus| bus.watch(&crate::store::TenantContext::partition(), task_id))
    }
}

#[cfg(test)]
mod sql_append_tests;
/// Tests for the default `count` implementation on `TaskRepository`.
#[cfg(test)]
mod tests;
