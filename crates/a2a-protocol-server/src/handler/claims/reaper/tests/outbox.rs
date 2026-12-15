// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! With a push outbox the reaper records the ending it makes, rather than
//! sending it from its own loop (ADR 0037, audit H14).
//!
//! Recorded, the ending queues behind the rows another event of the same task
//! still has reserved, so a webhook sees it after the events the dead replica
//! had stored; and it survives a stop of the reaper's own replica. Sent from
//! the loop it did neither (a live run on two replicas delivered `failed`
//! 40 s before an artifact the dead replica had stored).

#![cfg(feature = "sqlite")]

use crate::store::{EventLog as _, TaskRepository as _};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::push::TaskPushNotificationConfig;
use a2a_protocol_types::task::{TaskId, TaskState};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::{remove_sqlite, sqlite_age, sqlite_url, task};
use crate::push::outbox::{InMemoryPushOutbox, PushOutbox};
use crate::push::{InMemoryPushConfigStore, PushConfigStore, PushSender, current_delivery_id};
use crate::store::{RecordedEvent, SqliteTaskStore, TaskStore};

/// Records each delivery's event and delivery id: an id is the outbox's, so a
/// send from the reaper's own loop has none.
#[derive(Default)]
struct Ids(Mutex<Vec<(StreamResponse, Option<String>)>>);

impl PushSender for Ids {
    fn send<'a>(
        &'a self,
        _url: &'a str,
        event: &'a StreamResponse,
        _config: &'a TaskPushNotificationConfig,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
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

type F<'a, T> = Pin<Box<dyn Future<Output = A2aResult<T>> + Send + 'a>>;

/// A SQLite task store whose next log append stops before it is written, as a
/// process stops, after saying so.
struct ParksAppend {
    inner: Arc<SqliteTaskStore>,
    park: std::sync::atomic::AtomicBool,
    /// The next status write lands and is never answered (`reserved`).
    park_write: std::sync::atomic::AtomicBool,
    parked: tokio::sync::Notify,
}

impl crate::store::TaskRepository for ParksAppend {
    fn save<'a>(&'a self, t: &'a a2a_protocol_types::task::Task) -> F<'a, ()> {
        self.inner.save(t)
    }
    fn save_status_delta<'a>(&'a self, t: &'a a2a_protocol_types::task::Task) -> F<'a, ()> {
        if self
            .park_write
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Box::pin(async move {
                self.inner.save_status_delta(t).await?;
                self.parked.notify_one();
                std::future::pending::<()>().await;
                Ok(())
            });
        }
        self.inner.save_status_delta(t)
    }
    fn try_save_status_delta<'a>(&'a self, t: &'a a2a_protocol_types::task::Task) -> F<'a, bool> {
        self.inner.try_save_status_delta(t)
    }
    fn try_save_artifact_delta<'a>(
        &'a self,
        t: &'a a2a_protocol_types::task::Task,
        delta: crate::store::ArtifactDelta,
    ) -> F<'a, bool> {
        self.inner.try_save_artifact_delta(t, delta)
    }
    fn get<'a>(&'a self, id: &'a TaskId) -> F<'a, Option<a2a_protocol_types::task::Task>> {
        self.inner.get(id)
    }
    fn get_with_position<'a>(
        &'a self,
        id: &'a TaskId,
    ) -> F<'a, Option<(a2a_protocol_types::task::Task, Option<u64>)>> {
        self.inner.get_with_position(id)
    }
    fn list<'a>(
        &'a self,
        p: &'a a2a_protocol_types::params::ListTasksParams,
    ) -> F<'a, a2a_protocol_types::responses::TaskListResponse> {
        self.inner.list(p)
    }
    fn insert_if_absent<'a>(&'a self, t: &'a a2a_protocol_types::task::Task) -> F<'a, bool> {
        self.inner.insert_if_absent(t)
    }
    fn delete<'a>(&'a self, id: &'a TaskId) -> F<'a, ()> {
        self.inner.delete(id)
    }
}

