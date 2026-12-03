// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What `Profile::DurableProduction` promises of an event's webhook
//! deliveries (X3-9, R-005): an event is stored only once its rows are in the
//! outbox, so no stop, outage or shutdown leaves a stored event that no row
//! owes. Without the profile an outbox that is down costs the event one
//! attempt from memory, which `follow_ups` pins. The rig and helpers are
//! `processor_reserve_tests`'s; the lanes of both replicas keep what they owe
//! (`PushLanes::keep_unrecorded`), as the profile's handler does.

use std::sync::atomic::{AtomicBool, Ordering};

use super::super::close_out_tests::Unreadable;
use super::*;

/// Both replicas' lanes as `DurableProduction` builds them.
fn durable(rig: &Rig) {
    rig.a.keep_unrecorded();
    rig.b.keep_unrecorded();
}

/// The outbox takes nothing (`down`), or everything again.
fn outbox_down(rig: &Rig, down: bool) {
    rig.flaky.fail_reserve.store(down, Ordering::SeqCst);
    rig.flaky.fail_record.store(down, Ordering::SeqCst);
}

/// The state the task store holds.
async fn stored(rig: &Rig) -> TaskState {
    rig.store
        .inner
        .get(&TaskId::new("t"))
        .await
        .expect("read")
        .expect("the task")
        .status
        .state
}

/// Nothing was delivered by either replica.
fn nothing_delivered(rig: &mut Rig) {
    assert!(rig.a_seen.try_recv().is_err(), "replica a delivered");
    assert!(rig.b_seen.try_recv().is_err(), "replica b delivered");
}

/// While the outbox takes nothing the event is not stored, so a replica that
/// dies there leaves no stored event that no row owes. Until R-005 the event
/// was stored at once with no row, its one delivery made from memory: with the
/// replica gone, nobody owed the webhook anything.
#[tokio::test(start_paused = true)]
async fn under_durable_production_no_event_is_stored_while_the_outbox_takes_nothing() {
    let mut rig = Rig::new(TaskState::Working).await;
    durable(&rig);
    outbox_down(&rig, true);
    let running = rig.run_on_a(status(1, TaskState::InputRequired));
    rig.wait(Duration::from_secs(120)).await;
    assert_eq!(
        stored(&rig).await,
        TaskState::Working,
        "stored with no row in the outbox for its webhook"
    );

    rig.kill_a(running).await;
    outbox_down(&rig, false);
    rig.wait(hold(&rig) + Duration::from_secs(60)).await;
    assert_eq!(stored(&rig).await, TaskState::Working);
    assert_eq!(rig.rows().await, 0);
    nothing_delivered(&mut rig);
}

/// The outbox comes back while the replica lives: the event is then reserved,
/// stored, and delivered once, from its row.
#[tokio::test(start_paused = true)]
async fn under_durable_production_an_event_waits_for_the_outbox_and_is_delivered_once() {
    let mut rig = Rig::new(TaskState::Working).await;
    durable(&rig);
    outbox_down(&rig, true);
    let running = rig.run_on_a(status(1, TaskState::InputRequired));
    rig.wait(Duration::from_secs(60)).await;
    outbox_down(&rig, false);
    tokio::time::timeout(Duration::from_mins(15), running)
        .await
        .expect("the event was never stored once the outbox was back")
        .unwrap();

    assert_eq!(stored(&rig).await, TaskState::InputRequired);
    assert_eq!(
        next(&mut rig.a_seen).await,
        Seen {
            replica: "a",
            state: Some(TaskState::InputRequired)
        }
    );
    rig.wait(Duration::from_secs(60)).await;
    nothing_delivered(&mut rig);
    assert_eq!(rig.delivery_ids().len(), 1, "{:?}", rig.delivery_ids());
}

