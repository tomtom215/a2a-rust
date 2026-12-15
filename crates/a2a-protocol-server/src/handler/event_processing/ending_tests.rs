// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! An ending announced without an outbox reaches a webhook after what the
//! task's lane still holds for it (ENG07-D6, found by ENG-07's lifecycle
//! trace, 2026-11-29). Until then `announce_ending` delivered it inline,
//! outside the lane, and it could overtake a delivery of the task's last
//! turn still waiting there: the webhook heard the task end, then work.

use std::sync::{Arc, Mutex};

use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
use a2a_protocol_types::push::TaskPushNotificationConfig;
use a2a_protocol_types::task::{ContextId, TaskId, TaskState, TaskStatus};
use tokio::sync::Semaphore;
use tokio_util::task::TaskTracker;

use super::{EndingSinks, announce_ending};
use crate::handler::PushLanes;
use crate::limits::HandlerLimits;
use crate::metrics::NoopMetrics;
use crate::push::{InMemoryPushConfigStore, PushConfigStore, PushSender};
use crate::store::InMemoryTaskStore;

type Fut<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = A2aResult<T>> + Send + 'a>>;

/// Records the state of each delivery; holds a `working` one until a permit
/// is added.
struct Held {
    seen: Mutex<Vec<TaskState>>,
    gate: Semaphore,
}

impl PushSender for Held {
    fn send<'a>(
        &'a self,
        _: &'a str,
        event: &'a StreamResponse,
        _: &'a TaskPushNotificationConfig,
    ) -> Fut<'a, ()> {
        Box::pin(async move {
            let StreamResponse::StatusUpdate(update) = event else {
                return Ok(());
            };
            if update.status.state == TaskState::Working {
                let _permit = self.gate.acquire().await;
            }
            self.seen.lock().unwrap().push(update.status.state);
            Ok(())
        })
    }
    fn allows_private_urls(&self) -> bool {
        true
    }
}

fn status(state: TaskState) -> StreamResponse {
    StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
        TaskId::new("t"),
        ContextId::new("c"),
        TaskStatus::new(state),
    ))
}

#[tokio::test]
async fn an_ending_announced_without_an_outbox_waits_behind_the_tasks_lane() {
    let configs = Arc::new(InMemoryPushConfigStore::new());
    configs
        .set(TaskPushNotificationConfig::new("t", "http://127.0.0.1:9/hook").with_id("hook"))
        .await
        .unwrap();
    let sender = Arc::new(Held {
        seen: Mutex::new(Vec::new()),
        gate: Semaphore::new(0),
    });
    let limits = HandlerLimits::default();
    let lanes = PushLanes::new(
        Arc::clone(&configs) as Arc<dyn PushConfigStore>,
        Some(Arc::clone(&sender) as Arc<dyn PushSender>),
        limits.clone(),
        Arc::new(NoopMetrics),
        TaskTracker::new(),
    );
    let store = InMemoryTaskStore::new();
    // The last turn's `working`, still in the lane: its webhook is slow.
    lanes.push(&TaskId::new("t"), &status(TaskState::Working));
    tokio::task::yield_now().await;

    let told = announce_ending(
        EndingSinks {
            task_store: &store,
            push_config_store: Some(&*configs),
            push_sender: Some(&*sender),
            push_lanes: &lanes,
            limits: &limits,
            metrics: &NoopMetrics,
        },
        &TaskId::new("t"),
        &status(TaskState::Canceled),
    )
    .await;
    assert!(told);
    sender.gate.add_permits(1);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while sender.seen.lock().unwrap().len() < 2 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("both deliveries were made");
    assert_eq!(
        *sender.seen.lock().unwrap(),
        vec![TaskState::Working, TaskState::Canceled],
        "the ending overtook the lane"
    );
}

/// The lanes of the test above, delivering to `sender` with a lane holding at
/// most `capacity` deliveries.
fn lanes_with(
    sender: &Arc<Held>,
    configs: &Arc<InMemoryPushConfigStore>,
    capacity: usize,
) -> (PushLanes, HandlerLimits) {
    let limits = HandlerLimits {
        push_queue_capacity: capacity,
        ..HandlerLimits::default()
    };
    let lanes = PushLanes::new(
        Arc::clone(configs) as Arc<dyn PushConfigStore>,
        Some(Arc::clone(sender) as Arc<dyn PushSender>),
        limits.clone(),
        Arc::new(NoopMetrics),
        TaskTracker::new(),
    );
    (lanes, limits)
}

async fn hooked() -> Arc<InMemoryPushConfigStore> {
    let configs = Arc::new(InMemoryPushConfigStore::new());
    configs
        .set(TaskPushNotificationConfig::new("t", "http://127.0.0.1:9/hook").with_id("hook"))
        .await
        .unwrap();
    configs
}

/// ENG07-D6, approved: the announce does not wait for the webhook. A webhook
/// that does not answer leaves the announce bounded, by the store's append,
/// not by the delivery's timeout.
#[tokio::test]
async fn an_announce_does_not_wait_for_a_webhook_that_hangs() {
    let configs = hooked().await;
    let sender = Arc::new(Held {
        seen: Mutex::new(Vec::new()),
        gate: Semaphore::new(0),
    });
    let (lanes, limits) = lanes_with(&sender, &configs, 16);
    let store = InMemoryTaskStore::new();
    // A working update the webhook holds, ahead of the ending.
    lanes.push(&TaskId::new("t"), &status(TaskState::Working));
    let told = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        announce_ending(
            EndingSinks {
                task_store: &store,
                push_config_store: Some(&*configs),
                push_sender: Some(&*sender),
                push_lanes: &lanes,
                limits: &limits,
                metrics: &NoopMetrics,
            },
            &TaskId::new("t"),
            &status(TaskState::Canceled),
        ),
    )
    .await
    .expect("the announce returned while the webhook hangs");
    assert!(told);
    assert!(
        sender.seen.lock().unwrap().is_empty(),
        "nothing delivered yet"
    );
    sender.gate.add_permits(1);
}

