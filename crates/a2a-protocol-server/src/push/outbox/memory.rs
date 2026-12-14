// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! [`PushOutbox`] in memory: the outbox's rules for a process whose other
//! stores are in memory too. Nothing survives a restart.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

use super::quota::{Admit, Usage};
use super::{ClaimedDelivery, Held, NewDelivery, OutboxFuture, OutboxQuota, PushOutbox};

#[path = "memory_gdpr.rs"]
mod gdpr;

/// The webhook of a task a row is for: its rows are delivered in order.
pub(super) type Webhook = (String, Option<String>, String, String);

pub(super) fn webhook(d: &NewDelivery) -> Webhook {
    (
        d.tenant.clone(),
        d.caller.clone(),
        d.task_id.clone(),
        d.config_id.clone(),
    )
}

pub(super) struct Row {
    pub(super) delivery: NewDelivery,
    recorded: Instant,
    due: Instant,
    attempts: u32,
    /// The owner and the end of its lease, while claimed.
    lease: Option<(String, Instant)>,
    /// Reserved before its event was stored; armed once it was.
    reservation: Option<Reserved>,
    /// The event's length as JSON: what it counts against its tenant's quota.
    pub(super) bytes: u64,
}

/// What a row remembers of its reservation.
struct Reserved {
    id: String,
    log_seq: u64,
    /// After this the reserver is presumed stopped.
    hold_until: Instant,
    /// The event was stored: the row can be claimed.
    armed: bool,
}

impl Row {
    pub(super) fn leased(&self, now: Instant) -> bool {
        self.lease.as_ref().is_some_and(|(_, until)| *until > now)
    }

    /// Reserved and not armed yet.
    pub(super) fn unarmed(&self) -> bool {
        self.reservation.as_ref().is_some_and(|r| !r.armed)
    }
}

#[derive(Default)]
pub(super) struct State {
    next: i64,
    pub(super) rows: BTreeMap<i64, Row>,
}

/// An in-memory [`PushOutbox`]. It keeps [`OutboxQuota::default`] per
/// tenant unless told otherwise, counting each row as its event's length as
/// JSON.
pub struct InMemoryPushOutbox {
    state: Mutex<State>,
    quota: Option<OutboxQuota>,
}

impl Default for InMemoryPushOutbox {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            quota: Some(OutboxQuota::default()),
        }
    }
}

impl std::fmt::Debug for InMemoryPushOutbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InMemoryPushOutbox")
            .field("pending", &self.lock().rows.len())
            .finish()
    }
}

impl InMemoryPushOutbox {
    /// An empty outbox.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Bounds each tenant's rows by `quota` (X4-4).
    #[must_use]
    pub const fn with_quota(mut self, quota: OutboxQuota) -> Self {
        self.quota = Some(quota);
        self
    }

    /// Bounds no tenant's rows: [`PushOutbox::quota`] answers `None`.
    #[must_use]
    pub const fn without_quota(mut self) -> Self {
        self.quota = None;
        self
    }

    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl InMemoryPushOutbox {
    /// The quota's verdict on one more row of `bytes` for `tenant`, `mine`
    /// and `mine_total` being what this recording added before it.
    fn admit(
        &self,
        state: &State,
        tenant: &str,
        mine: Usage,
        mine_total: Usage,
        bytes: u64,
        ends_turn: bool,
    ) -> Admit {
        self.quota.map_or(Admit::Fits, |quota| {
            quota.admit(state.in_use(tenant, mine, mine_total), bytes, ends_turn)
        })
    }

    /// Inserts `deliveries` in order, each `reserved` as given; how many
    /// were dropped for the bound. All or none: a row past the quota refuses
    /// the whole recording, and nothing of it is kept.
    fn insert(
        &self,
        deliveries: Vec<NewDelivery>,
        per_webhook: usize,
        reserved: impl Fn() -> Option<Reserved>,
    ) -> a2a_protocol_types::error::A2aResult<usize> {
        let now = Instant::now();
        let mut state = self.lock();
        // What this recording changed, undone if a row of it does not fit.
        let (next, mut inserted, mut removed) = (state.next, Vec::new(), Vec::new());
        let mut added: BTreeMap<String, Usage> = BTreeMap::new();
        let mut mine_total = Usage::default();
        let mut dropped = 0;
        for delivery in deliveries {
            // Recorded already (an id is a row's identity): left as it is.
            if state
                .rows
                .values()
                .any(|row| row.delivery.delivery_id == delivery.delivery_id)
            {
                continue;
            }
            let (keep, made_room) =
                state.make_room(&webhook(&delivery), delivery.ends_turn, per_webhook, now);
            dropped += usize::from(made_room.is_some() || !keep);
            removed.extend(made_room);
            if keep {
                let bytes = serde_json::to_vec(&delivery.event)
                    .map_or(0, |b| u64::try_from(b.len()).unwrap_or(u64::MAX));
                let tenant = delivery.tenant.clone();
                let mine = added.get(&tenant).copied().unwrap_or_default();
                let verdict =
                    self.admit(&state, &tenant, mine, mine_total, bytes, delivery.ends_turn);
                if verdict != Admit::Fits {
                    for seq in inserted {
                        state.rows.remove(&seq);
                    }
                    state.rows.extend(removed);
                    state.next = next;
                    return Err(super::quota::refusal_for(&tenant, verdict));
                }
                added.insert(tenant, mine.plus(bytes));
                mine_total = mine_total.plus(bytes);
                state.next += 1;
                let seq = state.next;
                inserted.push(seq);
                state.rows.insert(
                    seq,
                    Row {
                        delivery,
                        recorded: now,
                        due: now,
                        attempts: 0,
                        lease: None,
                        reservation: reserved(),
                        bytes,
                    },
                );
            }
        }
        drop(state);
        Ok(dropped)
    }
}

impl PushOutbox for InMemoryPushOutbox {
    fn is_process_local(&self) -> bool {
        true
    }

