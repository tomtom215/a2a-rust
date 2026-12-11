// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! 64-shard `LISTEN`/`NOTIFY` for the `PostgreSQL` task stores' event logs
//! and terminal task transitions (audit E-F25 (b), ADR 0057, `F-012`).
//!
//! Each task key hashes deterministically via 64-bit FNV-1a onto one of 64
//! shard channels (`a2a_task_log_0` .. `a2a_task_log_63`). A replica lazily
//! `LISTEN`s only on the shards that currently have active `SubscribeToTask`
//! waiters, debounces `UNLISTEN` after [`UNLISTEN_GRACE`] once a shard goes
//! idle, reconnects with jittered exponential backoff (`250 ms`..`15 s`,
//! `±50%`), and staggers reconnect resyncs across `0..500 ms` to avoid
//! thundering-herd DB polls after transient network partitions.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use sqlx::postgres::{PgListener, PgPool};
use tokio::time::Instant;

use super::LogWatch;
use super::log_wake::{LogWakers, key};
pub use super::log_wake::{SHARD_COUNT, shard_for_key};

/// Base channel prefix (`a2a_task_log`); sharded channels are named
/// `a2a_task_log_0` through `a2a_task_log_63`.
pub const CHANNEL: &str = "a2a_task_log";

/// Static table of the 64 sharded `LISTEN`/`NOTIFY` channel names (`F-012`).
const SHARD_CHANNELS: [&str; SHARD_COUNT] = [
    "a2a_task_log_0",
    "a2a_task_log_1",
    "a2a_task_log_2",
    "a2a_task_log_3",
    "a2a_task_log_4",
    "a2a_task_log_5",
    "a2a_task_log_6",
    "a2a_task_log_7",
    "a2a_task_log_8",
    "a2a_task_log_9",
    "a2a_task_log_10",
    "a2a_task_log_11",
    "a2a_task_log_12",
    "a2a_task_log_13",
    "a2a_task_log_14",
    "a2a_task_log_15",
    "a2a_task_log_16",
    "a2a_task_log_17",
    "a2a_task_log_18",
    "a2a_task_log_19",
    "a2a_task_log_20",
    "a2a_task_log_21",
    "a2a_task_log_22",
    "a2a_task_log_23",
    "a2a_task_log_24",
    "a2a_task_log_25",
    "a2a_task_log_26",
    "a2a_task_log_27",
    "a2a_task_log_28",
    "a2a_task_log_29",
    "a2a_task_log_30",
    "a2a_task_log_31",
    "a2a_task_log_32",
    "a2a_task_log_33",
    "a2a_task_log_34",
    "a2a_task_log_35",
    "a2a_task_log_36",
    "a2a_task_log_37",
    "a2a_task_log_38",
    "a2a_task_log_39",
    "a2a_task_log_40",
    "a2a_task_log_41",
    "a2a_task_log_42",
    "a2a_task_log_43",
    "a2a_task_log_44",
    "a2a_task_log_45",
    "a2a_task_log_46",
    "a2a_task_log_47",
    "a2a_task_log_48",
    "a2a_task_log_49",
    "a2a_task_log_50",
    "a2a_task_log_51",
    "a2a_task_log_52",
    "a2a_task_log_53",
    "a2a_task_log_54",
    "a2a_task_log_55",
    "a2a_task_log_56",
    "a2a_task_log_57",
    "a2a_task_log_58",
    "a2a_task_log_59",
    "a2a_task_log_60",
    "a2a_task_log_61",
    "a2a_task_log_62",
    "a2a_task_log_63",
];

/// Base reconnect backoff (`250 ms`), doubling up to [`RECONNECT_MAX_MS`].
const RECONNECT_BASE_MS: u64 = 250;
/// Maximum reconnect backoff (`15 s`).
const RECONNECT_MAX_MS: u64 = 15_000;
/// Maximum stagger window for reconnect shard resyncs (`500 ms`).
const RESYNC_STAGGER_MAX_MS: u64 = 500;
/// Grace period before an idle shard runs `UNLISTEN`, preventing thrash
/// between consecutive stream poll/re-watch cycles.
const UNLISTEN_GRACE: Duration = Duration::from_secs(5);

