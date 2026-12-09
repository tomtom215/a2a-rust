// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Waking a stream that waits on a task's event log (audit E-F25 (b), ADR
//! 0057, `F-012` 64-shard `LISTEN/NOTIFY`).
//!
//! A `SubscribeToTask` stream on a replica that does not run the task learns
//! of its events by reading the store, and until this existed it read on a
//! timer. [`TaskStore::watch_event_log`](crate::store::TaskStore::watch_event_log)
//! lets a store say "something changed" instead, so the timer becomes the
//! fallback it should have been. The types here are what a store hands back
//! ([`LogWatch`], resolving to a [`LogWake`]); [`LogWakers`] is the registry
//! the stores in this crate that can push keep their waiters in.

use std::future::Future;
use std::pin::Pin;

/// Why a wait on a task's event log ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LogWake {
    /// A notification named this task: an event was appended to its log.
    Notified,
    /// The store lost the source of its notifications and has it again.
    /// Whatever was sent in between is gone, so every waiter is woken to look
    /// for itself.
    Resynced,
}

impl LogWake {
    /// The [`subscribe_wake`](crate::metrics::subscribe_wake) label this wake
    /// is reported under.
    pub(crate) const fn cause(self) -> &'static str {
        match self {
            Self::Notified => crate::metrics::subscribe_wake::NOTIFICATION,
            Self::Resynced => crate::metrics::subscribe_wake::RESYNC,
        }
    }
}

/// A registered interest in one task's event log, from
/// [`TaskStore::watch_event_log`](crate::store::TaskStore::watch_event_log).
///
/// It resolves when the log may have changed since it was created, and ends
/// the interest when it is dropped. The interest begins when the watch is
/// created, not when it is first polled: a stream creates one, reads the
/// store, and only then waits on it, so a change made between the read and
/// the wait is not lost.
pub type LogWatch = Pin<Box<dyn Future<Output = LogWake> + Send>>;

#[cfg(any(feature = "postgres", test))]
pub use registry::{LogWakers, key};
#[cfg(feature = "postgres")]
pub use registry::{SHARD_COUNT, shard_for_key};

#[cfg(any(feature = "postgres", test))]
mod registry {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

    use tokio::sync::{Notify, watch};

    use super::{LogWake, LogWatch};

    /// Number of PostgreSQL `LISTEN`/`NOTIFY` shard channels (`F-012`).
    pub const SHARD_COUNT: usize = 64;

    /// The most bytes a task's key may take, which is the payload of its
    /// notification. `PostgreSQL` refuses one of 8,000 bytes or more; this is far
    /// below it, because a task id is chosen by a client (a continuation names
    /// it) and every replica reads every notification. A task whose key does
    /// not fit is never announced and never watched: it is polled, as it was.
    pub const MAX_KEY_BYTES: usize = 512;

