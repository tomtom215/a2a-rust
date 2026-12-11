// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The kill points of `killed.rs` with a persistent push outbox, a
//! persistent push-config store and a webhook (X2-26): the replica that dies
//! records what it records in the shared outbox and delivers nothing (its
//! outbox worker claims nothing, as a dead process claims nothing), and the
//! surviving replica's worker delivers what is owed.
//!
//! What a webhook is promised (`push::outbox`): the ending at least once,
//! and a repeat under the same `A2A-Delivery-Id`, so that it can tell a
//! retry from a second ending. So each kill point asserts that the ending
//! was delivered, that every delivery of it carries one delivery id, and
//! that the outbox holds nothing afterwards. With the `audit` feature the
//! task store is the audited one over a persistent audit log, and the chain
//! has the ending once, as a `task.event`, and verifies.
//!
//! Simulated death, as in `killed.rs`: the dead replica's futures stop and
//! its claim is neither renewed nor released; no process is killed.

use std::sync::Mutex;

use a2a_protocol_types::push::TaskPushNotificationConfig;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::*;
use crate::push::outbox::{ClaimedDelivery, Held, NewDelivery, OutboxFuture};
use crate::push::{PushConfigStore, PushOutbox, PushSender, current_delivery_id};

/// Each delivery's event and delivery id.
#[derive(Default)]
pub(super) struct Sink(pub(super) Mutex<Vec<(StreamResponse, Option<String>)>>);

impl PushSender for Sink {
    fn send<'a>(
        &'a self,
        _url: &'a str,
        event: &'a StreamResponse,
        _config: &'a TaskPushNotificationConfig,
    ) -> Fut<'a, ()> {
        self.0
            .lock()
            .unwrap()
            .push((event.clone(), current_delivery_id()));
        Box::pin(async { Ok(()) })
    }
    fn allows_private_urls(&self) -> bool {
        true
    }
}

/// The dead replica's view of the shared outbox: what it writes reaches the
/// outbox, and it claims and settles nothing, so every delivery is the
/// survivor's. The third field counts the reservations it made.
pub(super) struct ClaimsNothing(
    pub(super) Arc<dyn PushOutbox>,
    pub(super) Refuse,
    pub(super) Arc<std::sync::atomic::AtomicUsize>,
);

/// Whether the dead replica's view refuses every record and reservation, as
/// an outbox that is down at that moment does.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Refuse {
    Nothing,
    Records,
}

impl PushOutbox for ClaimsNothing {
    fn is_process_local(&self) -> bool {
        self.0.is_process_local()
    }
    fn durability(&self) -> crate::store::Durability {
        self.0.durability()
    }
    fn record(&self, deliveries: Vec<NewDelivery>, per_webhook: usize) -> OutboxFuture<'_, usize> {
        if self.1 == Refuse::Records {
            return Box::pin(async {
                Err(a2a_protocol_types::error::A2aError::internal(
                    "the outbox is down",
                ))
            });
        }
        self.0.record(deliveries, per_webhook)
    }
    fn claim<'a>(
        &'a self,
        _owner: &'a str,
        _max: usize,
        _lease: Duration,
    ) -> OutboxFuture<'a, Vec<ClaimedDelivery>> {
        Box::pin(async { Ok(Vec::new()) })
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
    fn supports_renewal(&self) -> bool {
        self.0.supports_renewal()
    }
    fn renew<'a>(&'a self, owner: &'a str, lease: Duration) -> OutboxFuture<'a, usize> {
        self.0.renew(owner, lease)
    }
    fn supports_reservations(&self) -> bool {
        self.0.supports_reservations()
    }
    fn quota(&self) -> Option<crate::push::outbox::OutboxQuota> {
        self.0.quota()
    }
    fn reserve<'a>(
        &'a self,
        reservation: &'a str,
        log_seq: u64,
        deliveries: Vec<NewDelivery>,
        per_webhook: usize,
        hold: Duration,
    ) -> OutboxFuture<'a, usize> {
        if self.1 == Refuse::Records {
            return Box::pin(async {
                Err(a2a_protocol_types::error::A2aError::internal(
                    "the outbox is down",
                ))
            });
        }
        self.2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.0
            .reserve(reservation, log_seq, deliveries, per_webhook, hold)
    }
    fn arm<'a>(&'a self, reservation: &'a str) -> OutboxFuture<'a, usize> {
        self.0.arm(reservation)
    }
    fn release<'a>(&'a self, reservation: &'a str) -> OutboxFuture<'a, ()> {
        self.0.release(reservation)
    }
    fn extend_hold<'a>(&'a self, reservation: &'a str, hold: Duration) -> OutboxFuture<'a, usize> {
        self.0.extend_hold(reservation, hold)
    }
    fn held_for_task<'a>(
        &'a self,
        tenant: &'a str,
        caller: Option<&'a str>,
        task_id: &'a str,
    ) -> OutboxFuture<'a, Vec<Held>> {
        self.0.held_for_task(tenant, caller, task_id)
    }
    fn held(&self, _limit: usize) -> OutboxFuture<'_, Vec<Held>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

