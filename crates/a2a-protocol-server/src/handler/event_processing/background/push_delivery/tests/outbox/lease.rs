// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A worker's claim on a row is a short lease it renews while it works (ADR 0037,
//! audit H14): the rows of a worker that died are free after one short lease, not
//! after the longest a delivery can take, and the rows of one that is alive are
//! not taken from it however long a delivery runs.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::*;

/// Counts its deliveries, each taking `delay` (or never ending, for `None`).
struct Slow {
    calls: AtomicUsize,
    delay: Option<Duration>,
}

impl Slow {
    fn new(delay: Option<Duration>) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            delay,
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl PushSender for Slow {
    fn send<'a>(
        &'a self,
        _url: &'a str,
        _event: &'a StreamResponse,
        _config: &'a TaskPushNotificationConfig,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            match self.delay {
                Some(delay) => tokio::time::sleep(delay).await,
                None => std::future::pending::<()>().await,
            }
            Ok(())
        })
    }
}

/// The in-memory outbox whose renewals can be made to stop, as they do when a
/// worker dies; one that does not renew at all; both for the claims below.
struct Heartbeat {
    inner: Arc<InMemoryPushOutbox>,
    beats: AtomicBool,
}

impl PushOutbox for Heartbeat {
    fn record(&self, d: Vec<NewDelivery>, cap: usize) -> OutboxFuture<'_, usize> {
        self.inner.record(d, cap)
    }
    fn claim<'a>(
        &'a self,
        owner: &'a str,
        max: usize,
        lease: Duration,
    ) -> OutboxFuture<'a, Vec<crate::push::outbox::ClaimedDelivery>> {
        self.inner.claim(owner, max, lease)
    }
    fn complete(&self, seq: i64) -> OutboxFuture<'_, ()> {
        self.inner.complete(seq)
    }
    fn retry_after<'a>(
        &'a self,
        seq: i64,
        owner: &'a str,
        after: Duration,
    ) -> OutboxFuture<'a, ()> {
        self.inner.retry_after(seq, owner, after)
    }
    fn pending(&self) -> OutboxFuture<'_, usize> {
        self.inner.pending()
    }
    fn supports_renewal(&self) -> bool {
        true
    }
    fn renew<'a>(&'a self, owner: &'a str, lease: Duration) -> OutboxFuture<'a, usize> {
        if self.beats.load(Ordering::SeqCst) {
            self.inner.renew(owner, lease)
        } else {
            Box::pin(async { Ok(0) })
        }
    }
}

fn lanes_over(s: &Setup, outbox: Arc<dyn PushOutbox>, sender: Arc<dyn PushSender>) -> PushLanes {
    PushLanes::with_outbox(
        Arc::clone(&s.store) as Arc<dyn PushConfigStore>,
        Some(sender),
        // A delivery attempt is bounded by this; here it is longer than any wait
        // below, so a slow delivery is slow and not retried.
        HandlerLimits::default().with_push_delivery_timeout(Duration::from_secs(10_000)),
        Arc::clone(&s.metrics) as Arc<dyn Metrics>,
        TaskTracker::new(),
        Some((outbox, CancellationToken::new())),
    )
}

fn completed(lanes: &PushLanes) {
    lanes.push(
        &TaskId::new("t1"),
        &make_status_event("t1", TaskState::Completed),
    );
}

/// A delivery that takes three times the lease is not taken from the worker that is
/// making it: that worker renews, and the other one finds the row leased.
#[tokio::test(start_paused = true)]
async fn a_worker_that_is_alive_keeps_its_row_past_the_lease() {
    let s = setup(&["http://a.example.com/h"]).await;
    let outbox = Arc::new(Heartbeat {
        inner: Arc::clone(&s.outbox),
        beats: AtomicBool::new(true),
    });
    let (slow, other) = (Slow::new(Some(Duration::from_secs(100))), Slow::new(None));
    let first = lanes_over(
        &s,
        Arc::clone(&outbox) as Arc<dyn PushOutbox>,
        Arc::clone(&slow) as _,
    );
    completed(&first);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(slow.calls(), 1, "the first worker has the row");
    let _second = lanes_over(&s, outbox as Arc<dyn PushOutbox>, Arc::clone(&other) as _);

    tokio::time::sleep(Duration::from_secs(290)).await;
    assert_eq!(
        other.calls(),
        0,
        "the row is not taken from a worker that renews"
    );
    drained(&s.outbox).await;
    assert_eq!(slow.calls(), 1);
}

