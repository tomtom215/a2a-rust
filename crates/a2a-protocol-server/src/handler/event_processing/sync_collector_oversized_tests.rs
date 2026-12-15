// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A blocking send's event no room will ever be made for (X4-4), under
//! `DurableProduction`: the outbox's quota is smaller than the event when it
//! holds nothing. The event is not stored nor waited for: the run stops, the
//! task is failed, and the caller is answered with the outbox's refusal.

use super::*;
use a2a_protocol_extensions::TaskFailureExt as _;

#[tokio::test]
async fn under_durable_production_a_blocking_event_no_room_could_hold_fails_the_task() {
    use crate::handler::event_processing::background::reserve_testing::Flaky;

    let store = Stopping::new();
    store
        .inner
        .save(&Task::new(
            "t",
            ContextId::new("c"),
            TaskStatus::new(TaskState::Working),
        ))
        .await
        .unwrap();
    // Ten bytes for an ordinary event, which none fits; room for an ending.
    let quota = crate::push::OutboxQuota::new(1, 10).with_ending_headroom(1, 1 << 20);
    let flaky = Arc::new(Flaky::new(
        Arc::new(InMemoryPushOutbox::new().with_quota(quota)) as Arc<dyn PushOutbox>,
    ));
    let handler = durable_handler(&store, &flaky).await;
    let answered = tokio::time::timeout(
        Duration::from_secs(30),
        collect_one(Arc::clone(&handler), artifact()),
    )
    .await
    .expect("an event no room will be made for was waited for");
    let Err(crate::error::ServerError::Protocol(e)) = &answered else {
        panic!("{answered:?}");
    };
    assert!(crate::push::is_outbox_oversized(e), "{e:?}");
    let stored = store.inner.get(&TaskId::new("t")).await.unwrap().unwrap();
    assert_eq!(stored.status.state, TaskState::Failed, "{stored:?}");
    assert!(
        stored.artifacts.as_ref().is_none_or(Vec::is_empty),
        "the refused artifact was stored: {stored:?}"
    );
    assert_eq!(
        stored.failure_class(),
        Some(a2a_protocol_extensions::failure::FailureClass::BudgetExhausted),
        "waiting will not help: not transient"
    );
    let text = stored
        .status
        .message
        .as_ref()
        .and_then(a2a_protocol_types::message::Message::text)
        .unwrap_or_default();
    assert!(
        text.contains(crate::handler::event_processing::end_status::PUSH_OVERSIZED),
        "{text}"
    );
}