/// A handler's push lanes over `outbox` and `configs`, delivering to `sink`.
pub(super) fn lanes(
    configs: &Arc<dyn PushConfigStore>,
    sink: &Arc<Sink>,
    outbox: Arc<dyn PushOutbox>,
    tasks: &Arc<dyn TaskStore>,
) -> crate::handler::PushLanes {
    crate::handler::PushLanes::with_reservations(
        Arc::clone(configs),
        Some(Arc::clone(sink) as Arc<dyn PushSender>),
        crate::limits::HandlerLimits::default(),
        Arc::new(crate::metrics::NoopMetrics),
        TaskTracker::new(),
        Some((outbox, CancellationToken::new())),
        Some(Arc::clone(tasks)),
    )
}

/// The audit store of a kill test's database, when the feature is on.
#[cfg(feature = "audit")]
pub(super) type Audit = Arc<dyn crate::audit::AuditStore>;
#[cfg(not(feature = "audit"))]
pub(super) type Audit = ();

/// What a kill test's database holds, every store opened from one URL: the
/// replicas of one test, and the process that is killed, share them as a
/// deployment's replicas share a database.
pub(super) struct Stores {
    /// Audited into `audit` when the feature is on.
    pub(super) tasks: Arc<dyn TaskStore>,
    pub(super) leases: Arc<dyn LeaseStore>,
    pub(super) outbox: Arc<dyn PushOutbox>,
    pub(super) configs: Arc<dyn PushConfigStore>,
    #[cfg_attr(
        not(feature = "audit"),
        allow(dead_code, reason = "read by the audit assertions")
    )]
    pub(super) audit: Audit,
}

/// Opens every store of the database at `url` (`sqlite://...` or a
/// PostgreSQL URL whose `search_path` is the test's own schema).
pub(super) async fn open(url: &str) -> Stores {
    #[cfg(feature = "sqlite")]
    if url.starts_with("sqlite:") {
        #[cfg(feature = "audit")]
        let audit: Audit = Arc::new(crate::audit::SqliteAuditStore::new(url).await.unwrap());
        #[cfg(not(feature = "audit"))]
        let audit: Audit = ();
        return audited(Stores {
            tasks: Arc::new(crate::store::SqliteTaskStore::new(url).await.unwrap()),
            leases: Arc::new(crate::store::SqliteLeaseStore::new(url).await.unwrap()),
            outbox: Arc::new(crate::push::SqlitePushOutbox::new(url).await.unwrap()),
            configs: Arc::new(crate::push::SqlitePushConfigStore::new(url).await.unwrap()),
            audit,
        });
    }
    #[cfg(feature = "postgres")]
    {
        #[cfg(feature = "audit")]
        let audit: Audit = Arc::new(crate::audit::PostgresAuditStore::new(url).await.unwrap());
        #[cfg(not(feature = "audit"))]
        let audit: Audit = ();
        let pool = sqlx::PgPool::connect(url).await.unwrap();
        audited(Stores {
            tasks: Arc::new(crate::store::PostgresTaskStore::new(url).await.unwrap()),
            leases: Arc::new(
                crate::store::PostgresLeaseStore::from_pool(pool)
                    .await
                    .unwrap(),
            ),
            outbox: Arc::new(crate::push::PostgresPushOutbox::new(url).await.unwrap()),
            configs: Arc::new(
                crate::push::postgres_config_store::PostgresPushConfigStore::new(url)
                    .await
                    .unwrap(),
            ),
            audit,
        })
    }
    #[cfg(not(feature = "postgres"))]
    panic!("no store for {url}")
}

