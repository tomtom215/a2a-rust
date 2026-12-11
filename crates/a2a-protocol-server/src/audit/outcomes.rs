// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Records a required log must not lose: spooling, draining and reconciling
//! (adversarial review A3, 2026-11-12).
//!
//! [`AuditLog::require_record`] used to gate admission on the `call.started`
//! record and nothing after it. When the store refused the `call` record that
//! says how the call ended, or a `task.event`, the failure was counted and the
//! record was gone: a chain proves the records it holds are intact and cannot
//! show that one was never written.
//!
//! In a required log a record the store refuses is **spooled** and written
//! when the store answers again. Three things keep the promise honest:
//!
//! * the spool is bounded; a record that does not fit is counted in
//!   [`AuditLog::outcomes_lost`], never dropped silently;
//! * a start with no end, which a crash leaves behind and a full spool
//!   can, is found by [`AuditLog::unresolved_calls`] and closed with a
//!   `call.unresolved` record by [`AuditLog::reconcile_unresolved`];
//! * the spool is memory. A process that dies with records in it loses them,
//!   which is what reconciliation is for, and what the docs say.

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use a2a_protocol_extensions::audit::AuditRecord;
use a2a_protocol_types::error::{A2aError, A2aResult};

mod reconcile;
pub use reconcile::UnresolvedCall;

use super::log::AuditLog;
use super::wal::AuditWalSpool;

/// Records a log holds for a store that is refusing them. A record past it is
/// counted as lost.
pub(super) const MAX_PENDING: usize = 1_024;

/// Tries a spooled record makes before the store is asked whether it is the
/// record that is refused, or the store.
const POISON_AFTER: u32 = 8;

/// The wait before a retry, doubled up to [`RETRY_CEILING`].
const RETRY_FLOOR: Duration = Duration::from_millis(100);
const RETRY_CEILING: Duration = Duration::from_secs(5);

/// A spooled record and how many times the store has refused it.
#[derive(Debug)]
struct Spooled {
    record: AuditRecord,
    refused: u32,
}

/// The state a required log keeps for records the store has refused.
#[derive(Debug, Default)]
pub(super) struct Outcomes {
    /// Ids of calls admitted and not yet ended in this process.
    in_flight: Mutex<HashSet<String>>,
    pending: Mutex<VecDeque<Spooled>>,
    /// Held by whoever is writing the spool; drains are one at a time, so
    /// the front of the queue is the same record before and after a write.
    draining: tokio::sync::Mutex<()>,
    /// A retry task exists.
    retrying: AtomicBool,
    lost: AtomicU64,
    /// Optional bounded disk WAL spool backing `pending` across restarts.
    wal: Option<Arc<AuditWalSpool>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn call_id_of(record: &AuditRecord) -> Option<&str> {
    record.detail.get("callId").and_then(|v| v.as_str())
}

impl AuditLog {
    /// Attaches a bounded disk WAL fallback spool (`F-021`).
    ///
    /// Any intact records recovered when `spool` was opened are immediately
    /// queued into [`pending_outcomes`](Self::pending_outcomes) so
    /// [`flush_pending`](Self::flush_pending) (or the next required call)
    /// replays them to the primary store.
    #[must_use]
    pub fn with_wal_spool(mut self, spool: AuditWalSpool) -> Self {
        let recovered = spool.take_recovered();
        if !recovered.is_empty() {
            let mut pending = lock(&self.outcomes.pending);
            for record in recovered {
                pending.push_back(Spooled { record, refused: 0 });
            }
        }
        self.outcomes.wal = Some(Arc::new(spool));
        self
    }

    /// Whether a bounded disk WAL fallback spool is attached.
    #[must_use]
    pub const fn has_wal_spool(&self) -> bool {
        self.outcomes.wal.is_some()
    }

    /// Appends `record` to the primary store, spooling it (to the configured
    /// disk WAL or bounded in-memory spool) when the primary store fails.
    ///
    /// # Errors
    ///
    /// Returns the primary store's error after spooling the record for replay.
    pub async fn append_or_spool(self: &Arc<Self>, record: AuditRecord) -> A2aResult<AuditRecord> {
        self.append_required(record).await
    }

