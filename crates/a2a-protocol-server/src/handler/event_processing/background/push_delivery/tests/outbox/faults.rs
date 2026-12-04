// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The worker given an outbox that fails: one that cannot end or release a
//! row, and one that will not take a record. The fixtures are `outbox`'s.

use super::*;

/// What `tracing` recorded at `WARN`.
#[cfg(feature = "tracing")]
#[derive(Clone, Default)]
struct Warnings(Arc<Mutex<Vec<String>>>);

#[cfg(feature = "tracing")]
impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Warnings {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        struct Text(String);
        impl tracing::field::Visit for Text {
            fn record_debug(&mut self, f: &tracing::field::Field, v: &dyn std::fmt::Debug) {
                if f.name() == "message" {
                    self.0 = format!("{v:?}");
                }
            }
        }
        if *event.metadata().level() == tracing::Level::WARN {
            let mut message = Text(String::new());
            event.record(&mut message);
            self.0.lock().unwrap().push(message.0);
        }
    }
}

/// An outbox that stores and hands out rows as the in-memory one does, but
/// cannot end one or release one.
#[cfg(feature = "tracing")]
struct CannotUpdate(Arc<InMemoryPushOutbox>);

#[cfg(feature = "tracing")]
impl PushOutbox for CannotUpdate {
    fn record(&self, rows: Vec<NewDelivery>, cap: usize) -> OutboxFuture<'_, usize> {
        self.0.record(rows, cap)
    }
    fn claim<'a>(
        &'a self,
        owner: &'a str,
        batch: usize,
        lease: Duration,
    ) -> OutboxFuture<'a, Vec<crate::push::outbox::ClaimedDelivery>> {
        self.0.claim(owner, batch, lease)
    }
    fn complete(&self, _: i64) -> OutboxFuture<'_, ()> {
        Box::pin(async { Err(A2aError::internal("database is down")) })
    }
    fn retry_after<'a>(&'a self, _: i64, _: &'a str, _: Duration) -> OutboxFuture<'a, ()> {
        Box::pin(async { Err(A2aError::internal("database is down")) })
    }
    fn pending(&self) -> OutboxFuture<'_, usize> {
        self.0.pending()
    }
}

/// A row the outbox cannot end after a delivery, or release after a failed
/// one, is claimed again once its lease runs out and delivered again; the
/// worker says so, so that the second delivery is not a surprise.
#[cfg(feature = "tracing")]
#[tokio::test(start_paused = true)]
async fn an_outbox_that_cannot_update_a_row_is_warned_about() {
    use tracing_subscriber::layer::SubscriberExt as _;

    let warnings = Warnings::default();
    let _guard =
        tracing::subscriber::set_default(tracing_subscriber::registry().with(warnings.clone()));
    for answers in [Vec::new(), vec![failed()]] {
        let mut s = setup(&["http://a.example.com/h"]).await;
        s.sender.answer("http://a.example.com/h", answers);
        let lanes = PushLanes::with_outbox(
            Arc::clone(&s.store) as Arc<dyn PushConfigStore>,
            Some(Arc::clone(&s.sender) as Arc<dyn PushSender>),
            HandlerLimits::default(),
            Arc::clone(&s.metrics) as Arc<dyn Metrics>,
            TaskTracker::new(),
            Some((
                Arc::new(CannotUpdate(Arc::clone(&s.outbox))) as Arc<dyn PushOutbox>,
                s.shutdown.clone(),
            )),
        );
        let before = warnings.0.lock().unwrap().len();
        lanes.push(
            &TaskId::new("t1"),
            &make_status_event("t1", TaskState::Completed),
        );
        s.seen.recv().await.unwrap();
        // A failed delivery says so first (`attempt`), and the update that
        // follows it says its own: look for that one, not for the next.
        let said_so = |w: &Warnings| {
            w.0.lock().unwrap()[before..]
                .iter()
                .any(|m| m.contains("the push outbox could not be updated"))
        };
        let waited = tokio::time::timeout(Duration::from_secs(10), async {
            while !said_so(&warnings) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(
            waited.is_ok(),
            "the update that failed was not warned about: {:?}",
            warnings.0.lock().unwrap()
        );
        s.shutdown.cancel();
    }
}

/// An outbox that takes no row.
struct Refuses;

impl PushOutbox for Refuses {
    fn record(&self, _: Vec<NewDelivery>, _: usize) -> OutboxFuture<'_, usize> {
        Box::pin(async { Err(A2aError::internal("database is down")) })
    }
    fn claim<'a>(
        &'a self,
        _: &'a str,
        _: usize,
        _: Duration,
    ) -> OutboxFuture<'a, Vec<crate::push::outbox::ClaimedDelivery>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn complete(&self, _: i64) -> OutboxFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    fn retry_after<'a>(&'a self, _: i64, _: &'a str, _: Duration) -> OutboxFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn pending(&self) -> OutboxFuture<'_, usize> {
        Box::pin(async { Ok(0) })
    }
}