/// A task whose configs cannot be read may have webhooks: the event waits for
/// them, as for the outbox, and is delivered once they can be read. Until
/// R-005 the event was stored unreserved and its lane's record found the
/// configs unread again and gave the delivery up.
#[tokio::test(start_paused = true)]
async fn under_durable_production_an_event_waits_until_its_configs_can_be_read() {
    let configs = Arc::new(Unreadable(
        InMemoryPushConfigStore::new(),
        AtomicBool::new(true),
    ));
    configs
        .0
        .set(TaskPushNotificationConfig::new("t", "https://example.com/hook").with_id("cfg"))
        .await
        .expect("config");
    let limits = HandlerLimits::default().with_store_write_retry(Duration::from_secs(1));
    let mut rig = Rig::with_configs(
        task(TaskState::Working),
        limits,
        Arc::clone(&configs) as Arc<dyn PushConfigStore>,
    )
    .await;
    durable(&rig);
    let running = rig.run_on_a(status(1, TaskState::InputRequired));
    rig.wait(Duration::from_secs(120)).await;
    assert_eq!(
        stored(&rig).await,
        TaskState::Working,
        "stored while whom to tell could not be read"
    );

    configs.1.store(false, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_mins(15), running)
        .await
        .expect("the event was never stored once its configs could be read")
        .unwrap();
    assert_eq!(stored(&rig).await, TaskState::InputRequired);
    assert_eq!(
        next(&mut rig.a_seen).await,
        Seen {
            replica: "a",
            state: Some(TaskState::InputRequired)
        }
    );
}

/// A shutdown while the event waits for the outbox ends the wait and stores
/// nothing: the task is left as a stopped process leaves it, for its claim's
/// next holder. Until R-005 the event was stored, and owed only by the memory
/// of the process that was shutting down.
#[tokio::test(start_paused = true)]
async fn under_durable_production_a_shutdown_during_the_wait_stores_nothing() {
    let mut rig = Rig::new(TaskState::Working).await;
    durable(&rig);
    outbox_down(&rig, true);
    let running = rig.run_on_a(status(1, TaskState::InputRequired));
    rig.wait(Duration::from_secs(30)).await;
    rig.a_stops.cancel();
    tokio::time::timeout(Duration::from_mins(1), running)
        .await
        .expect("the processor went on waiting after the shutdown")
        .unwrap();
    assert_eq!(stored(&rig).await, TaskState::Working);

    outbox_down(&rig, false);
    rig.wait(hold(&rig) + Duration::from_secs(60)).await;
    assert_eq!(rig.rows().await, 0);
    nothing_delivered(&mut rig);
}

/// A panicked executor's `Failed` status whose save reported an error after
/// the store took it (a lost reply) is announced: its reserved row is settled
/// from what the store holds, not released on the error. Until R-005 the row
/// was released on any error, and a task the store holds as failed was never
/// announced (the FUP-02 defect, on the processor's path). Any profile.
#[tokio::test(start_paused = true)]
async fn a_failed_status_whose_save_reply_was_lost_is_announced() {
    let mut rig = Rig::new(TaskState::Working).await;
    rig.store
        .fail_writes(|t| t.status.state == TaskState::Failed, true, None);
    rig.run_panic_on_a().await.unwrap();
    assert_eq!(stored(&rig).await, TaskState::Failed);

    let seen = tokio::time::timeout(Duration::from_mins(15), async {
        tokio::select! {
            seen = rig.a_seen.recv() => seen.unwrap(),
            seen = rig.b_seen.recv() => seen.unwrap(),
        }
    })
    .await
    .expect("a task stored as failed was never announced");
    assert_eq!(seen.state, Some(TaskState::Failed));
}

/// A panicked executor's `Failed` ending waits for the outbox as an event
/// does, and a shutdown during the wait stores nothing: the task is left
/// running, for its claim's next holder, not failed with no row to announce
/// it. The reservation refused at shutdown is what stops the save; a panic
/// path that saved past it stored the one ending nothing would tell.
#[tokio::test(start_paused = true)]
async fn under_durable_production_a_panic_ending_is_not_stored_at_shutdown() {
    let mut rig = Rig::new(TaskState::Working).await;
    durable(&rig);
    outbox_down(&rig, true);
    let running = rig.run_panic_on_a();
    rig.wait(Duration::from_secs(60)).await;
    assert_eq!(
        stored(&rig).await,
        TaskState::Working,
        "failed with no row in the outbox"
    );
    rig.a_stops.cancel();
    tokio::time::timeout(Duration::from_mins(1), running)
        .await
        .expect("the panic path went on waiting after the shutdown")
        .unwrap();
    assert_eq!(stored(&rig).await, TaskState::Working, "failed at shutdown");

    outbox_down(&rig, false);
    rig.wait(hold(&rig) + Duration::from_secs(60)).await;
    assert_eq!(rig.rows().await, 0);
    nothing_delivered(&mut rig);
}