/// A worker that stops renewing (it died) loses its row after the short lease
/// and another delivers it: well before the longest a delivery can take (the
/// lease for an outbox that does not renew is 120 s).
#[tokio::test(start_paused = true)]
async fn a_worker_that_stops_renewing_loses_its_row_after_the_short_lease() {
    let s = setup(&["http://a.example.com/h"]).await;
    let outbox = Arc::new(Heartbeat {
        inner: Arc::clone(&s.outbox),
        beats: AtomicBool::new(true),
    });
    let (dead, alive) = (Slow::new(None), Slow::new(Some(Duration::ZERO)));
    let first = lanes_over(
        &s,
        Arc::clone(&outbox) as Arc<dyn PushOutbox>,
        Arc::clone(&dead) as _,
    );
    completed(&first);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(dead.calls(), 1);
    // It dies: no more renewals. The second worker starts after.
    outbox.beats.store(false, Ordering::SeqCst);
    let _second = lanes_over(&s, outbox as Arc<dyn PushOutbox>, Arc::clone(&alive) as _);

    let started = tokio::time::Instant::now();
    tokio::time::sleep(Duration::from_secs(25)).await;
    assert_eq!(
        alive.calls(),
        0,
        "inside the lease, the row is still the first worker's"
    );
    while alive.calls() == 0 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the row stayed with a dead worker"
        );
    }
    assert!(
        started.elapsed() < Duration::from_secs(45),
        "{:?}",
        started.elapsed()
    );
}

/// The lease a worker asks for is the short one when the outbox renews and the
/// long one when it does not.
#[test]
fn the_lease_is_short_only_when_the_outbox_renews() {
    struct NoRenewal(InMemoryPushOutbox);
    impl PushOutbox for NoRenewal {
        fn record(&self, d: Vec<NewDelivery>, cap: usize) -> OutboxFuture<'_, usize> {
            self.0.record(d, cap)
        }
        fn claim<'a>(
            &'a self,
            owner: &'a str,
            max: usize,
            lease: Duration,
        ) -> OutboxFuture<'a, Vec<crate::push::outbox::ClaimedDelivery>> {
            self.0.claim(owner, max, lease)
        }
        fn complete(&self, seq: i64) -> OutboxFuture<'_, ()> {
            self.0.complete(seq)
        }
        fn retry_after<'a>(
            &'a self,
            seq: i64,
            owner: &'a str,
            after: Duration,
        ) -> OutboxFuture<'a, ()> {
            self.0.retry_after(seq, owner, after)
        }
        fn pending(&self) -> OutboxFuture<'_, usize> {
            self.0.pending()
        }
    }
    let timeout = Duration::from_secs(30);
    assert_eq!(
        outbox_worker::claim_lease(&InMemoryPushOutbox::new(), timeout),
        outbox_worker::RENEWED_LEASE
    );
    assert_eq!(
        outbox_worker::claim_lease(&NoRenewal(InMemoryPushOutbox::new()), timeout),
        outbox_worker::lease(timeout)
    );
    assert!(outbox_worker::RENEWED_LEASE >= 3 * outbox_worker::RENEW_EVERY);
}