fn refusing(s: &Setup) -> PushLanes {
    PushLanes::with_outbox(
        Arc::clone(&s.store) as Arc<dyn PushConfigStore>,
        Some(Arc::clone(&s.sender) as Arc<dyn PushSender>),
        HandlerLimits::default(),
        Arc::clone(&s.metrics) as Arc<dyn Metrics>,
        TaskTracker::new(),
        Some((Arc::new(Refuses) as Arc<dyn PushOutbox>, s.shutdown.clone())),
    )
}

/// An outbox that will not take a delivery costs nothing more than the
/// lanes did: it is delivered from memory, now, under the delivery id its
/// row was given. Until 2026-11-29 it went with none (a sender then makes
/// one up per attempt), so a repeat through the outbox later was, to the
/// webhook, a second event.
#[tokio::test(start_paused = true)]
async fn an_outbox_that_refuses_a_record_is_delivered_from_memory() {
    let mut s = setup(&["http://a.example.com/h"]).await;
    let lanes = refusing(&s);
    lanes.push(
        &TaskId::new("t1"),
        &make_status_event("t1", TaskState::Working),
    );
    let seen = s.seen.recv().await.unwrap();
    assert!(
        seen.delivery_id.is_some(),
        "from memory, under its row's id"
    );
    assert_eq!(seen.state, TaskState::Working);
}

/// An ending the outbox refused is delivered from memory under the id
/// derived from it, the id its later recording (the reaper completing an
/// owed ending) gives it: the webhook can tell the two are one delivery.
/// Found by `sqlite_a_killed_replicas_ending_reaches_the_webhook_once_under_one_id`,
/// which failed 2 of 32 runs under load with the ending sent twice, once
/// without an id.
#[tokio::test(start_paused = true)]
async fn an_ending_delivered_from_memory_keeps_its_derived_id() {
    let mut s = setup(&["http://a.example.com/h"]).await;
    let lanes = refusing(&s);
    let ending = make_status_event("t1", TaskState::Completed);
    let recorded = lanes.record_now(&TaskId::new("t1"), &ending).await;
    assert!(
        recorded.is_some_and(|r| !r.is_durable()),
        "a refused recording is not durable"
    );
    let seen = s.seen.recv().await.unwrap();
    assert_eq!(seen.state, TaskState::Completed);
    assert_eq!(
        seen.delivery_id,
        Some(super::super::super::delivery_ids::derived(
            "",
            None,
            &TaskId::new("t1"),
            "c0",
            &ending
        ))
    );
}

/// Refuses the first `refusals` records, then records into `inner`; counts
/// every record asked of it in `calls`.
struct RefusesFirst {
    inner: Arc<InMemoryPushOutbox>,
    refusals: std::sync::atomic::AtomicUsize,
    calls: std::sync::atomic::AtomicUsize,
}

