// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Tests for the bounded lookup: at most the limit's worth of blocking
//! threads, and a permit that outlives a caller that stopped waiting.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use super::*;

fn one_address() -> Vec<SocketAddr> {
    vec!["203.0.113.1:80".parse().expect("address")]
}

/// Six lookups that each hold a thread for 40 ms, against a limit of two:
/// never more than two run at once, and all six finish.
#[tokio::test]
async fn no_more_lookups_run_than_the_limit_allows() {
    let limit = Arc::new(Semaphore::new(2));
    let running = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));

    let mut tasks = Vec::new();
    for _ in 0..6 {
        let (limit, running, most) = (Arc::clone(&limit), Arc::clone(&running), Arc::clone(&most));
        tasks.push(tokio::spawn(async move {
            run_bounded(&limit, move || {
                let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                most.fetch_max(now, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(40));
                running.fetch_sub(1, Ordering::SeqCst);
                Ok(one_address())
            })
            .await
        }));
    }
    for task in tasks {
        task.await.expect("task").expect("lookup");
    }
    assert_eq!(
        most.load(Ordering::SeqCst),
        2,
        "two ran together, never three"
    );
    assert_eq!(limit.available_permits(), 2, "every permit came back");
}

/// The audit's scenario: the caller's timeout fires and it stops waiting, but
/// the thread is still inside the resolver. The permit must still be taken
/// until it returns, or a stream of abandoned lookups would hold unbounded
/// threads.
#[tokio::test]
async fn an_abandoned_lookup_keeps_its_permit_until_the_thread_returns() {
    let limit = Arc::new(Semaphore::new(1));
    let (release, blocked) = mpsc::channel::<()>();
    let (started_tx, started_rx) = mpsc::channel::<()>();

    let slow = run_bounded(&limit, move || {
        started_tx.send(()).expect("started");
        let _ = blocked.recv();
        Ok(one_address())
    });
    let abandoned = tokio::time::timeout(Duration::from_millis(100), slow).await;
    assert!(abandoned.is_err(), "the caller gave up");
    started_rx.recv().expect("the thread did start");
    assert_eq!(
        limit.available_permits(),
        0,
        "the thread is still in the resolver, so the permit is still out"
    );

    // A second lookup waits for the permit inside its own timeout and gives up.
    let second = tokio::time::timeout(
        Duration::from_millis(100),
        run_bounded(&limit, || Ok(one_address())),
    )
    .await;
    assert!(second.is_err(), "no permit, so it waited");

    release.send(()).expect("release the thread");
    let mut waited = 0;
    while limit.available_permits() == 0 {
        assert!(waited < 100, "the permit never came back");
        tokio::time::sleep(Duration::from_millis(20)).await;
        waited += 1;
    }
    run_bounded(&limit, || Ok(one_address()))
        .await
        .expect("a lookup runs once the thread has returned");
}

/// A lookup's own error comes back as it is, not as a bound being hit.
#[tokio::test]
async fn a_lookup_error_is_passed_through() {
    let limit = Arc::new(Semaphore::new(1));
    let err = run_bounded(&limit, || {
        Err(io::Error::new(io::ErrorKind::NotFound, "no such host"))
    })
    .await
    .expect_err("fails");
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    assert_eq!(limit.available_permits(), 1);
}

/// The real lookup, which needs no network for `localhost`.
#[tokio::test]
async fn lookup_host_resolves_localhost() {
    let addrs = lookup_host("localhost:8080".to_owned())
        .await
        .expect("resolves");
    assert_ne!(addrs, Vec::<SocketAddr>::new());
    assert!(
        addrs
            .iter()
            .all(|a| a.ip().is_loopback() && a.port() == 8080)
    );
}