/// `stores` with its task store audited, when the feature is on.
fn audited(stores: Stores) -> Stores {
    #[cfg(feature = "audit")]
    {
        let log = Arc::new(crate::audit::AuditLog::new(Arc::clone(&stores.audit)));
        Stores {
            tasks: Arc::new(crate::audit::AuditedTaskStore {
                inner: stores.tasks,
                log,
                metrics: Arc::new(crate::metrics::NoopMetrics),
            }),
            ..stores
        }
    }
    #[cfg(not(feature = "audit"))]
    stores
}

/// The URL of a SQLite database of its own, and its path.
#[cfg(feature = "sqlite")]
pub(super) fn sqlite_database() -> (String, std::path::PathBuf) {
    let path = std::env::temp_dir().join(format!("a2a-killed-{}.db", uuid::Uuid::new_v4()));
    (format!("sqlite://{}?mode=rwc", path.display()), path)
}

/// A PostgreSQL schema of its own, and the URL whose `search_path` it is.
#[cfg(feature = "postgres")]
pub(super) async fn postgres_database() -> (String, String) {
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let schema = format!("a2a_killed_{}", uuid::Uuid::new_v4().simple());
    let admin = sqlx::PgPool::connect(&url).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .unwrap();
    let sep = if url.contains('?') { '&' } else { '?' };
    (
        format!("{url}{sep}options=-c%20search_path%3D{schema}"),
        schema,
    )
}

/// The push config the tests' task `id` is delivered to.
pub(super) async fn subscribe(configs: &Arc<dyn PushConfigStore>, id: &str) {
    configs
        .set(TaskPushNotificationConfig::new(id, "http://127.0.0.1:9/hook").with_id("hook"))
        .await
        .unwrap();
}