/// A slow webhook for tenant A must not block claiming and delivering a fast
/// webhook for tenant B (continuous slot refill instead of batch barrier).
#[tokio::test(start_paused = true)]
async fn slow_tenant_webhook_does_not_stall_other_tenant_delivery() {
    use crate::store::tenant::TenantContext;

    struct PerUrlSender {
        slow_started: tokio::sync::Notify,
        release_slow: tokio::sync::Notify,
        fast_delivered: tokio::sync::Notify,
        fast_calls: AtomicUsize,
    }
    impl PushSender for PerUrlSender {
        fn send<'a>(
            &'a self,
            url: &'a str,
            _event: &'a StreamResponse,
            _config: &'a TaskPushNotificationConfig,
        ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
            let is_slow = url.contains("slow.example");
            Box::pin(async move {
                if is_slow {
                    self.slow_started.notify_one();
                    self.release_slow.notified().await;
                } else {
                    self.fast_calls.fetch_add(1, Ordering::SeqCst);
                    self.fast_delivered.notify_one();
                }
                Ok(())
            })
        }
    }

    let store = Arc::new(InMemoryPushConfigStore::new());
    TenantContext::scope("tenant-a", async {
        store
            .set(
                TaskPushNotificationConfig::new("t-slow", "http://slow.example/hook")
                    .with_id("c-a"),
            )
            .await
            .unwrap();
    })
    .await;
    TenantContext::scope("tenant-b", async {
        store
            .set(
                TaskPushNotificationConfig::new("t-fast", "http://fast.example/hook")
                    .with_id("c-b"),
            )
            .await
            .unwrap();
    })
    .await;
    let outbox = Arc::new(InMemoryPushOutbox::new());
    let sender = Arc::new(PerUrlSender {
        slow_started: tokio::sync::Notify::new(),
        release_slow: tokio::sync::Notify::new(),
        fast_delivered: tokio::sync::Notify::new(),
        fast_calls: AtomicUsize::new(0),
    });
    let shutdown = CancellationToken::new();
    let lanes = PushLanes::with_outbox(
        Arc::clone(&store) as Arc<dyn PushConfigStore>,
        Some(Arc::clone(&sender) as Arc<dyn PushSender>),
        HandlerLimits::default().with_push_delivery_timeout(Duration::from_secs(10_000)),
        Arc::new(Recorder::default()),
        TaskTracker::new(),
        Some((Arc::clone(&outbox) as Arc<dyn PushOutbox>, shutdown.clone())),
    );

    // 1. Enqueue tenant A's slow delivery first and wait until it is in flight.
    TenantContext::scope("tenant-a", async {
        lanes.push(
            &TaskId::new("t-slow"),
            &make_status_event("t-slow", TaskState::Completed),
        );
    })
    .await;
    tokio::time::timeout(Duration::from_secs(5), sender.slow_started.notified())
        .await
        .expect("tenant A slow delivery should start");

    // 2. While tenant A is STILL blocked in flight, enqueue tenant B's fast delivery.
    TenantContext::scope("tenant-b", async {
        lanes.push(
            &TaskId::new("t-fast"),
            &make_status_event("t-fast", TaskState::Completed),
        );
    })
    .await;

    // 3. Tenant B must be claimed and delivered promptly without waiting for tenant A.
    tokio::time::timeout(Duration::from_secs(5), sender.fast_delivered.notified())
        .await
        .expect("tenant B fast delivery must not be stalled by tenant A's slow webhook");
    assert_eq!(sender.fast_calls.load(Ordering::SeqCst), 1);

    sender.release_slow.notify_one();
    shutdown.cancel();
}