/// Channel name for `shard` (`0..64`).
#[must_use]
pub fn channel_for_shard(shard: u8) -> &'static str {
    SHARD_CHANNELS[usize::from(shard) % SHARD_COUNT]
}

/// Sharded channel name for a task notification `key`.
#[must_use]
pub fn channel_for_key(key: &str) -> &'static str {
    channel_for_shard(shard_for_key(key))
}

/// Jittered exponential reconnect delay (`250 ms`..`15 s`, `±50%` jitter).
///
/// `jitter_unit` is in `[0.0, 1.0]`, mapping to `[0.5, 1.5] × base`.
#[must_use]
pub fn reconnect_delay(attempt: u32, jitter_unit: f64) -> Duration {
    let shift = attempt.min(6);
    let base_ms = RECONNECT_BASE_MS
        .saturating_mul(1u64 << shift)
        .min(RECONNECT_MAX_MS);
    let clamped = jitter_unit.clamp(0.0, 1.0);
    let factor = 0.5 + clamped;
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    let ms = ((base_ms as f64) * factor).round() as u64;
    Duration::from_millis(ms.clamp(RECONNECT_BASE_MS / 2, RECONNECT_MAX_MS))
}

/// Deterministic staggered resync delay in `0..500 ms` for `shard` on reconnect.
#[must_use]
pub fn stagger_offset_ms(shard: u8, seed: u64) -> u64 {
    let mixed = seed
        .wrapping_add(u64::from(shard).wrapping_mul(0x9e37_79b9_7f4a_7c15))
        .rotate_left(17);
    mixed % RESYNC_STAGGER_MAX_MS
}

fn jitter_unit() -> f64 {
    let bytes = *uuid::Uuid::new_v4().as_bytes();
    let sample = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    f64::from(sample) / f64::from(u32::MAX)
}

fn random_seed() -> u64 {
    let bytes = *uuid::Uuid::new_v4().as_bytes();
    u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ])
}

/// Where the listener of a store's log notifications gets its session
/// ([`PostgresTaskStore::with_log_notifications`](crate::store::PostgresTaskStore::with_log_notifications)).
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LogListen {
    /// A connection taken from the store's own pool, held for as long as the
    /// store lives: size the pool one connection larger.
    Pool,
    /// A connection of its own to this URL, past any pooler. The URL is a
    /// credential and is not printed by `Debug`.
    Direct(String),
}

impl std::fmt::Debug for LogListen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pool => f.write_str("Pool"),
            Self::Direct(_) => f.write_str("Direct(<url>)"),
        }
    }
}

/// The listening task, aborted when the last store clone is dropped.
#[derive(Debug)]
struct Listener(tokio::task::JoinHandle<()>);

impl Drop for Listener {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// What a store that announces and listens holds: the waiters, the means to
/// listen for them and the listener, once a stream has waited.
#[derive(Debug)]
pub struct LogNotify {
    wakers: LogWakers,
    pool: PgPool,
    listen: LogListen,
    unlisten_grace: Duration,
    listener: OnceLock<Listener>,
}

impl LogNotify {
    /// Announcing and listening, over `pool` or as `listen` says.
    pub fn new(pool: PgPool, listen: LogListen) -> Arc<Self> {
        Arc::new(Self {
            wakers: LogWakers::new(),
            pool,
            listen,
            unlisten_grace: UNLISTEN_GRACE,
            listener: OnceLock::new(),
        })
    }

    /// Test constructor overriding the idle `UNLISTEN` grace period.
    #[cfg(test)]
    fn with_unlisten_grace(pool: PgPool, listen: LogListen, unlisten_grace: Duration) -> Arc<Self> {
        Arc::new(Self {
            wakers: LogWakers::new(),
            pool,
            listen,
            unlisten_grace,
            listener: OnceLock::new(),
        })
    }