/// What the webhook was sent, once the survivor's worker has emptied the
/// outbox: the ending, under one delivery id, from the outbox; and, with
/// the audit feature, the ending once in a chain that verifies.
pub(super) async fn delivered_once(
    stores: &Stores,
    sink: &Sink,
    id: &str,
    at: Point,
) -> Option<String> {
    let sent = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let sent = sink.0.lock().unwrap().clone();
            if !sent.is_empty() && stores.outbox.pending().await.unwrap() == 0 {
                return sent;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{at:?}: the ending was never delivered, or rows are left"));
    assert!(
        sent.iter().all(|(event, _)| matches!(
            event,
            StreamResponse::StatusUpdate(update) if update.status.state == TaskState::Canceled
        )),
        "{at:?}: only the ending: {sent:?}"
    );
    let ids: std::collections::BTreeSet<_> = sent.iter().map(|(_, id)| id.clone()).collect();
    assert_eq!(
        ids.len(),
        1,
        "{at:?}: every delivery of the one ending under one delivery id: {sent:?}"
    );
    assert!(ids.iter().all(Option::is_some), "{at:?}: from the outbox");
    #[cfg(feature = "audit")]
    {
        let records = stores.audit.read("", 0, 10_000).await.unwrap();
        let canceled = serde_json::to_value(TaskState::Canceled).unwrap();
        let endings = records
            .iter()
            .filter(|r| {
                r.kind == a2a_protocol_extensions::audit::kind::TASK_EVENT
                    && r.task_id.as_deref() == Some(id)
                    && r.state.as_deref() == canceled.as_str()
            })
            .count();
        assert_eq!(endings, 1, "{at:?}: the ending's audit records");
        let report = crate::audit::AuditLog::new(Arc::clone(&stores.audit))
            .verify("")
            .await
            .unwrap();
        assert!(report.is_intact(), "{at:?}: {report:?}");
    }
    #[cfg(not(feature = "audit"))]
    let _ = id;
    ids.into_iter().next().flatten()
}

/// Wires `reaper` to deliver through `lanes` to `sink`.
pub(super) fn wire_push(
    reaper: &mut Reaper,
    stores: &Stores,
    lanes: &crate::handler::PushLanes,
    sink: &Arc<Sink>,
) {
    reaper.push_lanes = lanes.clone();
    reaper.push_config_store = Arc::clone(&stores.configs);
    reaper.push_sender = Some(Arc::clone(sink) as Arc<dyn PushSender>);
}

/// Kills a replica at `at` with the outbox wired into both replicas, and
/// checks what the webhook was sent once the survivor has finished.
async fn killed_with_an_outbox(at: Point, stores: &Stores) {
    killed_with_an_outbox_refusing(at, stores, Refuse::Nothing).await;
}

/// [`killed_with_an_outbox`], the dead replica's outbox refusing records
/// when `refuse` says so.
async fn killed_with_an_outbox_refusing(at: Point, stores: &Stores, refuse: Refuse) {
    let id = format!("parked-{}", uuid::Uuid::new_v4());
    subscribe(&stores.configs, &id).await;
    let (dead_sink, sink) = (Arc::new(Sink::default()), Arc::new(Sink::default()));
    let reserved = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let dead_lanes = lanes(
        &stores.configs,
        &dead_sink,
        Arc::new(ClaimsNothing(
            Arc::clone(&stores.outbox),
            refuse,
            Arc::clone(&reserved),
        )),
        &stores.tasks,
    );
    let live_lanes = lanes(
        &stores.configs,
        &sink,
        Arc::clone(&stores.outbox),
        &stores.tasks,
    );
    let wire = |reaper: &mut Reaper, role: Role| match role {
        Role::Doomed => wire_push(reaper, stores, &dead_lanes, &dead_sink),
        Role::Survivor => wire_push(reaper, stores, &live_lanes, &sink),
    };
    let reached = killed_at_wired(
        at,
        Arc::clone(&stores.tasks),
        Arc::clone(&stores.leases),
        &id,
        &wire,
    )
    .await;
    let sent = delivered_once(stores, &sink, &id, at).await;
    let dead = dead_sink.0.lock().unwrap().clone();
    // The ending's deliveries are reserved before its status is written
    // (ENG-07 step 4): a replica killed at its write, or after it, left rows
    // for them, which the survivor settles from what the store holds.
    if refuse == Refuse::Nothing {
        assert_eq!(
            reserved.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "{at:?}: the dead replica reserved its ending before it wrote it"
        );
    }
    if reached {
        assert!(dead.is_empty(), "{at:?}: the dead replica delivered");
    } else {
        // Its pass ended early because the outbox refused the ending: it
        // sent it once from memory, under the id the survivor's row has.
        assert!(
            dead.iter().all(|(_, id)| id.is_some() && *id == sent),
            "{at:?}: the dead replica's delivery is the same delivery: {dead:?}"
        );
    }
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_a_killed_replicas_ending_reaches_the_webhook_once_under_one_id() {
    for at in POINTS {
        let (url, path) = sqlite_database();
        killed_with_an_outbox(at, &open(&url).await).await;
        super::super::sqlite::remove(&path);
    }
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_killed_replicas_ending_reaches_the_webhook_once_under_one_id() {
    for at in POINTS {
        let (url, schema) = postgres_database().await;
        killed_with_an_outbox(at, &open(&url).await).await;
        super::super::postgres::drop_schema(&schema).await;
    }
}

/// The state the load-sensitive failure left (2026-11-29), made on purpose:
/// the dead replica's outbox refuses its ending, so its pass stores the task
/// canceled, sends the ending once from memory, keeps the claim and stops
/// before the log, never reaching the kill point. The survivor recovers it:
/// one ending in the log, and every delivery under one id.
#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_a_replica_whose_outbox_refused_its_ending_is_recovered() {
    let (url, path) = sqlite_database();
    killed_with_an_outbox_refusing(Point::BeforeLogEnding, &open(&url).await, Refuse::Records)
        .await;
    super::super::sqlite::remove(&path);
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_replica_whose_outbox_refused_its_ending_is_recovered() {
    let (url, schema) = postgres_database().await;
    killed_with_an_outbox_refusing(Point::BeforeLogEnding, &open(&url).await, Refuse::Records)
        .await;
    super::super::postgres::drop_schema(&schema).await;
}