impl crate::store::EventLog for ParksAppend {
    fn append_event<'a>(&'a self, id: &'a TaskId, seq: u64, e: &'a StreamResponse) -> F<'a, ()> {
        if self.park.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return Box::pin(async move {
                self.parked.notify_one();
                std::future::pending::<()>().await;
                Ok(())
            });
        }
        self.inner.append_event(id, seq, e)
    }
    fn last_event_seq<'a>(&'a self, id: &'a TaskId) -> F<'a, u64> {
        self.inner.last_event_seq(id)
    }
    fn read_events<'a>(
        &'a self,
        id: &'a TaskId,
        after: u64,
        limit: usize,
    ) -> F<'a, Vec<RecordedEvent>> {
        self.inner.read_events(id, after, limit)
    }
    fn earliest_event_seq<'a>(&'a self, id: &'a TaskId) -> F<'a, Option<u64>> {
        self.inner.earliest_event_seq(id)
    }
    fn trim_event_log<'a>(&'a self, id: &'a TaskId, below: u64) -> F<'a, u64> {
        self.inner.trim_event_log(id, below)
    }
}

impl TaskStore for ParksAppend {
    fn event_log(&self) -> Option<&dyn crate::store::EventLog> {
        Some(self)
    }
}

/// What a test drives: a reaper over a SQLite store with an orphaned task, a
/// handler's push lanes with an in-memory outbox, and a sender that notes each
/// delivery.
struct Rig {
    store: Arc<ParksAppend>,
    sender: Arc<Ids>,
    reaper: Arc<super::super::Reaper>,
    lanes: crate::handler::PushLanes,
    id: String,
    /// Keeps the reaper's claims alive: it stops when they are dropped.
    _claims: Arc<super::super::super::TurnClaims>,
    path: std::path::PathBuf,
}

/// A config for `id`, a sender that notes each delivery, and the push lanes of a
/// handler with an in-memory outbox that settles from `store`.
async fn lanes(
    id: &str,
    store: &Arc<ParksAppend>,
) -> (
    Arc<InMemoryPushConfigStore>,
    Arc<Ids>,
    crate::limits::HandlerLimits,
    crate::handler::PushLanes,
) {
    let configs = Arc::new(InMemoryPushConfigStore::new());
    configs
        .set(TaskPushNotificationConfig::new(id, "http://127.0.0.1:9/hook").with_id("hook"))
        .await
        .unwrap();
    let sender = Arc::new(Ids::default());
    let limits = crate::limits::HandlerLimits::default();
    let lanes = crate::handler::PushLanes::with_reservations(
        Arc::clone(&configs) as Arc<dyn PushConfigStore>,
        Some(Arc::clone(&sender) as Arc<dyn PushSender>),
        limits.clone(),
        Arc::new(crate::metrics::NoopMetrics),
        TaskTracker::new(),
        Some((
            Arc::new(InMemoryPushOutbox::new()) as Arc<dyn PushOutbox>,
            CancellationToken::new(),
        )),
        Some(Arc::clone(store) as Arc<dyn TaskStore>),
    );
    (configs, sender, limits, lanes)
}

/// `state`: what the orphaned task is stored as. A finished one (its owner
/// killed after it was cancelled elsewhere) is found by the finish phase when
/// its claim is a second old; a running one by the abandoned phase.
async fn rig(state: TaskState) -> Rig {
    rig_with(state, None).await
}

/// [`rig`], the orphaned task stored at log position `position`.
/// The reaper's claim time to live, and how long to wait before it looks: a
/// finished task's claim has to be older than the time to live.
fn claim_timing(state: TaskState) -> (Duration, Duration) {
    if state.is_terminal() {
        let ttl = Duration::from_secs(1);
        (ttl, ttl + Duration::from_millis(300))
    } else {
        (Duration::from_secs(600), Duration::from_millis(20))
    }
}