    /// A watch on `task` in `partition`, registered now, with the listener
    /// started if this is the first.
    pub fn watch(&self, partition: &str, task: &str) -> Option<LogWatch> {
        let key = key(partition, task)?;
        tokio::runtime::Handle::try_current().ok()?;
        let watch = self.wakers.watch(key);
        self.listener.get_or_init(|| {
            Listener(tokio::spawn(listen(
                self.pool.clone(),
                self.listen.clone(),
                self.wakers.clone(),
                self.unlisten_grace,
            )))
        });
        Some(watch)
    }
}

/// The key an append is announced under, for a store that announces (`log` is
/// `Some`) and a task whose key fits a notification.
pub fn announcement(log: Option<&Arc<LogNotify>>, partition: &str, task: &str) -> Option<String> {
    log.and_then(|_| key(partition, task))
}

/// The `(sharded_channel, key)` pair for notifying a task's subscribers on an
/// opted-in store (`log` is `Some`).
pub fn channel_and_key(
    log: Option<&Arc<LogNotify>>,
    partition: &str,
    task: &str,
) -> Option<(&'static str, String)> {
    let key = announcement(log, partition, task)?;
    Some((channel_for_key(&key), key))
}

/// A watch on `task` in `partition` for a store that has opted in (`log` is
/// `Some`); see [`LogNotify::watch`].
pub fn watch(log: Option<&Arc<LogNotify>>, partition: &str, task: &str) -> Option<LogWatch> {
    log?.watch(partition, task)
}

/// The append statement for a store that announces `key`, or the plain one.
pub const fn append_sql(
    key: Option<&str>,
    plain: &'static str,
    announcing: &'static str,
) -> &'static str {
    if key.is_some() { announcing } else { plain }
}

/// Binds the sharded channel and key to an announcing append, and nothing to a
/// plain one.
pub fn announce<'q>(
    query: sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>,
    key: Option<&'q str>,
) -> sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments> {
    match key {
        Some(key) => query.bind(channel_for_key(key)).bind(key),
        None => query,
    }
}

/// Per-connection subscription state for the 64 sharded channels.
struct ShardSession {
    listening: u64,
    idle_since: [Option<Instant>; SHARD_COUNT],
    pending_resync: [Option<Instant>; SHARD_COUNT],
    unlisten_grace: Duration,
}

impl ShardSession {
    const fn new(unlisten_grace: Duration) -> Self {
        Self {
            listening: 0,
            idle_since: [None; SHARD_COUNT],
            pending_resync: [None; SHARD_COUNT],
            unlisten_grace,
        }
    }

    fn schedule_resync(&mut self, shard: u8, at: Instant) {
        let slot = &mut self.pending_resync[usize::from(shard)];
        *slot = Some(slot.map_or(at, |cur| cur.min(at)));
    }

    async fn sync_subscriptions(
        &mut self,
        listener: &mut PgListener,
        wakers: &LogWakers,
        stagger_resync: bool,
    ) -> Result<(), sqlx::Error> {
        let desired = wakers.active_mask();
        let to_add = desired & !self.listening;
        let now = Instant::now();
        let seed = if stagger_resync { random_seed() } else { 0 };
        for shard in 0..64u8 {
            let bit = 1u64 << shard;
            let idx = usize::from(shard);
            if (to_add & bit) != 0 {
                listener.listen(channel_for_shard(shard)).await?;
                self.listening |= bit;
                self.idle_since[idx] = None;
                if stagger_resync {
                    let delay = Duration::from_millis(stagger_offset_ms(shard, seed));
                    self.schedule_resync(shard, crate::deadline::tokio_after(now, delay));
                } else {
                    self.pending_resync[idx] = None;
                    wakers.resync_shard(shard);
                }
            } else if (desired & bit) != 0 {
                self.idle_since[idx] = None;
            } else if (self.listening & bit) != 0 && self.idle_since[idx].is_none() {
                self.idle_since[idx] = Some(now);
            }
        }
        Ok(())
    }