impl PushOutbox for RefusesFirst {
    fn record(&self, rows: Vec<NewDelivery>, cap: usize) -> OutboxFuture<'_, usize> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let left = self.refusals.load(std::sync::atomic::Ordering::SeqCst);
        if left > 0 {
            self.refusals
                .store(left - 1, std::sync::atomic::Ordering::SeqCst);
            return Box::pin(async { Err(A2aError::internal("database is down")) });
        }
        self.inner.record(rows, cap)
    }
    fn claim<'a>(
        &'a self,
        owner: &'a str,
        limit: usize,
        lease: Duration,
    ) -> OutboxFuture<'a, Vec<crate::push::outbox::ClaimedDelivery>> {
        self.inner.claim(owner, limit, lease)
    }
    fn complete(&self, seq: i64) -> OutboxFuture<'_, ()> {
        self.inner.complete(seq)
    }
    fn retry_after<'a>(&'a self, seq: i64, why: &'a str, after: Duration) -> OutboxFuture<'a, ()> {
        self.inner.retry_after(seq, why, after)
    }
    fn pending(&self) -> OutboxFuture<'_, usize> {
        self.inner.pending()
    }
}

/// Under `DurableProduction` (X3-9) a lane's delivery the outbox refused is
/// not left to the one attempt from memory: it is recorded again, under the
/// id it was sent from memory with, once the outbox takes rows, and the
/// worker delivers it from there. Before, nothing recorded it: the outbox
/// never held the row.
#[tokio::test(start_paused = true)]
async fn a_refused_delivery_is_recorded_again_under_its_id_when_kept() {
    let mut s = setup(&["http://a.example.com/h"]).await;
    let inner = Arc::new(InMemoryPushOutbox::new());
    let lanes = PushLanes::with_outbox(
        Arc::clone(&s.store) as Arc<dyn PushConfigStore>,
        Some(Arc::clone(&s.sender) as Arc<dyn PushSender>),
        HandlerLimits::default(),
        Arc::clone(&s.metrics) as Arc<dyn Metrics>,
        TaskTracker::new(),
        Some((
            Arc::new(RefusesFirst {
                inner: Arc::clone(&inner),
                refusals: std::sync::atomic::AtomicUsize::new(2),
                calls: std::sync::atomic::AtomicUsize::new(0),
            }) as Arc<dyn PushOutbox>,
            s.shutdown.clone(),
        )),
    );
    lanes.keep_unrecorded();
    lanes.push(
        &TaskId::new("t1"),
        &make_status_event("t1", TaskState::Working),
    );
    let from_memory = s.seen.recv().await.unwrap();
    let id = from_memory
        .delivery_id
        .clone()
        .expect("sent under its row's id");
    // Once recorded, the worker delivers it under the same id.
    let again = tokio::time::timeout(Duration::from_secs(600), s.seen.recv())
        .await
        .expect("recorded again and delivered from the outbox")
        .unwrap();
    assert_eq!(
        again.delivery_id.as_deref(),
        Some(id.as_str()),
        "one identity"
    );
    assert_eq!(again.state, TaskState::Working);
    drained(&inner).await;
}

/// Without it, the lane makes the one attempt from memory and moves on, as
/// documented: the outbox never holds the row.
#[tokio::test(start_paused = true)]
async fn a_refused_delivery_is_not_recorded_again_by_default() {
    let mut s = setup(&["http://a.example.com/h"]).await;
    let inner = Arc::new(InMemoryPushOutbox::new());
    let lanes = PushLanes::with_outbox(
        Arc::clone(&s.store) as Arc<dyn PushConfigStore>,
        Some(Arc::clone(&s.sender) as Arc<dyn PushSender>),
        HandlerLimits::default(),
        Arc::clone(&s.metrics) as Arc<dyn Metrics>,
        TaskTracker::new(),
        Some((
            Arc::new(RefusesFirst {
                inner: Arc::clone(&inner),
                refusals: std::sync::atomic::AtomicUsize::new(2),
                calls: std::sync::atomic::AtomicUsize::new(0),
            }) as Arc<dyn PushOutbox>,
            s.shutdown.clone(),
        )),
    );
    lanes.push(
        &TaskId::new("t1"),
        &make_status_event("t1", TaskState::Working),
    );
    assert!(s.seen.recv().await.unwrap().delivery_id.is_some());
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert!(s.seen.try_recv().is_err(), "sent once");
}

