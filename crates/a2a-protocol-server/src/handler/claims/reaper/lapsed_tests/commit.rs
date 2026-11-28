// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The commit point (`LeaseStore::expire`) decides each race one way: a
//! renewal before it keeps the child, one after it is refused; a
//! continuation needs the claim the pass holds. And the one lease the pass
//! cannot place is kept and reported, not deleted.

use std::sync::Mutex;

use super::*;
use crate::metrics::Metrics;

/// A renewal that lands just before the commit point wins: the deadline it
/// moved is not the one the list showed, and the pass leaves the task.
#[tokio::test]
async fn a_renewal_before_the_commit_point_keeps_the_child() {
    let f = fixture(Hook::Returns);
    f.task("t", TaskState::InputRequired, lapsed()).await;
    f.leases.renew_before_expire.store(true, Ordering::SeqCst);
    f.reaper.look_parked().await.unwrap();
    assert_eq!(f.state("t").await, TaskState::InputRequired);
    assert_eq!(f.executor.cancels.load(Ordering::SeqCst), 0);
    assert!(f.claim_is_free("t").await);
    assert!(
        f.leases.inner.renew("", "t", now_unix_ms()).await.unwrap(),
        "the renewed lease stays renewable"
    );
}

/// One that lands just after it is refused, so the parent does not take a
/// lease the child no longer has for one it has; the child is canceled.
#[tokio::test]
async fn a_renewal_after_the_commit_point_is_refused_and_the_child_ends() {
    let f = fixture(Hook::Returns);
    f.task("t", TaskState::InputRequired, lapsed()).await;
    f.leases.renew_after_expire.store(true, Ordering::SeqCst);
    f.reaper.look_parked().await.unwrap();
    assert_eq!(
        *f.leases.renewed_after.lock().unwrap(),
        Some(false),
        "refused"
    );
    assert_eq!(f.state("t").await, TaskState::Canceled);
}

/// A continuation that arrives while the pass ends the task needs the
/// task's claim, which the pass holds; once it is free the task is
/// canceled, and the continuation finds it so.
#[tokio::test]
async fn a_continuation_during_the_ending_waits_for_the_claim() {
    let f = fixture(Hook::Hangs);
    f.task("t", TaskState::InputRequired, lapsed()).await;
    let f = Arc::new(f);
    let looking = tokio::spawn({
        let f = Arc::clone(&f);
        async move { f.reaper.look_parked().await }
    });
    f.executor.started.notified().await;
    assert!(
        !f.claim_store
            .claim("", "t", "continuation", "send-token", TTL)
            .await
            .unwrap(),
        "the pass holds the claim"
    );
    looking.abort();
    let _ = looking.await;
}

/// Lease events, by name.
#[derive(Default)]
struct LeaseEvents(Mutex<Vec<String>>);

impl Metrics for LeaseEvents {
    fn on_lease(&self, event: &str) {
        self.0.lock().unwrap().push(event.to_owned());
    }
}

/// R5: on a handler that isolates callers, a lapsed lease keyed by the
/// tenant alone whose task cannot be found may be one granted before leases
/// were kept under the partition: it is kept, past the margin, and reported
/// on every pass. On a handler that shares tasks it is a lease of a task that
/// is gone, deleted past the margin.
#[tokio::test]
async fn an_unplaceable_tenant_only_lease_is_kept_and_reported_when_callers_are_isolated() {
    for isolated in [true, false] {
        let mut f = fixture(Hook::Returns);
        let events = Arc::new(LeaseEvents::default());
        f.reaper.callers_isolated = isolated;
        f.reaper.metrics = Arc::clone(&events) as Arc<dyn Metrics>;
        f.leases
            .inner
            .grant("acme", "elsewhere", 1_000, past_the_margin())
            .await
            .unwrap();
        f.reaper.look_parked().await.unwrap();
        f.reaper.look_parked().await.unwrap();
        let unresolved = events
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|e| *e == crate::metrics::control::lease::UNRESOLVED)
            .count();
        let kept = f
            .leases
            .inner
            .deadline("acme", "elsewhere")
            .await
            .unwrap()
            .is_some();
        if isolated {
            assert!(kept, "kept for an operator to drain");
            assert_eq!(unresolved, 2, "reported on each pass");
        } else {
            assert!(!kept, "a lease of a task that is gone, past the margin");
            assert_eq!(unresolved, 0);
        }
    }
}