/// The worker's heartbeat must renew ONLY the active in-flight `seq`s, never
/// an untracked/zombie row leased under the same `owner`.
#[tokio::test(start_paused = true)]
async fn worker_heartbeat_does_not_keep_zombie_leased_row_alive_forever() {
    /// Outbox wrapper that injects a zombie leased row under the worker's
    /// `owner` on the first `claim()`, returning only the active row.
    struct InjectZombie {
        inner: Arc<InMemoryPushOutbox>,
        zombie_seq: std::sync::atomic::AtomicI64,
        injected: AtomicBool,
    }
    impl PushOutbox for InjectZombie {
        fn record(&self, d: Vec<NewDelivery>, cap: usize) -> OutboxFuture<'_, usize> {
            self.inner.record(d, cap)
        }
        fn claim<'a>(
            &'a self,
            owner: &'a str,
            max: usize,
            lease: Duration,
        ) -> OutboxFuture<'a, Vec<crate::push::outbox::ClaimedDelivery>> {
            Box::pin(async move {
                // After the initial batch is claimed (with one zombie row left
                // leased under `owner` but untracked by the worker), stop
                // returning new claims to this worker so only its heartbeat
                // renewal affects the zombie row's lease.
                if self.injected.load(Ordering::SeqCst) {
                    return Ok(Vec::new());
                }
                let mut rows = self.inner.claim(owner, max, lease).await?;
                if rows.len() >= 2 && !self.injected.swap(true, Ordering::SeqCst) {
                    let zombie = rows.remove(0);
                    self.zombie_seq.store(zombie.seq, Ordering::SeqCst);
                }
                Ok(rows)
            })
        }
        fn complete(&self, seq: i64) -> OutboxFuture<'_, ()> {
            self.inner.complete(seq)
        }
        fn retry_after<'a>(
            &'a self,
            seq: i64,
            owner: &'a str,
            after: Duration,
        ) -> OutboxFuture<'a, ()> {
            self.inner.retry_after(seq, owner, after)
        }
        fn pending(&self) -> OutboxFuture<'_, usize> {
            self.inner.pending()
        }
        fn supports_renewal(&self) -> bool {
            true
        }
        fn renew<'a>(&'a self, owner: &'a str, lease: Duration) -> OutboxFuture<'a, usize> {
            self.inner.renew(owner, lease)
        }
        fn renew_seqs<'a>(
            &'a self,
            owner: &'a str,
            seqs: &'a [i64],
            lease: Duration,
        ) -> OutboxFuture<'a, usize> {
            self.inner.renew_seqs(owner, seqs, lease)
        }
    }

    let s = setup(&["http://a.example.com/h", "http://b.example.com/h"]).await;
    let wrapper = Arc::new(InjectZombie {
        inner: Arc::clone(&s.outbox),
        zombie_seq: std::sync::atomic::AtomicI64::new(-1),
        injected: AtomicBool::new(false),
    });
    let slow = Slow::new(Some(Duration::from_secs(120)));
    let worker = lanes_over(
        &s,
        Arc::clone(&wrapper) as Arc<dyn PushOutbox>,
        Arc::clone(&slow) as _,
    );
    completed(&worker);
    tokio::time::sleep(Duration::from_secs(2)).await;
    let zombie_seq = wrapper.zombie_seq.load(Ordering::SeqCst);
    assert!(
        zombie_seq > 0,
        "zombie row must have been leased under worker's owner"
    );
    assert_eq!(slow.calls(), 1, "active row is running in worker");

    // Advance well past RENEWED_LEASE (30s) while active row runs for 120s
    // and worker heartbeats every 10s.
    tokio::time::sleep(Duration::from_secs(45)).await;
    let reclaimed = s
        .outbox
        .claim("other-worker", 10, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(
        reclaimed.len(),
        1,
        "zombie row must expire after 30s and be claimable by another worker instead of being renewed forever"
    );
    assert_eq!(reclaimed[0].seq, zombie_seq);
}

/// Dropping `PushLanes` and cancelling shutdown while a delivery is in flight
/// must still release the aborted row's lease immediately instead of losing
/// the last `Arc<Lanes>` before calling `retry_after`.
#[tokio::test(start_paused = true)]
async fn shutdown_after_dropping_lanes_still_releases_in_flight_row() {
    let s = setup(&["http://a.example.com/h"]).await;
    let slow = Slow::new(None);
    let shutdown = CancellationToken::new();
    let worker = PushLanes::with_outbox(
        Arc::clone(&s.store) as Arc<dyn PushConfigStore>,
        Some(Arc::clone(&slow) as Arc<dyn PushSender>),
        HandlerLimits::default().with_push_delivery_timeout(Duration::from_secs(10_000)),
        Arc::clone(&s.metrics) as Arc<dyn Metrics>,
        TaskTracker::new(),
        Some((
            Arc::clone(&s.outbox) as Arc<dyn PushOutbox>,
            shutdown.clone(),
        )),
    );
    completed(&worker);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(slow.calls(), 1, "row must be in flight");

    // Drop the outer PushLanes BEFORE cancelling shutdown so the spawned
    // delivery task holds the last Arc<Lanes>.
    drop(worker);
    shutdown.cancel();
    tokio::time::sleep(Duration::from_millis(50)).await;

    let reclaimed = s
        .outbox
        .claim("other-worker", 10, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(
        reclaimed.len(),
        1,
        "in-flight row must be released immediately on shutdown even after outer PushLanes is dropped"
    );
}