/// An outbox that never takes rows again does not hold the lane past
/// shutdown: the job ends at the handler's shutdown, the delivery sent once
/// from memory, and the lane is idle.
#[tokio::test(start_paused = true)]
async fn a_kept_delivery_does_not_hold_the_lane_past_shutdown() {
    let mut s = setup(&["http://a.example.com/h"]).await;
    let lanes = refusing(&s);
    lanes.keep_unrecorded();
    lanes.push(
        &TaskId::new("t1"),
        &make_status_event("t1", TaskState::Working),
    );
    assert!(s.seen.recv().await.unwrap().delivery_id.is_some());
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(!lanes.is_idle(), "still trying to record it");
    s.shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !lanes.is_idle() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the lane is idle after shutdown");
}

/// Kept lanes over an outbox whose quota no event fits (X4-4), refusing
/// `transient` records first as a database that is down does.
fn oversized(s: &Setup, transient: usize) -> (PushLanes, Arc<RefusesFirst>) {
    let outbox = Arc::new(RefusesFirst {
        inner: Arc::new(InMemoryPushOutbox::new().with_quota(crate::push::OutboxQuota::new(1, 1))),
        refusals: std::sync::atomic::AtomicUsize::new(transient),
        calls: std::sync::atomic::AtomicUsize::new(0),
    });
    let lanes = PushLanes::with_outbox(
        Arc::clone(&s.store) as Arc<dyn PushConfigStore>,
        Some(Arc::clone(&s.sender) as Arc<dyn PushSender>),
        HandlerLimits::default(),
        Arc::clone(&s.metrics) as Arc<dyn Metrics>,
        TaskTracker::new(),
        Some((
            Arc::clone(&outbox) as Arc<dyn PushOutbox>,
            s.shutdown.clone(),
        )),
    );
    lanes.keep_unrecorded();
    (lanes, outbox)
}

/// Deliveries the outbox refuses for good (X4-4) are sent once from memory
/// and not recorded again, even on lanes that keep what was refused: no room
/// will be made for them, so asking again only holds the lane.
#[tokio::test(start_paused = true)]
async fn an_oversized_delivery_is_not_recorded_again_when_kept() {
    let mut s = setup(&["http://a.example.com/h"]).await;
    let (lanes, outbox) = oversized(&s, 0);
    lanes.push(
        &TaskId::new("t1"),
        &make_status_event("t1", TaskState::Working),
    );
    assert!(s.seen.recv().await.unwrap().delivery_id.is_some());
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert!(s.seen.try_recv().is_err(), "sent once");
    assert_eq!(
        outbox.calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "recorded again"
    );
    assert!(
        lanes.is_idle(),
        "the lane is held by deliveries no room will hold"
    );
    assert!(
        s.metrics.outcomes().iter().any(|o| o == "oversized"),
        "{:?}",
        s.metrics.outcomes()
    );
}

/// A refusal for good that comes after a passing one (the database was down,
/// then the event proved larger than the quota) ends the recording again: the
/// lane is not held until shutdown.
#[tokio::test(start_paused = true)]
async fn an_oversized_refusal_ends_recording_again() {
    let mut s = setup(&["http://a.example.com/h"]).await;
    let (lanes, outbox) = oversized(&s, 1);
    lanes.push(
        &TaskId::new("t1"),
        &make_status_event("t1", TaskState::Working),
    );
    assert!(s.seen.recv().await.unwrap().delivery_id.is_some());
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert!(
        lanes.is_idle(),
        "still recording a delivery the outbox refused for good"
    );
    assert_eq!(outbox.calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert!(s.seen.try_recv().is_err(), "sent once");
    assert_eq!(
        s.metrics
            .outcomes()
            .iter()
            .filter(|o| *o == "oversized")
            .count(),
        1,
        "{:?}",
        s.metrics.outcomes()
    );
}