async fn rig_with(state: TaskState, position: Option<u64>) -> Rig {
    let (url, path) = sqlite_url();
    let sqlite = Arc::new(SqliteTaskStore::new(&url).await.unwrap());
    let age = sqlite_age(
        sqlx::SqlitePool::connect(&url).await.unwrap(),
        "tenant_tasks",
    );
    let claims_store = sqlite.turn_claims().expect("SQL stores claim turns");
    let store = Arc::new(ParksAppend {
        inner: sqlite,
        park: std::sync::atomic::AtomicBool::new(false),
        park_write: std::sync::atomic::AtomicBool::new(false),
        parked: tokio::sync::Notify::new(),
    });
    let id = format!("orphan-{}", uuid::Uuid::new_v4());
    // Killed mid-turn: working, its claim expired long ago.
    crate::store::applied::scope_if(position, async {
        store.save(&task(&id, state)).await.unwrap();
    })
    .await;
    age(id.clone()).await;
    assert!(
        claims_store
            .claim("", &id, "dead", "token", Duration::from_millis(1))
            .await
            .unwrap()
    );
    let (ttl, wait) = claim_timing(state);
    tokio::time::sleep(wait).await;

    let (configs, sender, limits, lanes) = lanes(&id, &store).await;
    let claims = Arc::new(super::super::super::TurnClaims::new(
        claims_store,
        Some("reaper".into()),
        ttl,
        Duration::from_secs(1),
    ));
    let reaper = Arc::new(super::super::Reaper {
        claims: Arc::downgrade(&claims),
        task_store: Arc::clone(&store) as Arc<dyn TaskStore>,
        push_config_store: configs,
        push_sender: Some(Arc::clone(&sender) as Arc<dyn PushSender>),
        push_lanes: lanes.clone(),
        leases: None,
        executor: super::idle(),
        queues: crate::streaming::EventQueueManager::new(),
        lapsed_cursor: super::super::LapsedCursor::default(),
        halted: super::super::HaltedPass::default(),
        callers_isolated: false,
        limits,
        metrics: Arc::new(crate::metrics::NoopMetrics),
    });
    Rig {
        store,
        sender,
        reaper,
        lanes,
        id,
        _claims: claims,
        path,
    }
}

#[path = "outbox/reserved.rs"]
mod reserved;