/// One tenant saturating its lookup permits MUST NOT starve another tenant's
/// DNS lookup.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tenant_a_flooding_lookups_does_not_starve_tenant_b() {
    use crate::store::tenant::TenantContext;
    use std::sync::{Condvar, Mutex};

    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let (started_tx, mut started_rx) = tokio::sync::mpsc::unbounded_channel::<()>();

    // Flood `MAX_CONCURRENT_LOOKUPS` slow lookups from tenant A.
    // Pre-fix, a single global semaphore allows tenant A to occupy every permit
    // so tenant B times out. Post-fix, tenant A is capped to its per-tenant
    // partition so tenant B runs immediately.
    let mut tenant_a_tasks = Vec::with_capacity(MAX_CONCURRENT_LOOKUPS);
    for _ in 0..MAX_CONCURRENT_LOOKUPS {
        let gate = Arc::clone(&gate);
        let started_tx = started_tx.clone();
        tenant_a_tasks.push(tokio::spawn(TenantContext::scope("tenant-a", async move {
            let tenant = TenantContext::current();
            run_for_tenant(&LOOKUPS, &tenant, move || {
                let _ = started_tx.send(());
                let (lock, cvar) = &*gate;
                let mut open = lock.lock().unwrap();
                while !*open {
                    open = cvar.wait(open).unwrap();
                }
                drop(open);
                Ok(one_address())
            })
            .await
        })));
    }

    // Wait for tenant-a's per-tenant cap to fill, verifying it never exceeds
    // MAX_CONCURRENT_LOOKUPS_PER_TENANT.
    for _ in 0..MAX_CONCURRENT_LOOKUPS_PER_TENANT {
        started_rx.recv().await.expect("tenant-a started");
    }
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        started_rx.try_recv().is_err(),
        "tenant A must not occupy more than MAX_CONCURRENT_LOOKUPS_PER_TENANT slots"
    );

    // Tenant B must complete promptly while tenant A's lookups are blocked.
    let tenant_b = tokio::time::timeout(
        Duration::from_millis(300),
        TenantContext::scope("tenant-b", lookup_host("127.0.0.1:8080".to_owned())),
    )
    .await;

    // Always unblock tenant A's threads before asserting so threads never leak.
    {
        let (lock, cvar) = &*gate;
        let mut open = lock.lock().unwrap();
        *open = true;
        drop(open);
        cvar.notify_all();
    }
    for task in tenant_a_tasks {
        let _ = task.await;
    }

    let addrs = tenant_b
        .expect("tenant B was starved by tenant A's slow DNS lookups")
        .expect("tenant B lookup succeeded");
    assert_eq!(addrs, vec!["127.0.0.1:8080".parse::<SocketAddr>().unwrap()]);
}

/// Unbounded random tenant identifiers cannot grow the per-tenant semaphore
/// table past `max_tracked_tenants`, and completed tenants are evicted cleanly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn per_tenant_table_is_bounded_and_evicts_idle_tenants() {
    let cap = 8;
    let limiter = Arc::new(LookupLimiter::new(16, 2, cap));
    let peak_tracked = Arc::new(AtomicUsize::new(0));

    let mut tasks = Vec::with_capacity(64);
    for i in 0..64 {
        let limiter = Arc::clone(&limiter);
        let peak_tracked = Arc::clone(&peak_tracked);
        tasks.push(tokio::spawn(async move {
            let tenant = format!("random-tenant-{i}");
            let limiter_inside = Arc::clone(&limiter);
            run_for_tenant(&limiter, &tenant, move || {
                peak_tracked.fetch_max(limiter_inside.tracked_tenant_count(), Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(5));
                Ok(one_address())
            })
            .await
        }));
    }
    for task in tasks {
        task.await.expect("task").expect("lookup");
    }

    assert!(
        peak_tracked.load(Ordering::SeqCst) <= cap,
        "tracked tenant map exceeded cap {cap}: {}",
        peak_tracked.load(Ordering::SeqCst)
    );
    assert_eq!(
        limiter.tracked_tenant_count(),
        0,
        "idle tenants must be evicted after completion"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_waiters_evict_idle_tenant_entries_without_leaking() {
    let limiter = Arc::new(LookupLimiter::new(4, 1, 8));
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let (started_tx, started_rx) = mpsc::channel::<()>();

    // Occupy tenant-a's sole per-tenant permit.
    let limiter_a = Arc::clone(&limiter);
    let holder = tokio::spawn(async move {
        run_for_tenant(&limiter_a, "tenant-a", move || {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
            Ok(one_address())
        })
        .await
    });
    started_rx.recv().expect("holder started");

    // Queue a second tenant-a waiter and cancel it while waiting on `tenant_sem`.
    let cancelled = tokio::time::timeout(
        Duration::from_millis(50),
        run_for_tenant(&limiter, "tenant-a", || Ok(one_address())),
    )
    .await;
    assert!(cancelled.is_err(), "second waiter timed out while queued");

    // Release the holder and ensure tenant-a is completely evicted.
    release_tx.send(()).expect("release");
    holder.await.expect("join").expect("lookup");
    assert_eq!(
        limiter.tracked_tenant_count(),
        0,
        "cancelled waiters must not prevent eviction of idle tenant entries"
    );
}