    /// Records waiting for the store to take them; see
    /// [`require_record`](Self::require_record).
    #[must_use]
    pub fn pending_outcomes(&self) -> usize {
        lock(&self.outcomes.pending).len()
    }

    /// Records a required log could not keep: the spool was full, or the
    /// record was the one the store kept refusing. Each is a call, event or
    /// decision whose record does not exist and which no later write will
    /// supply; [`reconcile_unresolved`](Self::reconcile_unresolved) closes
    /// the calls among them. Zero in a healthy deployment.
    #[must_use]
    pub fn outcomes_lost(&self) -> u64 {
        self.outcomes.lost.load(Ordering::Relaxed)
    }

    pub(super) fn admit(&self, call_id: &str) {
        lock(&self.outcomes.in_flight).insert(call_id.to_owned());
    }

    pub(super) fn end_call(&self, call_id: &str) {
        lock(&self.outcomes.in_flight).remove(call_id);
    }

    /// Appends `record`, and spools it if the store refuses.
    ///
    /// The write runs in a task of its own, so a caller that is dropped while
    /// it waits (a client that hung up, a deadline) does not abandon a record
    /// the store may already hold, nor one that was about to be spooled.
    ///
    /// # Errors
    ///
    /// The store's refusal; the record is then in the spool.
    pub(crate) async fn append_required(
        self: &Arc<Self>,
        record: AuditRecord,
    ) -> A2aResult<AuditRecord> {
        let log = Arc::clone(self);
        tokio::spawn(async move {
            match log.append(record.clone()).await {
                Ok(sealed) => Ok(sealed),
                Err(e) => {
                    log.spool(record).await;
                    Err(e)
                }
            }
        })
        .await
        .unwrap_or_else(|e| Err(A2aError::internal(format!("an audit write failed: {e}"))))
    }

    async fn spool(self: &Arc<Self>, mut record: AuditRecord) {
        record.chain = self.stream_chain(&record.chain);
        if let Some(wal) = &self.outcomes.wal {
            let committed = wal
                .append_and_commit(&record, || {
                    lock(&self.outcomes.pending).push_back(Spooled {
                        record: record.clone(),
                        refused: 1,
                    });
                })
                .await;
            match committed {
                Ok(true) => self.ensure_retrying(),
                Ok(false) => {
                    self.outcomes.lost.fetch_add(1, Ordering::Relaxed);
                    trace_error!(
                        kind = %record.kind,
                        "audit: disk WAL spool is full, a record is lost"
                    );
                }
                Err(_err) => {
                    self.outcomes.lost.fetch_add(1, Ordering::Relaxed);
                    trace_error!(
                        kind = %record.kind,
                        error = %_err,
                        "audit: disk WAL spool write failed, a record is lost"
                    );
                }
            }
            return;
        }
        {
            let mut pending = lock(&self.outcomes.pending);
            if pending.len() >= MAX_PENDING {
                drop(pending);
                self.outcomes.lost.fetch_add(1, Ordering::Relaxed);
                trace_error!(kind = %record.kind, "audit: the spool is full, a record is lost");
                return;
            }
            pending.push_back(Spooled { record, refused: 1 });
        }
        self.ensure_retrying();
    }

    /// Writes the spool, oldest first, until the store refuses one or none is
    /// left; returns how many remain. A drain already running counts as the
    /// records it has not yet written.
    ///
    /// Runs in a task of its own, so dropping the caller does not stop it
    /// between the store taking a record and the spool forgetting it.
    pub async fn flush_pending(self: &Arc<Self>) -> usize {
        if self.pending_outcomes() == 0 {
            return 0;
        }
        let log = Arc::clone(self);
        tokio::spawn(async move { log.drain().await })
            .await
            .unwrap_or_else(|_| self.pending_outcomes())
    }

    async fn drain(&self) -> usize {
        let Ok(_one) = self.outcomes.draining.try_lock() else {
            return self.pending_outcomes();
        };
        let mut changed = false;
        loop {
            let Some(record) = lock(&self.outcomes.pending)
                .front()
                .map(|s| s.record.clone())
            else {
                self.compact_wal_if_changed(changed).await;
                return 0;
            };
            if self.append_verbatim(record).await.is_ok() {
                lock(&self.outcomes.pending).pop_front();
                changed = true;
                continue;
            }
            if self.give_up_on_head().await {
                changed = true;
                continue;
            }
            self.compact_wal_if_changed(changed).await;
            return self.pending_outcomes();
        }
    }