async fn delivered(sender: &Ids) -> Vec<(StreamResponse, Option<String>)> {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let sent = sender.0.lock().unwrap().clone();
            if !sent.is_empty() {
                return sent;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the ending was delivered")
}

#[tokio::test]
async fn the_reaper_records_its_ending_in_the_outbox_when_the_handler_has_one() {
    let rig = rig(TaskState::Working).await;
    assert!(rig.reaper.look().await.is_some_and(|ended| ended >= 1));

    let sent = delivered(&rig.sender).await;
    assert_eq!(sent.len(), 1, "once: {sent:?}");
    assert!(matches!(
        &sent[0].0,
        StreamResponse::StatusUpdate(e) if e.status.state == TaskState::Failed
    ));
    assert!(
        sent[0].1.is_some(),
        "delivered from the outbox, with its delivery id, not from the reaper's own loop"
    );
    remove_sqlite(&rig.path);
}

/// The ending is recorded before it is logged: a reaper stopped at its log
/// write has already told the webhook, and the log does not have the ending,
/// which is what the next reaper looks for.
#[tokio::test]
async fn the_reaper_records_its_ending_before_it_logs_it() {
    let rig = rig(TaskState::Working).await;
    rig.store
        .park
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let looking = {
        let reaper = Arc::clone(&rig.reaper);
        tokio::spawn(async move { reaper.look().await })
    };
    tokio::time::timeout(Duration::from_secs(10), rig.store.parked.notified())
        .await
        .expect("the reaper never reached its log write");

    let sent = delivered(&rig.sender).await;
    assert!(matches!(
        &sent[0].0,
        StreamResponse::StatusUpdate(e) if e.status.state == TaskState::Failed
    ));
    assert!(
        rig.store
            .inner
            .read_events(&TaskId::new(&*rig.id), 0, 10)
            .await
            .unwrap()
            .is_empty(),
        "the log does not have the ending"
    );
    looking.abort();
    remove_sqlite(&rig.path);
}

/// The same for a task that finished (cancelled on another replica) while its
/// owner was killed: the finish phase records the ending before it logs it.
#[tokio::test]
async fn the_reaper_records_a_finished_tasks_ending_before_it_logs_it() {
    let rig = rig(TaskState::Canceled).await;
    rig.store
        .park
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let looking = {
        let reaper = Arc::clone(&rig.reaper);
        tokio::spawn(async move { reaper.look().await })
    };
    tokio::time::timeout(Duration::from_secs(10), rig.store.parked.notified())
        .await
        .expect("the reaper never reached its log write");

    let sent = delivered(&rig.sender).await;
    assert!(matches!(
        &sent[0].0,
        StreamResponse::StatusUpdate(e) if e.status.state == TaskState::Canceled
    ));
    assert!(
        rig.store
            .inner
            .read_events(&TaskId::new(&*rig.id), 0, 10)
            .await
            .unwrap()
            .is_empty(),
        "the log does not have the ending"
    );
    looking.abort();
    remove_sqlite(&rig.path);
}

/// The reaper takes a dead replica's claim, which fences it off, so it settles the
/// replica's push reservations at once instead of waiting out their hold (150 s):
/// the event the replica stored is delivered, then the reaper's own ending.
/// `state` is how the dead replica left the task: running (the abandoned phase
/// ends it `failed`) or finished (the finish phase announces the state it has).
async fn the_reaper_settles_before_its_ending(state: TaskState, ending: TaskState) {
    // The task was saved at log position 1, as a replica that died after storing
    // its first event leaves it, with that event's rows reserved and never armed.
    let rig = rig_with(state, Some(1)).await;
    let event =
        StreamResponse::StatusUpdate(a2a_protocol_types::events::TaskStatusUpdateEvent::new(
            TaskId::new(&*rig.id),
            a2a_protocol_types::task::ContextId::new("ctx"),
            a2a_protocol_types::task::TaskStatus::new(TaskState::Working),
        ));
    let reserved = rig
        .lanes
        .reserve(&TaskId::new(&*rig.id), Some(1), &event)
        .await
        .expect("reserved");
    drop(reserved);

    let looked = rig.reaper.look().await;
    if !state.is_terminal() {
        assert!(looked.is_some_and(|ended| ended >= 1), "the orphan ended");
    }

    let sent = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let sent = rig.sender.0.lock().unwrap().clone();
            if sent.len() >= 2 {
                return sent;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("both deliveries, long before the hold runs out");
    let states: Vec<TaskState> = sent
        .iter()
        .map(|(event, _)| match event {
            StreamResponse::StatusUpdate(e) => e.status.state,
            _ => TaskState::Unspecified,
        })
        .collect();
    assert_eq!(
        states,
        [TaskState::Working, ending],
        "the stored event, then the ending"
    );
    remove_sqlite(&rig.path);
}

#[tokio::test]
async fn the_abandoned_phase_settles_a_dead_replicas_reservations_before_its_ending() {
    the_reaper_settles_before_its_ending(TaskState::Working, TaskState::Failed).await;
}

#[tokio::test]
async fn the_finish_phase_settles_a_dead_replicas_reservations_before_its_ending() {
    the_reaper_settles_before_its_ending(TaskState::Canceled, TaskState::Canceled).await;
}

/// ENG-07's trace, D10: the dead replica reserved its terminal event's rows
/// and stored it, and died before logging it. The reaper arms those rows (the
/// event is stored) and then records the ending again, the log lacking it:
/// one ending, so one delivery id, however often it is delivered. Until
/// 2026-11-29 the reserved rows had a fresh id and the reaper's a derived one,
/// so the webhook received the ending twice under two ids (X2-26 covered two
/// `record_ending` calls only).
#[tokio::test]
async fn an_armed_ending_and_the_reapers_are_one_delivery_id() {
    let rig = rig_with(TaskState::Canceled, Some(1)).await;
    let stored = rig
        .store
        .get(&TaskId::new(&*rig.id))
        .await
        .unwrap()
        .expect("stored");
    let ending =
        StreamResponse::StatusUpdate(a2a_protocol_types::events::TaskStatusUpdateEvent::new(
            TaskId::new(&*rig.id),
            stored.context_id.clone(),
            stored.status.clone(),
        ));
    let reserved = rig
        .lanes
        .reserve(&TaskId::new(&*rig.id), Some(1), &ending)
        .await
        .expect("reserved");
    drop(reserved);

    let _ = rig.reaper.look().await;
    let sent = delivered(&rig.sender).await;
    // Give a second delivery, if one is coming, the time to arrive.
    tokio::time::sleep(Duration::from_secs(2)).await;
    let sent = {
        let later = rig.sender.0.lock().unwrap().clone();
        if later.len() > sent.len() {
            later
        } else {
            sent
        }
    };
    assert!(
        sent.iter().all(|(event, _)| matches!(
            event,
            StreamResponse::StatusUpdate(e) if e.status.state == TaskState::Canceled
        )),
        "{sent:?}"
    );
    let ids: std::collections::BTreeSet<_> = sent.iter().map(|(_, id)| id.clone()).collect();
    assert_eq!(ids.len(), 1, "one ending, one delivery id: {sent:?}");
    remove_sqlite(&rig.path);
}