    /// Deterministic FNV-1a 64-bit shard assignment in `0..64` for `key`.
    ///
    /// Both writers (`pg_notify`) and listeners (`LISTEN`) compute the exact
    /// same shard index across replicas and restarts without coordination.
    #[must_use]
    pub fn shard_for_key(key: &str) -> u8 {
        const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
        const PRIME: u64 = 0x0100_0000_01b3;
        let mut hash = OFFSET_BASIS;
        for &byte in key.as_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(PRIME);
        }
        #[allow(clippy::cast_possible_truncation)]
        let shard = (hash & 63) as u8;
        shard
    }

    /// The key a task is announced under, `{partition length}:{partition}{task}`,
    /// or `None` when it is longer than [`MAX_KEY_BYTES`].
    pub fn key(partition: &str, task: &str) -> Option<String> {
        let key = format!("{}:{partition}{task}", partition.len());
        (key.len() <= MAX_KEY_BYTES).then_some(key)
    }

    /// One watched task: a counter its waiters watch, and how many there are.
    #[derive(Debug)]
    struct Entry {
        tx: watch::Sender<u64>,
        waiters: usize,
    }

    #[derive(Debug)]
    struct Table {
        tasks: HashMap<String, Entry>,
        shard_waiters: [usize; SHARD_COUNT],
    }

    #[derive(Debug)]
    struct Inner {
        /// Only keys with a waiter: an entry is made by the first and removed
        /// by the last, alongside per-shard reference counts for lazy `LISTEN`.
        table: Mutex<Table>,
        /// Bit `s` is set iff `shard_waiters[s] > 0`.
        active_mask: AtomicU64,
        /// Wakes the listener task whenever a shard transitions `0 <-> 1`.
        shard_changed: Notify,
        /// Per-shard resync counters so subscribing or reconnecting shard `s`
        /// wakes only waiters on shard `s`.
        shard_resync: [watch::Sender<u64>; SHARD_COUNT],
    }

    impl Inner {
        fn table(&self) -> MutexGuard<'_, Table> {
            self.table.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    /// The streams waiting on each task, and the means to wake them.
    #[derive(Debug, Clone)]
    pub struct LogWakers {
        inner: Arc<Inner>,
    }

    /// Ends one waiter's interest when its [`LogWatch`] is dropped, finished
    /// or not.
    struct Interest {
        inner: Arc<Inner>,
        key: String,
        shard: u8,
    }

    impl Drop for Interest {
        fn drop(&mut self) {
            let became_idle = {
                let mut table = self.inner.table();
                if let Some(entry) = table.tasks.get_mut(&self.key) {
                    entry.waiters -= 1;
                    if entry.waiters == 0 {
                        table.tasks.remove(&self.key);
                    }
                }
                let idx = usize::from(self.shard);
                table.shard_waiters[idx] = table.shard_waiters[idx].saturating_sub(1);
                if table.shard_waiters[idx] == 0 {
                    self.inner
                        .active_mask
                        .fetch_and(!(1u64 << self.shard), Ordering::Release);
                    true
                } else {
                    false
                }
            };
            if became_idle {
                self.inner.shard_changed.notify_one();
            }
        }
    }

    impl LogWakers {
        pub(crate) fn new() -> Self {
            Self {
                inner: Arc::new(Inner {
                    table: Mutex::new(Table {
                        tasks: HashMap::new(),
                        shard_waiters: [0; SHARD_COUNT],
                    }),
                    active_mask: AtomicU64::new(0),
                    shard_changed: Notify::new(),
                    shard_resync: std::array::from_fn(|_| watch::channel(0).0),
                }),
            }
        }

        /// Registers a waiter on `key` (see [`key`]) now, and returns the
        /// future that resolves when it is woken.
        // `active_mask.fetch_or` must run while holding `table` so it cannot
        // reorder past a concurrent `Interest::drop`'s `fetch_and`.
        #[allow(clippy::significant_drop_tightening)]
        pub(crate) fn watch(&self, key: String) -> LogWatch {
            let shard = shard_for_key(&key);
            // Subscribe before setting `active_mask` / notifying the listener so
            // an immediate `LISTEN` + `resync_shard` on the listener task cannot
            // land before this receiver observes the initial counter value.
            let mut resync = self.inner.shard_resync[usize::from(shard)].subscribe();
            let (mut task, became_active) = {
                let mut table = self.inner.table();
                let entry = table.tasks.entry(key.clone()).or_insert_with(|| Entry {
                    tx: watch::channel(0).0,
                    waiters: 0,
                });
                entry.waiters += 1;
                let receiver = entry.tx.subscribe();
                let idx = usize::from(shard);
                table.shard_waiters[idx] += 1;
                let first = table.shard_waiters[idx] == 1;
                if first {
                    self.inner
                        .active_mask
                        .fetch_or(1u64 << shard, Ordering::Release);
                }
                (receiver, first)
            };
            if became_active {
                self.inner.shard_changed.notify_one();
            }
            let interest = Interest {
                inner: Arc::clone(&self.inner),
                key,
                shard,
            };
            Box::pin(async move {
                let _interest = interest;
                // Notified first when both are ready: it names the task.
                tokio::select! {
                    biased;
                    _ = task.changed() => LogWake::Notified,
                    _ = resync.changed() => LogWake::Resynced,
                }
            })
        }

        /// Bitmask of shards (`0..64`) that currently have at least one active waiter.
        #[cfg(any(feature = "postgres", test))]
        #[allow(dead_code)]
        pub(crate) fn active_mask(&self) -> u64 {
            self.inner.active_mask.load(Ordering::Acquire)
        }

        /// Resolves whenever any shard transitions between idle and active.
        #[cfg(feature = "postgres")]
        pub(crate) async fn wait_shard_change(&self) {
            self.inner.shard_changed.notified().await;
        }

        /// Wakes the waiters on `key`, if any.
        pub(crate) fn notify(&self, key: &str) {
            if let Some(entry) = self.inner.table().tasks.get(key) {
                entry.tx.send_modify(|count| *count = count.wrapping_add(1));
            }
        }

        /// Wakes every waiter on `shard`.
        #[cfg(any(feature = "postgres", test))]
        #[allow(dead_code)]
        pub(crate) fn resync_shard(&self, shard: u8) {
            self.inner.shard_resync[usize::from(shard) % SHARD_COUNT]
                .send_modify(|count| *count = count.wrapping_add(1));
        }

        /// Wakes every waiter across all shards, for a loss of notifications.
        #[allow(dead_code)]
        pub(crate) fn resync(&self) {
            for tx in &self.inner.shard_resync {
                tx.send_modify(|count| *count = count.wrapping_add(1));
            }
        }

        /// How many keys have a waiter, for a test of cleanup.
        #[cfg(test)]
        pub(crate) fn watched(&self) -> usize {
            self.inner.table().tasks.len()
        }
    }
}

#[cfg(test)]
pub mod testing;
#[cfg(test)]
mod tests;