    async fn compact_wal_if_changed(&self, changed: bool) {
        if !changed {
            return;
        }
        if let Some(wal) = &self.outcomes.wal
            && let Err(_err) = wal
                .sync_with(|| {
                    lock(&self.outcomes.pending)
                        .iter()
                        .map(|s| s.record.clone())
                        .collect()
                })
                .await
        {
            trace_error!(error = %_err, "audit: failed to compact disk WAL spool");
        }
    }

    /// Whether the record at the front has been refused enough times, by a
    /// store that answers reads, that it is the record at fault: it is
    /// counted lost and removed, so it does not hold back the ones behind it.
    /// A store that does not answer is not at fault in that sense; its
    /// records wait.
    async fn give_up_on_head(&self) -> bool {
        let Some(chain) = self.count_refusal_of_head() else {
            return false;
        };
        if self.store().head(&chain).await.is_err() {
            return false;
        }
        let _gone = lock(&self.outcomes.pending).pop_front();
        self.outcomes.lost.fetch_add(1, Ordering::Relaxed);
        trace_error!(
            kind = _gone.as_ref().map_or("", |s| s.record.kind.as_str()),
            "audit: the store refuses this record and answers reads; it is lost"
        );
        true
    }

    /// Counts one more refusal of the record at the front; its chain once it
    /// has been refused [`POISON_AFTER`] times.
    fn count_refusal_of_head(&self) -> Option<String> {
        let mut pending = lock(&self.outcomes.pending);
        let head = pending.front_mut()?;
        head.refused += 1;
        let chain = (head.refused >= POISON_AFTER).then(|| head.record.chain.clone());
        drop(pending);
        chain
    }

    /// Whether the task that retries the spool is running, for the tests that
    /// say it ends once the spool is empty.
    #[cfg(test)]
    pub(super) fn retry_task_running(&self) -> bool {
        self.outcomes.retrying.load(Ordering::SeqCst)
    }

    /// Starts the retry task if spooled records (e.g. recovered from a disk
    /// WAL on restart) are waiting to be flushed.
    pub(crate) fn ensure_retrying_if_pending(self: &Arc<Self>) {
        if self.pending_outcomes() > 0 {
            self.ensure_retrying();
        }
    }

    /// Starts the task that retries the spool, unless one is running.
    fn ensure_retrying(self: &Arc<Self>) {
        if self.outcomes.retrying.swap(true, Ordering::SeqCst) {
            return;
        }
        let log = Arc::clone(self);
        drop(tokio::spawn(async move {
            let mut wait = RETRY_FLOOR;
            loop {
                tokio::time::sleep(wait).await;
                if log.drain().await > 0 {
                    wait = (wait * 2).min(RETRY_CEILING);
                    continue;
                }
                log.outcomes.retrying.store(false, Ordering::SeqCst);
                // A record spooled after the drain found none, whose own call
                // saw this task still running and started no other.
                if log.pending_outcomes() == 0 || log.outcomes.retrying.swap(true, Ordering::SeqCst)
                {
                    return;
                }
                wait = RETRY_FLOOR;
            }
        }));
    }

    pub(super) fn live_call_ids(&self) -> HashSet<String> {
        let mut ids = lock(&self.outcomes.in_flight).clone();
        ids.extend(
            lock(&self.outcomes.pending)
                .iter()
                .filter_map(|s| call_id_of(&s.record).map(str::to_owned)),
        );
        ids
    }

    /// Appends `record` onto `record.chain` verbatim without `stream_chain`
    /// rerouting, used by WAL replay and `reconcile_unresolved` so records
    /// targeting a legacy unsharded chain land on that exact chain even when
    /// replica sharding is active.
    pub(super) async fn append_verbatim(&self, record: AuditRecord) -> A2aResult<AuditRecord> {
        let _guard = self.lock_chain(&record.chain).await;
        self.append_locked(record).await
    }
}