    fn schedule_staggered_resync(&mut self) {
        if self.listening == 0 {
            return;
        }
        let now = Instant::now();
        let seed = random_seed();
        for shard in 0..64u8 {
            if (self.listening & (1u64 << shard)) != 0 {
                let delay = Duration::from_millis(stagger_offset_ms(shard, seed));
                self.schedule_resync(shard, crate::deadline::tokio_after(now, delay));
            }
        }
    }

    fn next_deadline(&self) -> Option<Instant> {
        let mut earliest = self.pending_resync.iter().flatten().copied().min();
        for at in self.idle_since.iter().flatten() {
            let due = crate::deadline::tokio_after(*at, self.unlisten_grace);
            earliest = Some(earliest.map_or(due, |cur| cur.min(due)));
        }
        earliest
    }

    async fn fire_due(
        &mut self,
        listener: &mut PgListener,
        wakers: &LogWakers,
    ) -> Result<(), sqlx::Error> {
        let now = Instant::now();
        for shard in 0..64u8 {
            let idx = usize::from(shard);
            if self.pending_resync[idx].is_some_and(|at| at <= now) {
                self.pending_resync[idx] = None;
                wakers.resync_shard(shard);
            }
        }

        let active = wakers.active_mask();
        for shard in 0..64u8 {
            let idx = usize::from(shard);
            let Some(since) = self.idle_since[idx] else {
                continue;
            };
            let bit = 1u64 << shard;
            if (active & bit) != 0 {
                self.idle_since[idx] = None;
                continue;
            }
            if since + self.unlisten_grace <= now {
                listener.unlisten(channel_for_shard(shard)).await?;
                self.listening &= !bit;
                self.idle_since[idx] = None;
                self.pending_resync[idx] = None;
            }
        }
        Ok(())
    }
}

async fn sleep_until_opt(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending::<()>().await,
    }
}

/// Runs one connected listener session until an error forces a reconnect.
async fn run_session(
    listener: &mut PgListener,
    wakers: &LogWakers,
    unlisten_grace: Duration,
    reconnected: bool,
    attempt: &mut u32,
) -> Result<(), sqlx::Error> {
    let mut session = ShardSession::new(unlisten_grace);
    session
        .sync_subscriptions(listener, wakers, reconnected)
        .await?;
    *attempt = 0;
    loop {
        let deadline = session.next_deadline();
        tokio::select! {
            msg = listener.try_recv() => match msg {
                Ok(Some(n)) => wakers.notify(n.payload()),
                Ok(None) => session.schedule_staggered_resync(),
                Err(err) => return Err(err),
            },
            () = wakers.wait_shard_change() => {
                session.sync_subscriptions(listener, wakers, false).await?;
            }
            () = sleep_until_opt(deadline) => {
                session.fire_due(listener, wakers).await?;
            }
        }
    }
}

/// Forwards notifications to the waiters until the task is aborted.
async fn listen(pool: PgPool, on: LogListen, wakers: LogWakers, unlisten_grace: Duration) {
    let mut attempt = 0u32;
    let mut had_connection = false;
    loop {
        let connected = match &on {
            LogListen::Pool => PgListener::connect_with(&pool).await,
            LogListen::Direct(url) => PgListener::connect(url).await,
        };
        let mut listener = match connected {
            Ok(l) => l,
            Err(_e) => {
                let delay = reconnect_delay(attempt, jitter_unit());
                attempt = attempt.saturating_add(1);
                trace_warn!(error = %_e, ?delay, "task log listener: cannot connect; retrying");
                tokio::time::sleep(delay).await;
                continue;
            }
        };
        let reconnected = had_connection;
        had_connection = true;
        match run_session(
            &mut listener,
            &wakers,
            unlisten_grace,
            reconnected,
            &mut attempt,
        )
        .await
        {
            Ok(()) => attempt = 0,
            Err(_e) => {
                let delay = reconnect_delay(attempt, jitter_unit());
                attempt = attempt.saturating_add(1);
                trace_warn!(error = %_e, ?delay, "task log listener: session failed; reconnecting");
                tokio::time::sleep(delay).await;
            }
        }
    }
}

#[cfg(test)]
mod tests;
