// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Pluggable cross-replica event wakeup bus decoupling `SubscribeToTask`
//! fanout from any specific database transport.
//!
//! Implement [`EventBus`] to back cross-replica subscription wakeups with
//! Redis Streams / `PubSub`, NATS `JetStream`, Kafka, SNS/SQS, or any internal
//! broker without pulling vendor dependencies into the core server crate.
//!
//! Two adapters ship in-tree:
//! - [`InMemoryEventBus`] — zero-dependency in-process wakeup registry for
//!   single-node deployments and tests.
//! - `PostgresEventBus` (feature `postgres`) — 64-shard `LISTEN`/`NOTIFY`
//!   adapter over a PostgreSQL pool or direct connection.

use std::future::Future;
use std::pin::Pin;

use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::task::TaskId;

use super::log_wake::{LogWakers, LogWatch, key};

/// Boxed future returned by [`EventBus::publish`].
pub type EventBusFuture<'a> = Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>>;

/// Pluggable wakeup bus notifying waiting subscribers when a task's event log
/// or terminal state changes.
///
/// A wake is a hint to re-read durable storage, never the sole carrier of
/// state: if a broker drops a notification, subscribers still fall back to
/// bounded polling and recover cleanly.
///
/// # Registration ordering
///
/// [`watch`](Self::watch) MUST register interest synchronously before
/// returning, not lazily on first poll. Subscribers register the watch, read
/// the durable store, and only then await the returned [`LogWatch`], ensuring
/// notifications emitted between the read and the await are never lost.
pub trait EventBus: Send + Sync + 'static {
    /// Announces that `task_id` in `partition` recorded a new event or state
    /// transition (optionally at event-log sequence `seq`).
    ///
    /// # Errors
    ///
    /// Returns an error if the underlying broker rejects the publication;
    /// callers treat publication errors as non-fatal because durable storage
    /// remains the source of truth.
    fn publish<'a>(
        &'a self,
        partition: &'a str,
        task_id: &'a TaskId,
        seq: Option<u64>,
    ) -> EventBusFuture<'a>;

    /// Synchronously registers a one-shot wakeup watch for `(partition, task_id)`.
    ///
    /// Returns `None` when this bus cannot watch the key (for example when a
    /// key exceeds the backend's payload bound or no runtime is active).
    fn watch(&self, partition: &str, task_id: &TaskId) -> Option<LogWatch>;

    /// Whether notifications published on this bus reach only the current
    /// process. Defaults to `false`.
    fn is_process_local(&self) -> bool {
        false
    }
}

/// Process-local [`EventBus`] backed by sharded in-process wakers.
///
/// Suitable for single-node deployments, embedded servers, and tests where
/// publishers and subscribers share one process.
#[derive(Debug, Clone)]
pub struct InMemoryEventBus {
    wakers: LogWakers,
}

impl Default for InMemoryEventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryEventBus {
    /// Creates a new in-process event bus.
    #[must_use]
    pub fn new() -> Self {
        Self {
            wakers: LogWakers::new(),
        }
    }

    /// Triggers a resync wake for every currently waiting subscriber.
    pub fn resync_all(&self) {
        self.wakers.resync();
    }
}

impl EventBus for InMemoryEventBus {
    fn publish<'a>(
        &'a self,
        partition: &'a str,
        task_id: &'a TaskId,
        _seq: Option<u64>,
    ) -> EventBusFuture<'a> {
        if let Some(k) = key(partition, &task_id.0) {
            self.wakers.notify(&k);
        }
        Box::pin(async { Ok(()) })
    }

    fn watch(&self, partition: &str, task_id: &TaskId) -> Option<LogWatch> {
        let k = key(partition, &task_id.0)?;
        Some(self.wakers.watch(k))
    }

    fn is_process_local(&self) -> bool {
        true
    }
}

/// PostgreSQL 64-shard `LISTEN`/`NOTIFY` [`EventBus`] adapter.
///
/// Wraps the server's lazy sharded `LISTEN`/`NOTIFY` engine so PostgreSQL
/// notifications plug into the same [`EventBus`] interface as external
/// brokers.
#[cfg(feature = "postgres")]
#[derive(Debug, Clone)]
pub struct PostgresEventBus {
    pool: sqlx::postgres::PgPool,
    notify: std::sync::Arc<super::log_notify::LogNotify>,
}

#[cfg(feature = "postgres")]
impl PostgresEventBus {
    /// Creates a PostgreSQL event bus over `pool` using `listen` for its
    /// `LISTEN` connection strategy.
    #[must_use]
    pub fn new(pool: sqlx::postgres::PgPool, listen: super::LogListen) -> Self {
        let notify = super::log_notify::LogNotify::new(pool.clone(), listen);
        Self { pool, notify }
    }

    /// Returns the underlying shared `LogNotify` handle for inline SQL
    /// `pg_notify` announcements.
    pub(crate) const fn notify_handle(&self) -> &std::sync::Arc<super::log_notify::LogNotify> {
        &self.notify
    }
}

#[cfg(feature = "postgres")]
impl EventBus for PostgresEventBus {
    fn publish<'a>(
        &'a self,
        partition: &'a str,
        task_id: &'a TaskId,
        _seq: Option<u64>,
    ) -> EventBusFuture<'a> {
        Box::pin(async move {
            let Some(k) = key(partition, &task_id.0) else {
                return Ok(());
            };
            let channel = super::log_notify::channel_for_key(&k);
            sqlx::query("SELECT pg_notify($1, $2)")
                .bind(channel)
                .bind(&k)
                .execute(&self.pool)
                .await
                .map_err(|e| {
                    crate::sql_error::sql_error(crate::sql_error::Db::Postgres, "pg_notify", &e)
                })?;
            Ok(())
        })
    }

    fn watch(&self, partition: &str, task_id: &TaskId) -> Option<LogWatch> {
        self.notify.watch(partition, &task_id.0)
    }

    fn is_process_local(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::LogWake;

    #[tokio::test]
    async fn in_memory_event_bus_wakes_matching_partition_and_task() {
        let bus = InMemoryEventBus::new();
        assert!(bus.is_process_local());
        let id = TaskId::new("t-1");
        let w1 = bus.watch("tenant-a", &id).expect("watch registered");
        let w2 = bus.watch("tenant-b", &id).expect("watch registered");

        bus.publish("tenant-a", &id, Some(1))
            .await
            .expect("publish");
        assert_eq!(w1.await, LogWake::Notified);

        // Tenant B must not be woken by Tenant A's publish.
        let timed = tokio::time::timeout(std::time::Duration::from_millis(20), w2).await;
        assert!(timed.is_err(), "other partition must stay asleep");
    }

    #[tokio::test]
    async fn in_memory_event_bus_resync_wakes_waiters() {
        let bus = InMemoryEventBus::new();
        let id = TaskId::new("t-2");
        let w = bus.watch("", &id).expect("watch");
        bus.resync_all();
        assert_eq!(w.await, LogWake::Resynced);
    }
}
