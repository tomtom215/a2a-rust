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
use crate::handler::limits::HandlerLimits;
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
            push_config_store: &*configs,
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
