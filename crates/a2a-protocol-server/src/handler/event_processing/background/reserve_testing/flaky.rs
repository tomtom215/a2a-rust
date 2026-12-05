// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! An outbox whose calls can be made to fail, as they do while the outbox
//! database is down: `reserve_testing`'s, split out for length.

use std::sync::Arc;

/// An outbox that is the in-memory one, except that reserving can be made to
/// fail, as it does while the outbox database is down.
pub(in crate::handler::event_processing) struct Flaky {
    pub(in crate::handler::event_processing) inner: Arc<dyn crate::push::outbox::PushOutbox>,
    pub(in crate::handler::event_processing) fail_reserve: std::sync::atomic::AtomicBool,
    /// `record` fails too: the outbox takes nothing (R-005).
    pub(in crate::handler::event_processing) fail_record: std::sync::atomic::AtomicBool,
    /// `release` fails and removes nothing, as it does while the outbox
    /// database is down.
    pub(in crate::handler::event_processing) fail_release: std::sync::atomic::AtomicBool,
    /// `arm` fails and arms nothing.
    pub(in crate::handler::event_processing) fail_arm: std::sync::atomic::AtomicBool,
    /// `extend_hold` fails: an outbox that cannot renew a hold, or is down.
    pub(in crate::handler::event_processing) fail_extend: std::sync::atomic::AtomicBool,
    /// `claim` finds nothing: a webhook that does not take its deliveries
    /// yet, so its rows wait in the outbox (R-004).
    pub(in crate::handler::event_processing) hold_claims: std::sync::atomic::AtomicBool,
    /// How many times a worker asked for the reservations to settle.
    pub(in crate::handler::event_processing) held_calls: std::sync::atomic::AtomicUsize,
    /// How many times a hold was asked to be extended.
    pub(in crate::handler::event_processing) extend_calls: std::sync::atomic::AtomicUsize,
}

impl Flaky {
    pub(in crate::handler::event_processing) fn new(
        inner: Arc<dyn crate::push::outbox::PushOutbox>,
    ) -> Self {
        Self {
            inner,
            fail_reserve: std::sync::atomic::AtomicBool::new(false),
            fail_record: std::sync::atomic::AtomicBool::new(false),
            fail_release: std::sync::atomic::AtomicBool::new(false),
            fail_arm: std::sync::atomic::AtomicBool::new(false),
            fail_extend: std::sync::atomic::AtomicBool::new(false),
            hold_claims: std::sync::atomic::AtomicBool::new(false),
            held_calls: std::sync::atomic::AtomicUsize::new(0),
            extend_calls: std::sync::atomic::AtomicUsize::new(0),
        }
    }
}

type O<'a, T> = crate::push::outbox::OutboxFuture<'a, T>;

impl crate::push::outbox::PushOutbox for Flaky {
    fn record(&self, d: Vec<crate::push::outbox::NewDelivery>, cap: usize) -> O<'_, usize> {
        if self.fail_record.load(std::sync::atomic::Ordering::SeqCst) {
            return Box::pin(async {
                Err(a2a_protocol_types::error::A2aError::internal(
                    "the push outbox is down",
                ))
            });
        }
        self.inner.record(d, cap)
    }
    fn claim<'a>(
        &'a self,
        owner: &'a str,
        max: usize,
        lease: std::time::Duration,
    ) -> O<'a, Vec<crate::push::outbox::ClaimedDelivery>> {
        if self.hold_claims.load(std::sync::atomic::Ordering::SeqCst) {
            return Box::pin(async { Ok(Vec::new()) });
        }
        self.inner.claim(owner, max, lease)
    }
    fn complete(&self, seq: i64) -> O<'_, ()> {
        self.inner.complete(seq)
    }
    fn retry_after<'a>(
        &'a self,
        seq: i64,
        owner: &'a str,
        after: std::time::Duration,
    ) -> O<'a, ()> {
        self.inner.retry_after(seq, owner, after)
    }
    fn pending(&self) -> O<'_, usize> {
        self.inner.pending()
    }
    fn supports_renewal(&self) -> bool {
        true
    }
    fn renew<'a>(&'a self, owner: &'a str, lease: std::time::Duration) -> O<'a, usize> {
        self.inner.renew(owner, lease)
    }
    fn supports_reservations(&self) -> bool {
        true
    }
    fn quota(&self) -> Option<crate::push::outbox::OutboxQuota> {
        self.inner.quota()
    }
    fn reserve<'a>(
        &'a self,
        reservation: &'a str,
        log_seq: u64,
        d: Vec<crate::push::outbox::NewDelivery>,
        cap: usize,
        hold: std::time::Duration,
    ) -> O<'a, usize> {
        if self.fail_reserve.load(std::sync::atomic::Ordering::SeqCst) {
            return Box::pin(async {
                Err(a2a_protocol_types::error::A2aError::internal(
                    "the push outbox is down",
                ))
            });
        }
        self.inner.reserve(reservation, log_seq, d, cap, hold)
    }
    fn arm<'a>(&'a self, reservation: &'a str) -> O<'a, usize> {
        if self.fail_arm.load(std::sync::atomic::Ordering::SeqCst) {
            return Box::pin(async {
                Err(a2a_protocol_types::error::A2aError::internal(
                    "the push outbox is down",
                ))
            });
        }
        self.inner.arm(reservation)
    }
    fn release<'a>(&'a self, reservation: &'a str) -> O<'a, ()> {
        if self.fail_release.load(std::sync::atomic::Ordering::SeqCst) {
            return Box::pin(async {
                Err(a2a_protocol_types::error::A2aError::internal(
                    "the push outbox is down",
                ))
            });
        }
        self.inner.release(reservation)
    }
    fn extend_hold<'a>(&'a self, reservation: &'a str, hold: std::time::Duration) -> O<'a, usize> {
        self.extend_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.fail_extend.load(std::sync::atomic::Ordering::SeqCst) {
            return Box::pin(async {
                Err(a2a_protocol_types::error::A2aError::unsupported_operation(
                    "this push outbox does not extend the hold of a reservation",
                ))
            });
        }
        self.inner.extend_hold(reservation, hold)
    }
    fn held(&self, limit: usize) -> O<'_, Vec<crate::push::outbox::Held>> {
        self.held_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.held(limit)
    }
    fn held_for_task<'a>(
        &'a self,
        tenant: &'a str,
        caller: Option<&'a str>,
        task_id: &'a str,
    ) -> O<'a, Vec<crate::push::outbox::Held>> {
        self.inner.held_for_task(tenant, caller, task_id)
    }
}