    fn record(&self, deliveries: Vec<NewDelivery>, per_webhook: usize) -> OutboxFuture<'_, usize> {
        Box::pin(async move { self.insert(deliveries, per_webhook, || None) })
    }

    fn quota(&self) -> Option<OutboxQuota> {
        self.quota
    }

    fn supports_reservations(&self) -> bool {
        true
    }

    fn reserve<'a>(
        &'a self,
        reservation: &'a str,
        log_seq: u64,
        deliveries: Vec<NewDelivery>,
        per_webhook: usize,
        hold: Duration,
    ) -> OutboxFuture<'a, usize> {
        Box::pin(async move {
            let now = Instant::now();
            let hold_until = now.checked_add(hold).unwrap_or(now);
            self.insert(deliveries, per_webhook, || {
                Some(Reserved {
                    id: reservation.to_owned(),
                    log_seq,
                    hold_until,
                    armed: false,
                })
            })
        })
    }

    fn arm<'a>(&'a self, reservation: &'a str) -> OutboxFuture<'a, usize> {
        Box::pin(async move {
            let mut state = self.lock();
            let mut found = 0;
            for row in state.rows.values_mut() {
                if let Some(held) = row.reservation.as_mut()
                    && held.id == reservation
                {
                    held.armed = true;
                    found += 1;
                }
            }
            drop(state);
            Ok(found)
        })
    }

    fn extend_hold<'a>(&'a self, reservation: &'a str, hold: Duration) -> OutboxFuture<'a, usize> {
        Box::pin(async move {
            let now = Instant::now();
            let until = now.checked_add(hold).unwrap_or(now);
            let mut state = self.lock();
            let mut extended = 0;
            for row in state.rows.values_mut() {
                if let Some(held) = row.reservation.as_mut()
                    && held.id == reservation
                    && !held.armed
                {
                    held.hold_until = until;
                    extended += 1;
                }
            }
            drop(state);
            Ok(extended)
        })
    }

    fn release<'a>(&'a self, reservation: &'a str) -> OutboxFuture<'a, ()> {
        Box::pin(async move {
            self.lock().rows.retain(|_, row| {
                row.reservation
                    .as_ref()
                    .is_none_or(|held| held.armed || held.id != reservation)
            });
            Ok(())
        })
    }

    fn held_for_task<'a>(
        &'a self,
        tenant: &'a str,
        caller: Option<&'a str>,
        task_id: &'a str,
    ) -> OutboxFuture<'a, Vec<Held>> {
        Box::pin(async move {
            let state = self.lock();
            let mut seen = HashSet::new();
            let mut held = Vec::new();
            for row in state.rows.values() {
                let Some(reserved) = row.reservation.as_ref().filter(|r| !r.armed) else {
                    continue;
                };
                let d = &row.delivery;
                if d.tenant == tenant
                    && d.caller.as_deref() == caller
                    && d.task_id == task_id
                    && seen.insert(reserved.id.clone())
                {
                    held.push(Held {
                        reservation: reserved.id.clone(),
                        tenant: d.tenant.clone(),
                        caller: d.caller.clone(),
                        task_id: d.task_id.clone(),
                        log_seq: reserved.log_seq,
                        event: d.event.clone(),
                    });
                }
            }
            drop(state);
            Ok(held)
        })
    }

    fn supports_renewal(&self) -> bool {
        true
    }

    fn renew<'a>(&'a self, owner: &'a str, lease: Duration) -> OutboxFuture<'a, usize> {
        Box::pin(async move {
            let now = Instant::now();
            let until = now.checked_add(lease).unwrap_or(now);
            let mut state = self.lock();
            let mut renewed = 0;
            for row in state.rows.values_mut() {
                if row.leased(now)
                    && let Some((held, end)) = row.lease.as_mut()
                    && held == owner
                {
                    *end = until;
                    renewed += 1;
                }
            }
            drop(state);
            Ok(renewed)
        })
    }

    fn renew_seqs<'a>(
        &'a self,
        owner: &'a str,
        seqs: &'a [i64],
        lease: Duration,
    ) -> OutboxFuture<'a, usize> {
        Box::pin(async move {
            if seqs.is_empty() {
                return Ok(0);
            }
            let now = Instant::now();
            let until = now.checked_add(lease).unwrap_or(now);
            let unique: HashSet<i64> = seqs.iter().copied().collect();
            let mut state = self.lock();
            let mut renewed = 0;
            for seq in unique {
                if let Some(row) = state.rows.get_mut(&seq)
                    && row.leased(now)
                    && let Some((held, end)) = row.lease.as_mut()
                    && held == owner
                {
                    *end = until;
                    renewed += 1;
                }
            }
            drop(state);
            Ok(renewed)
        })
    }

    fn held(&self, limit: usize) -> OutboxFuture<'_, Vec<Held>> {
        Box::pin(async move {
            let now = Instant::now();
            let state = self.lock();
            let mut seen = HashSet::new();
            let mut held = Vec::new();
            for row in state.rows.values() {
                let Some(reserved) = row.reservation.as_ref().filter(|r| !r.armed) else {
                    continue;
                };
                if held.len() >= limit || reserved.hold_until > now {
                    continue;
                }
                if seen.insert(reserved.id.clone()) {
                    held.push(Held {
                        reservation: reserved.id.clone(),
                        tenant: row.delivery.tenant.clone(),
                        caller: row.delivery.caller.clone(),
                        task_id: row.delivery.task_id.clone(),
                        log_seq: reserved.log_seq,
                        event: row.delivery.event.clone(),
                    });
                }
            }
            drop(state);
            Ok(held)
        })
    }

    fn claim<'a>(
        &'a self,
        owner: &'a str,
        max: usize,
        lease: Duration,
    ) -> OutboxFuture<'a, Vec<ClaimedDelivery>> {
        Box::pin(async move {
            if max == 0 {
                return Ok(Vec::new());
            }
            let now = Instant::now();
            let until = now.checked_add(lease).unwrap_or(now);
            let mut state = self.lock();
            let mut active_by_tenant: std::collections::HashMap<String, usize> =
                std::collections::HashMap::new();
            for row in state.rows.values() {
                if row.leased(now) {
                    active_by_tenant
                        .entry(row.delivery.tenant.clone())
                        .and_modify(|n| *n += 1)
                        .or_insert(1);
                }
            }
            let mut earlier: HashSet<Webhook> = HashSet::new();
            let mut per_tenant_rank: std::collections::HashMap<String, usize> =
                std::collections::HashMap::new();
            let mut eligible: Vec<(usize, i64)> = Vec::new();
            for (seq, row) in &state.rows {
                // The first row of each webhook is the only one that can be
                // claimed; a later one waits for it.
                if !earlier.insert(webhook(&row.delivery)) {
                    continue;
                }
                // A reserved row holds the place and is not claimed.
                if row.due > now || row.leased(now) || row.unarmed() {
                    continue;
                }
                let active = active_by_tenant
                    .get(&row.delivery.tenant)
                    .copied()
                    .unwrap_or(0);
                let rank = per_tenant_rank
                    .entry(row.delivery.tenant.clone())
                    .and_modify(|n| *n += 1)
                    .or_insert(1);
                eligible.push((active.saturating_add(*rank), *seq));
            }
            // Interleave tenants fairly by active leases + per-tenant rank
            // before record order so a noisy tenant cannot starve others even
            // across continuous single-slot refills.
            eligible.sort_unstable();
            let mut selected: Vec<i64> =
                eligible.into_iter().take(max).map(|(_, seq)| seq).collect();
            selected.sort_unstable();
            let mut claimed = Vec::with_capacity(selected.len());
            for seq in selected {
                if let Some(row) = state.rows.get_mut(&seq) {
                    row.lease = Some((owner.to_owned(), until));
                    claimed.push(ClaimedDelivery {
                        seq,
                        delivery: row.delivery.clone(),
                        attempts: row.attempts,
                        age: now.saturating_duration_since(row.recorded),
                    });
                }
            }
            drop(state);
            Ok(claimed)
        })
    }

    fn complete(&self, seq: i64) -> OutboxFuture<'_, ()> {
        Box::pin(async move {
            self.lock().rows.remove(&seq);
            Ok(())
        })
    }

    fn retry_after<'a>(
        &'a self,
        seq: i64,
        owner: &'a str,
        after: Duration,
    ) -> OutboxFuture<'a, ()> {
        Box::pin(async move {
            let now = Instant::now();
            let mut state = self.lock();
            if let Some(row) = state.rows.get_mut(&seq)
                && row.lease.as_ref().is_some_and(|(held, _)| held == owner)
            {
                row.attempts = row.attempts.saturating_add(1);
                row.due = now.checked_add(after).unwrap_or(now);
                row.lease = None;
            }
            drop(state);
            Ok(())
        })
    }

    fn pending(&self) -> OutboxFuture<'_, usize> {
        Box::pin(async move { Ok(self.lock().rows.len()) })
    }

    fn erase_caller<'a>(&'a self, caller: &'a str) -> OutboxFuture<'a, u64> {
        Box::pin(async move { Ok(self.erase_caller_sync(caller)) })
    }

    fn export_caller<'a>(&'a self, caller: &'a str) -> OutboxFuture<'a, Vec<NewDelivery>> {
        Box::pin(async move { Ok(self.export_caller_sync(caller)) })
    }
}