/// A lane full of a task's updates, behind a webhook that holds them, keeps
/// the ending: updates are dropped to make room (oldest first), never the
/// ending, which is delivered last.
#[tokio::test]
async fn a_saturated_lane_keeps_the_ending_and_delivers_it_last() {
    let configs = hooked().await;
    let sender = Arc::new(Held {
        seen: Mutex::new(Vec::new()),
        gate: Semaphore::new(0),
    });
    let (lanes, limits) = lanes_with(&sender, &configs, 2);
    let store = InMemoryTaskStore::new();
    for _ in 0..6 {
        lanes.push(&TaskId::new("t"), &status(TaskState::Working));
    }
    assert!(
        announce_ending(
            EndingSinks {
                task_store: &store,
                push_config_store: Some(&*configs),
                push_sender: Some(&*sender),
                push_lanes: &lanes,
                limits: &limits,
                metrics: &NoopMetrics,
            },
            &TaskId::new("t"),
            &status(TaskState::Canceled),
        )
        .await
    );
    sender.gate.add_permits(16);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !sender.seen.lock().unwrap().contains(&TaskState::Canceled) {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the ending was delivered");
    let seen = sender.seen.lock().unwrap().clone();
    assert_eq!(seen.last(), Some(&TaskState::Canceled), "{seen:?}");
    assert_eq!(
        seen.iter().filter(|s| **s == TaskState::Canceled).count(),
        1
    );
    assert!(seen.len() <= 4, "the bound dropped updates: {seen:?}");
}

/// A task store whose log refuses every append, as unavailable.
struct LogDown(InMemoryTaskStore);

impl crate::store::TaskRepository for LogDown {
    fn save<'a>(&'a self, task: &'a a2a_protocol_types::task::Task) -> Fut<'a, ()> {
        self.0.save(task)
    }
    fn get<'a>(&'a self, id: &'a TaskId) -> Fut<'a, Option<a2a_protocol_types::task::Task>> {
        self.0.get(id)
    }
    fn list<'a>(
        &'a self,
        p: &'a a2a_protocol_types::params::ListTasksParams,
    ) -> Fut<'a, a2a_protocol_types::responses::TaskListResponse> {
        self.0.list(p)
    }
    fn insert_if_absent<'a>(&'a self, task: &'a a2a_protocol_types::task::Task) -> Fut<'a, bool> {
        self.0.insert_if_absent(task)
    }
    fn delete<'a>(&'a self, id: &'a TaskId) -> Fut<'a, ()> {
        self.0.delete(id)
    }
}

impl crate::store::EventLog for LogDown {
    fn append_event<'a>(&'a self, _: &'a TaskId, _: u64, _: &'a StreamResponse) -> Fut<'a, ()> {
        Box::pin(async {
            Err(a2a_protocol_types::error::A2aError::unavailable(
                "the log is down",
            ))
        })
    }
    fn last_event_seq<'a>(&'a self, id: &'a TaskId) -> Fut<'a, u64> {
        self.0.last_event_seq(id)
    }
    fn read_events<'a>(
        &'a self,
        id: &'a TaskId,
        after: u64,
        limit: usize,
    ) -> Fut<'a, Vec<crate::store::RecordedEvent>> {
        self.0.read_events(id, after, limit)
    }
    fn earliest_event_seq<'a>(&'a self, id: &'a TaskId) -> Fut<'a, Option<u64>> {
        self.0.earliest_event_seq(id)
    }
    fn event_log_covers<'a>(&'a self, id: &'a TaskId, after: u64) -> Fut<'a, bool> {
        self.0.event_log_covers(id, after)
    }
    fn trim_event_log<'a>(&'a self, id: &'a TaskId, below: u64) -> Fut<'a, u64> {
        self.0.trim_event_log(id, below)
    }
}

impl crate::store::TaskStore for LogDown {
    fn event_log(&self) -> Option<&dyn crate::store::EventLog> {
        Some(self)
    }
}

/// With no outbox, an ending whose log append fails is still sent to its
/// webhooks, and reported not durably told, so it stays owed: nothing else
/// records that the webhook is owed it, and a claim-free `CancelTask` keeps
/// no claim for the reaper to tell it again. Until 2026-12-04 the failed
/// append skipped the send here, while the processor's own announce sent it.
#[tokio::test]
async fn without_an_outbox_an_ending_the_log_refused_is_still_sent() {
    let configs = hooked().await;
    let sender = Arc::new(Held {
        seen: Mutex::new(Vec::new()),
        gate: Semaphore::new(0),
    });
    let (lanes, limits) = lanes_with(&sender, &configs, 16);
    let limits = limits.with_store_write_retry(std::time::Duration::ZERO);
    let store = LogDown(InMemoryTaskStore::new());
    let (told, owed) = super::super::owing_ending(announce_ending(
        EndingSinks {
            task_store: &store,
            push_config_store: Some(&*configs),
            push_sender: Some(&*sender),
            push_lanes: &lanes,
            limits: &limits,
            metrics: &NoopMetrics,
        },
        &TaskId::new("t"),
        &status(TaskState::Canceled),
    ))
    .await;
    assert!(!told, "the log lacks the ending");
    assert!(owed, "so it is owed");
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !sender.seen.lock().unwrap().contains(&TaskState::Canceled) {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the ending was sent to its webhook");
}
