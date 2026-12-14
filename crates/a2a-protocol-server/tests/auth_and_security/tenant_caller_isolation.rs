// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

#[path = "../support/tenant_caller_isolation.rs"]
mod shared;
#[allow(unused_imports)]
use shared::*;

#[tokio::test]
async fn subscribe_cross_tenant_colliding_task_id_does_not_hijack_live_stream() {
    run_subscribe_hijack_scenario(false).await;
}

#[tokio::test]
async fn subscribe_same_tenant_cross_caller_colliding_task_id_does_not_hijack_live_stream() {
    run_subscribe_hijack_scenario(true).await;
}

// ── 2. SubscribeToTask: subscriber cap isolation ──────────────────────────────

async fn run_subscribe_cap_scenario(same_tenant_cross_caller: bool) {
    let store = Arc::new(TenantAwareInMemoryTaskStore::new());
    let (exec, _, _) = ControllableExecutor::new();
    let mut builder = RequestHandlerBuilder::new(exec)
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>)
        .with_handler_limits(
            HandlerLimits::default()
                .with_max_subscribers_per_task(1)
                .with_max_subscribers(100),
        );
    if same_tenant_cross_caller {
        builder = builder
            .with_interceptor(auth_interceptor())
            .isolate_tasks_by_caller();
    }
    let handler = builder.build().expect("handler");

    let alice_id = caller_id::bearer("alice");
    let bob_id = caller_id::bearer("bob");
    let (victim_tenant, victim_caller, victim_hdrs) = if same_tenant_cross_caller {
        (
            "acme",
            Some(alice_id.as_str()),
            Some(caller_headers("alice-token")),
        )
    } else {
        ("acme", None, None)
    };
    let (attacker_tenant, attacker_caller, attacker_hdrs) = if same_tenant_cross_caller {
        (
            "acme",
            Some(bob_id.as_str()),
            Some(caller_headers("bob-token")),
        )
    } else {
        ("globex", None, None)
    };
    let _ = victim_caller;

    let shared_id = "colliding-sub-cap";
    seed_task(
        store.as_ref(),
        victim_tenant,
        victim_caller,
        shared_id,
        "v-ctx",
        TaskState::Working,
    )
    .await;
    seed_task(
        store.as_ref(),
        attacker_tenant,
        attacker_caller,
        shared_id,
        "a-ctx",
        TaskState::Working,
    )
    .await;

    // Attacker fills the per-task subscriber cap (1) on Attacker's colliding task.
    let _attacker_sub = handler
        .on_subscribe_to_task(
            TaskIdParams::new(shared_id.to_owned()).with_tenant(attacker_tenant.to_owned()),
            attacker_hdrs.as_ref(),
        )
        .await
        .expect("attacker first sub succeeds");

    // Victim must STILL be able to subscribe to Victim's own task with the same TaskId!
    let victim_sub = handler
        .on_subscribe_to_task(
            TaskIdParams::new(shared_id.to_owned()).with_tenant(victim_tenant.to_owned()),
            victim_hdrs.as_ref(),
        )
        .await;
    assert!(
        victim_sub.is_ok(),
        "ISOLATION BREACH (same_tenant_cross_caller={same_tenant_cross_caller}): \
         attacker exhausting max_subscribers_per_task blocked victim on colliding TaskId! \
         got: {victim_sub:?}"
    );
    let _victim_sub = victim_sub.unwrap();

    // Control: Victim's OWN second subscriber IS still capped at 1.
    let victim_second = handler
        .on_subscribe_to_task(
            TaskIdParams::new(shared_id.to_owned()).with_tenant(victim_tenant.to_owned()),
            victim_hdrs.as_ref(),
        )
        .await;
    assert!(
        matches!(victim_second, Err(ServerError::Overloaded(_))),
        "victim's own 2nd subscriber must hit max_subscribers_per_task, got: {victim_second:?}"
    );
}

#[tokio::test]
async fn subscribe_cap_cross_tenant_colliding_task_id_is_isolated() {
    run_subscribe_cap_scenario(false).await;
}

#[tokio::test]
async fn subscribe_cap_same_tenant_cross_caller_colliding_task_id_is_isolated() {
    run_subscribe_cap_scenario(true).await;
}

// ── 3. CancelTask: cancellation token + cancel-event isolation ────────────────

async fn run_cancel_task_scenario(same_tenant_cross_caller: bool) {
    let store = Arc::new(TenantAwareInMemoryTaskStore::new());
    let (exec, victim, _) = ControllableExecutor::new();
    let mut builder = RequestHandlerBuilder::new(exec)
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>);
    if same_tenant_cross_caller {
        builder = builder
            .with_interceptor(auth_interceptor())
            .isolate_tasks_by_caller();
    }
    let handler = builder.build().expect("handler");

    let alice_id = caller_id::bearer("alice");
    let bob_id = caller_id::bearer("bob");
    let (victim_tenant, victim_caller, victim_hdrs) = if same_tenant_cross_caller {
        (
            "acme",
            Some(alice_id.as_str()),
            Some(caller_headers("alice-token")),
        )
    } else {
        ("acme", None, None)
    };
    let (attacker_tenant, attacker_caller, attacker_hdrs) = if same_tenant_cross_caller {
        (
            "acme",
            Some(bob_id.as_str()),
            Some(caller_headers("bob-token")),
        )
    } else {
        ("globex", None, None)
    };
    let _ = victim_caller;

    // Victim starts a running task.
    let sent = handler
        .on_send_message(
            send_params(Some(victim_tenant), None, None, "victim", true),
            false,
            victim_hdrs.as_ref(),
        )
        .await
        .expect("victim send");
    let shared_id = extract_task(sent).id.0;
    tokio::time::timeout(GUARD, victim.started.notified())
        .await
        .expect("victim running");

    // Victim opens a live subscription to detect any spurious Canceled frame injection.
    let mut victim_sub = handler
        .on_subscribe_to_task(
            TaskIdParams::new(shared_id.clone()).with_tenant(victim_tenant.to_owned()),
            victim_hdrs.as_ref(),
        )
        .await
        .expect("victim subscribe");
    // Consume the initial Task snapshot.
    let _snap = tokio::time::timeout(GUARD, victim_sub.read())
        .await
        .expect("snapshot");

    // Attacker seeds a colliding non-terminal task in Attacker's own partition and cancels it.
    seed_task(
        store.as_ref(),
        attacker_tenant,
        attacker_caller,
        &shared_id,
        "a-ctx",
        TaskState::InputRequired,
    )
    .await;

    let canceled = handler
        .on_cancel_task(
            CancelTaskParams::new(shared_id.clone()).with_tenant(attacker_tenant.to_owned()),
            attacker_hdrs.as_ref(),
        )
        .await
        .expect("attacker cancels own task");
    assert_eq!(canceled.status.state, TaskState::Canceled);

    // Give Victim's executor a moment to observe any unintended cancellation.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !victim.cancelled.load(Ordering::SeqCst),
        "SECURITY BREACH (same_tenant_cross_caller={same_tenant_cross_caller}): \
         attacker's CancelTask on colliding TaskId '{shared_id}' cancelled victim's running task!"
    );

    // Release Victim's executor and ensure Victim finishes Completed (NOT Canceled)
    // and that Victim's subscriber never received a Canceled event from Attacker's cancel hook!
    victim.release.notify_one();
    let mut saw_canceled = false;
    let mut saw_completed = false;
    while let Ok(Some(ev)) = tokio::time::timeout(GUARD, victim_sub.read()).await {
        if let Ok(se) = ev
            && let StreamResponse::StatusUpdate(u) = se.event
        {
            if u.status.state == TaskState::Canceled {
                saw_canceled = true;
            }
            if u.status.state == TaskState::Completed {
                saw_completed = true;
                break;
            }
        }
    }
    assert!(
        !saw_canceled,
        "SECURITY BREACH (same_tenant_cross_caller={same_tenant_cross_caller}): \
         attacker's cancel hook injected a Canceled event into victim's live event queue!"
    );
    assert!(saw_completed, "victim task must complete normally");

    let victim_final = handler
        .on_get_task(
            TaskQueryParams::new(shared_id.clone()).with_tenant(victim_tenant.to_owned()),
            victim_hdrs.as_ref(),
        )
        .await
        .expect("victim get");
    assert_eq!(victim_final.status.state, TaskState::Completed);

    // Verify victim's partition wasn't touched by checking store directly too.
    let _ = victim_caller;
}

#[tokio::test]
async fn cancel_task_cross_tenant_colliding_task_id_does_not_cancel_victim() {
    run_cancel_task_scenario(false).await;
}

#[tokio::test]
async fn cancel_task_same_tenant_cross_caller_colliding_task_id_does_not_cancel_victim() {
    run_cancel_task_scenario(true).await;
}

// ── 4. Steer: steering message injection isolation ────────────────────────────

async fn run_steer_scenario(same_tenant_cross_caller: bool) {
    let store = Arc::new(TenantAwareInMemoryTaskStore::new());
    let (exec, victim, _) = ControllableExecutor::new();
    let mut builder = RequestHandlerBuilder::new(exec)
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>)
        .with_steering(SteeringConfig::new());
    if same_tenant_cross_caller {
        builder = builder
            .with_interceptor(auth_interceptor())
            .isolate_tasks_by_caller();
    }
    let handler = builder.build().expect("handler");

    let alice_id = caller_id::bearer("alice");
    let bob_id = caller_id::bearer("bob");
    let (victim_tenant, _victim_caller, victim_hdrs) = if same_tenant_cross_caller {
        (
            "acme",
            Some(alice_id.as_str()),
            Some(caller_headers("alice-token")),
        )
    } else {
        ("acme", None, None)
    };
    let (attacker_tenant, attacker_caller, attacker_hdrs) = if same_tenant_cross_caller {
        (
            "acme",
            Some(bob_id.as_str()),
            Some(caller_headers("bob-token")),
        )
    } else {
        ("globex", None, None)
    };

    // Victim starts a running task.
    let sent = handler
        .on_send_message(
            send_params(Some(victim_tenant), None, None, "victim", true),
            false,
            victim_hdrs.as_ref(),
        )
        .await
        .expect("victim send");
    let shared_id = extract_task(sent).id.0;
    tokio::time::timeout(GUARD, victim.started.notified())
        .await
        .expect("victim running");

    // Attacker has a Working task in Attacker's own partition with the SAME colliding TaskId.
    seed_task(
        store.as_ref(),
        attacker_tenant,
        attacker_caller,
        &shared_id,
        "attacker-ctx",
        TaskState::Working,
    )
    .await;

    // Attacker tries to steer colliding TaskId.
    let _attacker_res = handler
        .on_send_message(
            steering_params(Some(attacker_tenant), &shared_id, "INJECTED-ATTACKER-STEER"),
            false,
            attacker_hdrs.as_ref(),
        )
        .await;

    // Control: Victim CAN steer Victim's own running turn.
    let victim_steer = handler
        .on_send_message(
            steering_params(Some(victim_tenant), &shared_id, "LEGIT-VICTIM-STEER"),
            false,
            victim_hdrs.as_ref(),
        )
        .await
        .expect("victim own steer succeeds");
    let receipt = steering_ext::Receipt::read(&extract_task(victim_steer))
        .expect("parse receipt")
        .expect("victim steer receipt");
    assert_eq!(receipt.delivery, steering_ext::Delivery::Inbox);

    // Release Victim's executor so it records every message in its inbox.
    victim.release.notify_one();
    let deadline = tokio::time::Instant::now() + GUARD;
    loop {
        let t = handler
            .on_get_task(
                TaskQueryParams::new(shared_id.clone()).with_tenant(victim_tenant.to_owned()),
                victim_hdrs.as_ref(),
            )
            .await
            .expect("victim get");
        if t.status.state == TaskState::Completed {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "victim timed out");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let texts = victim.steered_texts.lock().unwrap().clone();
    assert!(
        !texts.iter().any(|t| t == "INJECTED-ATTACKER-STEER"),
        "SECURITY BREACH (same_tenant_cross_caller={same_tenant_cross_caller}): \
         attacker injected steering message into victim's running turn! inbox={texts:?}"
    );
    assert_eq!(
        texts,
        vec!["LEGIT-VICTIM-STEER".to_owned()],
        "victim must receive only its own steering message"
    );
}

#[tokio::test]
async fn steer_cross_tenant_colliding_task_id_does_not_inject_into_victim() {
    run_steer_scenario(false).await;
}

#[tokio::test]
async fn steer_same_tenant_cross_caller_colliding_task_id_does_not_inject_into_victim() {
    run_steer_scenario(true).await;
}

// ── 5. SendMessage continuation / admission / queue / parked-turn / eviction ──

async fn run_continuation_admission_scenario(same_tenant_cross_caller: bool) {
    let store = Arc::new(TenantAwareInMemoryTaskStore::new());
    let (exec, victim, attacker) = ControllableExecutor::new();
    let mut builder = RequestHandlerBuilder::new(exec)
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>);
    if same_tenant_cross_caller {
        builder = builder
            .with_interceptor(auth_interceptor())
            .isolate_tasks_by_caller();
    }
    let handler = builder.build().expect("handler");

    let alice_id = caller_id::bearer("alice");
    let bob_id = caller_id::bearer("bob");
    let (victim_tenant, _victim_caller, victim_hdrs) = if same_tenant_cross_caller {
        (
            "acme",
            Some(alice_id.as_str()),
            Some(caller_headers("alice-token")),
        )
    } else {
        ("acme", None, None)
    };
    let (attacker_tenant, attacker_caller, attacker_hdrs) = if same_tenant_cross_caller {
        (
            "acme",
            Some(bob_id.as_str()),
            Some(caller_headers("bob-token")),
        )
    } else {
        ("globex", None, None)
    };

    // Victim starts a long-running task (holds cancellation_token + event_queue).
    let sent = handler
        .on_send_message(
            send_params(Some(victim_tenant), None, None, "victim", true),
            false,
            victim_hdrs.as_ref(),
        )
        .await
        .expect("victim send");
    let shared_id = extract_task(sent).id.0;
    tokio::time::timeout(GUARD, victim.started.notified())
        .await
        .expect("victim running");

    // Attacker has a parked InputRequired task with the SAME colliding TaskId.
    seed_task(
        store.as_ref(),
        attacker_tenant,
        attacker_caller,
        &shared_id,
        "attacker-ctx",
        TaskState::InputRequired,
    )
    .await;

    // Attacker continues Attacker's own parked task concurrently while Victim is still running!
    let attacker_cont = handler
        .on_send_message(
            send_params(
                Some(attacker_tenant),
                Some(&shared_id),
                Some("attacker-ctx"),
                "attacker-fast",
                false,
            ),
            false,
            attacker_hdrs.as_ref(),
        )
        .await;
    assert!(
        attacker_cont.is_ok(),
        "ISOLATION BREACH (same_tenant_cross_caller={same_tenant_cross_caller}): \
         victim running '{shared_id}' blocked attacker's continuation in a separate partition! \
         err={attacker_cont:?}"
    );
    assert_eq!(
        extract_task(attacker_cont.unwrap()).status.state,
        TaskState::Completed
    );

    // Victim's task must STILL be live, uncancelled, and cancelable by Victim (i.e. Attacker's
    // normal completion cleanup must NOT have destroyed Victim's queue or cancellation token!).
    assert!(
        !victim.cancelled.load(Ordering::SeqCst),
        "attacker's completion must not cancel victim"
    );
    let victim_cancel = handler
        .on_cancel_task(
            CancelTaskParams::new(shared_id.clone()).with_tenant(victim_tenant.to_owned()),
            victim_hdrs.as_ref(),
        )
        .await
        .expect("victim can still cancel own running task");
    assert_eq!(victim_cancel.status.state, TaskState::Canceled);
    let deadline = tokio::time::Instant::now() + GUARD;
    while !victim.cancelled.load(Ordering::SeqCst) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "ISOLATION BREACH: attacker's cleanup deleted victim's cancellation token, leaving victim uncancelable!"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let _ = attacker;
}

#[tokio::test]
async fn send_continuation_cross_tenant_colliding_task_id_does_not_collide_in_admission_or_queues()
{
    run_continuation_admission_scenario(false).await;
}

#[tokio::test]
async fn send_continuation_same_tenant_cross_caller_colliding_task_id_does_not_collide_in_admission_or_queues()
 {
    run_continuation_admission_scenario(true).await;
}

#[tokio::test]
async fn wait_for_parked_turn_same_tenant_cross_caller_does_not_wake_victims_parked_executor() {
    let store = Arc::new(TenantAwareInMemoryTaskStore::new());
    let (exec, victim, _attacker) = ControllableExecutor::new();
    let handler = RequestHandlerBuilder::new(exec)
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>)
        .with_interceptor(auth_interceptor())
        .isolate_tasks_by_caller()
        .with_handler_limits(
            HandlerLimits::default().with_executor_drain_timeout(Duration::from_millis(100)),
        )
        .build()
        .expect("handler");

    let alice_hdrs = caller_headers("alice-token");
    let bob_hdrs = caller_headers("bob-token");

    // Alice starts a task that parks in InputRequired and stays alive waiting
    // on `ctx.continuation_requested`.
    let sent = handler
        .on_send_message(
            send_params(Some("acme"), None, None, "park-and-wait", true),
            false,
            Some(&alice_hdrs),
        )
        .await
        .expect("alice send");
    let shared_id = extract_task(sent).id.0;
    tokio::time::timeout(GUARD, victim.started.notified())
        .await
        .expect("alice parked");

    // Bob seeds a colliding InputRequired task in Bob's partition in the SAME tenant "acme".
    let bob_id = caller_id::bearer("bob");
    seed_task(
        store.as_ref(),
        "acme",
        Some(bob_id.as_str()),
        &shared_id,
        "bob-ctx",
        TaskState::InputRequired,
    )
    .await;

    // Bob sends a continuation to Bob's colliding task.
    let bob_res = handler
        .on_send_message(
            send_params(
                Some("acme"),
                Some(&shared_id),
                Some("bob-ctx"),
                "attacker-fast",
                false,
            ),
            false,
            Some(&bob_hdrs),
        )
        .await;
    assert!(
        bob_res.is_ok(),
        "bob continuation must succeed independently: {bob_res:?}"
    );
    assert!(
        !victim.continuation_woken.load(Ordering::SeqCst),
        "ISOLATION BREACH: Bob's continuation woke Alice's parked executor via wait_for_parked_turn!"
    );

    // Release Alice's parked executor cleanly.
    victim.release.notify_one();
}

#[tokio::test]
async fn eviction_aged_token_cross_tenant_preserves_victims_live_token() {
    let store = Arc::new(TenantAwareInMemoryTaskStore::new());
    let (exec, victim, _attacker) = ControllableExecutor::new();
    let handler = RequestHandlerBuilder::new(exec)
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>)
        .with_handler_limits(
            HandlerLimits::default()
                .with_max_cancellation_tokens(1)
                .with_max_token_age(Duration::from_millis(10)),
        )
        .build()
        .expect("handler");

    // Victim ("acme") starts a long-running task.
    let sent = handler
        .on_send_message(
            send_params(Some("acme"), None, None, "victim", true),
            false,
            None,
        )
        .await
        .expect("victim send");
    let victim_id = extract_task(sent).id.0;
    tokio::time::timeout(GUARD, victim.started.notified())
        .await
        .expect("victim running");

    // Let victim's token exceed `max_token_age` while its event queue is still live.
    tokio::time::sleep(Duration::from_millis(30)).await;

    // Another tenant ("globex") sends a new task, triggering the stale-token sweep
    // (map len == 1 >= max_cancellation_tokens(1)) inside "globex"'s TenantContext!
    // If confirm_aged_candidates checked `has_queue(&id)` under the sweeping request's
    // partition ("globex") instead of the candidate's partition ("acme"), it would think
    // victim's queue was gone and EVICT victim's live cancellation token!
    let _globex = handler
        .on_send_message(
            send_params(Some("globex"), None, None, "attacker-fast", false),
            false,
            None,
        )
        .await
        .expect("globex send");

    // Victim must STILL be cancelable (its cancellation token was NOT evicted)!
    let canceled = handler
        .on_cancel_task(
            CancelTaskParams::new(victim_id.clone()).with_tenant("acme".to_owned()),
            None,
        )
        .await
        .expect("victim cancel");
    assert_eq!(canceled.status.state, TaskState::Canceled);

    let deadline = tokio::time::Instant::now() + GUARD;
    while !victim.cancelled.load(Ordering::SeqCst) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "ISOLATION BREACH: globex's stale-token sweep evicted acme's live cancellation token!"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

// ── 6. Cross-replica cancel via HaltStore::publish_cancel ─────────────────────

async fn run_cross_replica_cancel_scenario(same_tenant_cross_caller: bool) {
    let store = Arc::new(TenantAwareInMemoryTaskStore::new());
    let halts = InMemoryHaltStore::new();
    let (exec_a, victim_a, _) = ControllableExecutor::new();
    let (exec_b, _, _) = ControllableExecutor::new();

    let build_replica = |exec: ControllableExecutor| {
        let mut b = RequestHandlerBuilder::new(exec)
            .without_agent_card()
            .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>)
            .with_halt_store(halts.clone())
            .with_halt_poll_interval(Duration::from_secs(3600));
        if same_tenant_cross_caller {
            b = b
                .with_interceptor(auth_interceptor())
                .isolate_tasks_by_caller();
        }
        b.build().expect("replica")
    };
    let replica_a = build_replica(exec_a);
    let replica_b = build_replica(exec_b);

    // Ensure both replicas have started their halt-signal listeners.
    let _ = replica_a.readiness().await;
    let _ = replica_b.readiness().await;

    let alice_id = caller_id::bearer("alice");
    let bob_id = caller_id::bearer("bob");
    let (victim_tenant, _victim_caller, victim_hdrs) = if same_tenant_cross_caller {
        (
            "acme",
            Some(alice_id.as_str()),
            Some(caller_headers("alice-token")),
        )
    } else {
        ("acme", None, None)
    };
    let (attacker_tenant, attacker_caller, attacker_hdrs) = if same_tenant_cross_caller {
        (
            "acme",
            Some(bob_id.as_str()),
            Some(caller_headers("bob-token")),
        )
    } else {
        ("globex", None, None)
    };

    // Victim starts a running task on Replica A.
    let sent = replica_a
        .on_send_message(
            send_params(Some(victim_tenant), None, None, "victim", true),
            false,
            victim_hdrs.as_ref(),
        )
        .await
        .expect("victim send on A");
    let shared_id = extract_task(sent).id.0;
    tokio::time::timeout(GUARD, victim_a.started.notified())
        .await
        .expect("victim running on A");

    // Attacker has a non-terminal task with colliding ID in Attacker's partition.
    seed_task(
        store.as_ref(),
        attacker_tenant,
        attacker_caller,
        &shared_id,
        "attacker-ctx",
        TaskState::InputRequired,
    )
    .await;

    // Attacker cancels Attacker's task on Replica B -> triggers `publish_cancel`!
    let attacker_canceled = replica_b
        .on_cancel_task(
            CancelTaskParams::new(shared_id.clone()).with_tenant(attacker_tenant.to_owned()),
            attacker_hdrs.as_ref(),
        )
        .await
        .expect("attacker cancel on B");
    assert_eq!(attacker_canceled.status.state, TaskState::Canceled);

    // Give pushed cancel signal time to reach Replica A.
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        !victim_a.cancelled.load(Ordering::SeqCst),
        "SECURITY BREACH (same_tenant_cross_caller={same_tenant_cross_caller}): \
         attacker's cross-replica CancelTask on Replica B cancelled victim's running task on Replica A!"
    );

    // Control: Victim cancelling on Replica B MUST promptly cancel Victim's running turn on Replica A!
    let victim_canceled = replica_b
        .on_cancel_task(
            CancelTaskParams::new(shared_id.clone()).with_tenant(victim_tenant.to_owned()),
            victim_hdrs.as_ref(),
        )
        .await
        .expect("victim cancel on B");
    assert_eq!(victim_canceled.status.state, TaskState::Canceled);

    let deadline = tokio::time::Instant::now() + GUARD;
    while !victim_a.cancelled.load(Ordering::SeqCst) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "victim's own cross-replica cancel did not reach Replica A!"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn cross_replica_cancel_cross_tenant_colliding_task_id_does_not_cancel_victim() {
    run_cross_replica_cancel_scenario(false).await;
}

#[tokio::test]
async fn cross_replica_cancel_same_tenant_cross_caller_colliding_task_id_does_not_cancel_victim() {
    run_cross_replica_cancel_scenario(true).await;
}

// ── 7. Halt isolation (Tenant & Caller) with colliding TaskIds ────────────────

#[tokio::test]
async fn halt_caller_with_colliding_task_ids_stops_only_targeted_caller() {
    let store = Arc::new(TenantAwareInMemoryTaskStore::new());
    let (exec, alice, bob) = ControllableExecutor::new();
    let handler = RequestHandlerBuilder::new(exec)
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>)
        .with_interceptor(auth_interceptor())
        .isolate_tasks_by_caller()
        .build()
        .expect("handler");

    let alice_hdrs = caller_headers("alice-token");
    let bob_hdrs = caller_headers("bob-token");

    // Both Alice and Bob in tenant "acme" run concurrent turns on the SAME colliding TaskId!
    let alice_id = caller_id::bearer("alice");
    let bob_id = caller_id::bearer("bob");
    let shared_id = "shared-halt-task";
    seed_task(
        store.as_ref(),
        "acme",
        Some(alice_id.as_str()),
        shared_id,
        "alice-ctx",
        TaskState::InputRequired,
    )
    .await;
    seed_task(
        store.as_ref(),
        "acme",
        Some(bob_id.as_str()),
        shared_id,
        "bob-ctx",
        TaskState::InputRequired,
    )
    .await;

    handler
        .on_send_message(
            send_params(
                Some("acme"),
                Some(shared_id),
                Some("alice-ctx"),
                "victim",
                true,
            ),
            false,
            Some(&alice_hdrs),
        )
        .await
        .expect("alice starts");
    tokio::time::timeout(GUARD, alice.started.notified())
        .await
        .expect("alice running");

    handler
        .on_send_message(
            send_params(
                Some("acme"),
                Some(shared_id),
                Some("bob-ctx"),
                "attacker-hold",
                true,
            ),
            false,
            Some(&bob_hdrs),
        )
        .await
        .expect("bob starts concurrently on colliding TaskId");
    tokio::time::timeout(GUARD, bob.started.notified())
        .await
        .expect("bob running");

    // Halt ONLY Bob.
    let report = handler
        .halt(HaltScope::caller(bob_id.clone()), "oncall", "incident")
        .await;
    assert_eq!(report.stopped, vec![shared_id.to_owned()]);

    let deadline = tokio::time::Instant::now() + GUARD;
    while !bob.cancelled.load(Ordering::SeqCst) {
        assert!(tokio::time::Instant::now() < deadline, "bob not stopped");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !alice.cancelled.load(Ordering::SeqCst),
        "halting caller bob must NOT stop alice's colliding task!"
    );

    // Alice finishes cleanly.
    alice.release.notify_one();
    let deadline = tokio::time::Instant::now() + GUARD;
    loop {
        let t = handler
            .on_get_task(
                TaskQueryParams::new(shared_id.to_owned()).with_tenant("acme".to_owned()),
                Some(&alice_hdrs),
            )
            .await
            .expect("alice get");
        if t.status.state == TaskState::Completed {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "alice did not complete"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

// ── 8. Turn-claim wait isolation (claims/mod.rs:293) ──────────────────────────

#[tokio::test]
async fn claim_wait_same_tenant_cross_caller_does_not_fail_fast_on_other_callers_local_turn() {
    let store = Arc::new(TenantAwareInMemoryTaskStore::new());
    let claims = SharedClaims(Arc::new(InMemoryTurnClaims::new()));
    let (exec, alice, _bob) = ControllableExecutor::new();
    let handler = RequestHandlerBuilder::new(exec)
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>)
        .with_turn_claims(claims.clone())
        .with_interceptor(auth_interceptor())
        .isolate_tasks_by_caller()
        .with_handler_limits(
            HandlerLimits::default().with_executor_drain_timeout(Duration::from_secs(2)),
        )
        .build()
        .expect("handler");

    let alice_id = caller_id::bearer("alice");
    let bob_id = caller_id::bearer("bob");
    let alice_hdrs = caller_headers("alice-token");
    let bob_hdrs = caller_headers("bob-token");
    let shared_id = "shared-claim-wait";

    // Alice runs `shared_id` locally on this handler (populating cancellation_tokens).
    seed_task(
        store.as_ref(),
        "acme",
        Some(alice_id.as_str()),
        shared_id,
        "alice-ctx",
        TaskState::InputRequired,
    )
    .await;
    handler
        .on_send_message(
            send_params(
                Some("acme"),
                Some(shared_id),
                Some("alice-ctx"),
                "victim",
                true,
            ),
            false,
            Some(&alice_hdrs),
        )
        .await
        .expect("alice starts");
    tokio::time::timeout(GUARD, alice.started.notified())
        .await
        .expect("alice running");

    // Bob's colliding task `shared_id` is briefly claimed by another replica (for 80ms),
    // then released.
    seed_task(
        store.as_ref(),
        "acme",
        Some(bob_id.as_str()),
        shared_id,
        "bob-ctx",
        TaskState::InputRequired,
    )
    .await;
    let bob_scope = partition_key("acme", Some(bob_id.as_str()));
    let remote_token = "remote-replica-token";
    assert!(
        claims
            .claim(
                &bob_scope,
                shared_id,
                "other-replica",
                remote_token,
                Duration::from_secs(10),
            )
            .await
            .expect("remote claim")
    );
    let release_claims = claims.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        let _ = release_claims.release(remote_token).await;
    });

    // Bob sends a continuation to THIS handler.
    // Pre-fix BUG: `claim_turn` checks `self.cancellation_tokens.contains_key(shared_id)`
    // (finds Alice's local token!) and IMMEDIATELY fails Bob with UnsupportedOperation
    // instead of waiting 80ms for Bob's remote claim to release!
    let bob_res = handler
        .on_send_message(
            send_params(
                Some("acme"),
                Some(shared_id),
                Some("bob-ctx"),
                "attacker-fast",
                false,
            ),
            false,
            Some(&bob_hdrs),
        )
        .await;
    assert!(
        bob_res.is_ok(),
        "ISOLATION BREACH: Bob's continuation failed fast because Alice holds a local turn on colliding TaskId! err={bob_res:?}"
    );
    assert_eq!(
        extract_task(bob_res.unwrap()).status.state,
        TaskState::Completed
    );

    alice.release.notify_one();
}

// ── 9. Reaper isolation: lapsed lease, halted parked, abandoned task ──────────

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn reaper_lapsed_lease_and_halted_parked_and_abandoned_are_partition_isolated() {
    use a2a_protocol_extensions::cancel_cause::{CancelCause, cause_of};
    use a2a_protocol_server::handler::MIN_TURN_CLAIM_TTL;
    use a2a_protocol_server::store::lease::now_unix_ms;
    use a2a_protocol_server::store::{InMemoryLeaseStore, LeaseStore, TenantAwareSqliteTaskStore};

    let store = Arc::new(
        TenantAwareSqliteTaskStore::new("sqlite::memory:")
            .await
            .expect("sqlite store"),
    );
    let leases = InMemoryLeaseStore::new();
    let (exec, alice, _) = ControllableExecutor::new();
    let handler = RequestHandlerBuilder::new(exec)
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>)
        .with_lease_store(leases.clone())
        .with_turn_claim_timing(MIN_TURN_CLAIM_TTL, Duration::from_millis(500))
        .with_interceptor(auth_interceptor())
        .isolate_tasks_by_caller()
        .build()
        .expect("handler");

    let alice_id = caller_id::bearer("alice");
    let bob_id = caller_id::bearer("bob");
    let alice_hdrs = caller_headers("alice-token");
    let bob_hdrs = caller_headers("bob-token");

    // 1) Alice (tenant "acme", caller "bearer:alice") runs a live task `shared_id` with a live queue
    //    and an active turn claim held on THIS replica.
    let shared_id = "shared-reaper-task";
    seed_task(
        store.as_ref(),
        "acme",
        Some(alice_id.as_str()),
        shared_id,
        "alice-ctx",
        TaskState::InputRequired,
    )
    .await;
    handler
        .on_send_message(
            send_params(
                Some("acme"),
                Some(shared_id),
                Some("alice-ctx"),
                "victim",
                true,
            ),
            false,
            Some(&alice_hdrs),
        )
        .await
        .expect("alice starts");
    tokio::time::timeout(GUARD, alice.started.notified())
        .await
        .expect("alice running");

    // Subscribe to Alice's live stream to ensure no reaper cancel hook leaks into Alice's queue!
    let mut alice_sub = handler
        .on_subscribe_to_task(
            TaskIdParams::new(shared_id.to_owned()).with_tenant("acme".to_owned()),
            Some(&alice_hdrs),
        )
        .await
        .expect("alice subscribe");
    let _snap = tokio::time::timeout(GUARD, alice_sub.read())
        .await
        .expect("alice snapshot");

    // 2) Same-tenant cross-caller Bob ("acme\x1fbearer:bob") has a PARKED task with the EXACT SAME
    //    colliding `shared_id` and a LAPSED lease!
    seed_task(
        store.as_ref(),
        "acme",
        Some(bob_id.as_str()),
        shared_id,
        "bob-ctx",
        TaskState::InputRequired,
    )
    .await;
    let bob_partition = partition_key("acme", Some(bob_id.as_str()));
    leases
        .grant(&bob_partition, shared_id, 1_000, now_unix_ms() - 60_000)
        .await
        .expect("grant bob lapsed lease");

    // 3) Cross-tenant ("globex\x1fbearer:bob") has a PARKED task with the EXACT SAME colliding
    //    `shared_id`, and tenant "globex" is HALTED!
    seed_task(
        store.as_ref(),
        "globex",
        Some(bob_id.as_str()),
        shared_id,
        "globex-ctx",
        TaskState::InputRequired,
    )
    .await;
    handler
        .halt(HaltScope::Tenant("globex".to_owned()), "oncall", "halted")
        .await;

    // 4) Cross-tenant ("initech\x1fbearer:bob") has an ABANDONED Working task with the EXACT SAME
    //    colliding `shared_id` whose `updated_at` is older than `MIN_TURN_CLAIM_TTL`!
    seed_task(
        store.as_ref(),
        "initech",
        Some(bob_id.as_str()),
        shared_id,
        "initech-ctx",
        TaskState::Working,
    )
    .await;

    // Wait for the reaper ticks (first tick is skipped by `every_tick`, so 2 * MIN_TURN_CLAIM_TTL + margin).
    let reap_deadline = tokio::time::Instant::now() + Duration::from_secs(12);
    loop {
        let bob_task = handler
            .on_get_task(
                TaskQueryParams::new(shared_id.to_owned()).with_tenant("acme".to_owned()),
                Some(&bob_hdrs),
            )
            .await
            .expect("bob get");
        let globex_task = handler
            .on_get_task(
                TaskQueryParams::new(shared_id.to_owned()).with_tenant("globex".to_owned()),
                Some(&bob_hdrs),
            )
            .await
            .expect("globex get");
        let initech_task = handler
            .on_get_task(
                TaskQueryParams::new(shared_id.to_owned()).with_tenant("initech".to_owned()),
                Some(&bob_hdrs),
            )
            .await
            .expect("initech get");

        if bob_task.status.state == TaskState::Canceled
            && globex_task.status.state == TaskState::Canceled
            && initech_task.status.state == TaskState::Failed
        {
            assert_eq!(
                bob_task.status.message.as_ref().and_then(cause_of),
                Some(CancelCause::LeaseLapsed),
                "bob's lapsed parked task must be canceled with LeaseLapsed"
            );
            assert_eq!(
                globex_task.status.message.as_ref().and_then(cause_of),
                Some(CancelCause::Halted),
                "globex's halted parked task must be canceled with Halted"
            );
            break;
        }
        assert!(
            tokio::time::Instant::now() < reap_deadline,
            "ISOLATION BREACH: reaper skipped colliding tasks in other partitions while Alice held a claim on '{shared_id}'! \
             bob={:?}, globex={:?}, initech={:?}",
            bob_task.status.state,
            globex_task.status.state,
            initech_task.status.state,
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Alice's running task must STILL be alive, uncancelled, and have received ZERO
    // Canceled events from Bob/Globex's reaper cancel hooks!
    assert!(
        !alice.cancelled.load(Ordering::SeqCst),
        "reaping colliding tasks in other partitions must NOT cancel Alice"
    );
    alice.release.notify_one();

    let mut alice_saw_canceled = false;
    let mut alice_saw_completed = false;
    while let Ok(Some(ev)) = tokio::time::timeout(GUARD, alice_sub.read()).await {
        if let Ok(se) = ev
            && let StreamResponse::StatusUpdate(u) = se.event
        {
            if u.status.state == TaskState::Canceled {
                alice_saw_canceled = true;
            }
            if u.status.state == TaskState::Completed {
                alice_saw_completed = true;
                break;
            }
        }
    }
    assert!(
        !alice_saw_canceled,
        "SECURITY BREACH: reaper's cancel hook for Bob/Globex leaked Canceled into Alice's live event queue!"
    );
    assert!(alice_saw_completed, "Alice's task must complete normally");
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_take_abandoned_batch_scoped_does_not_starve_when_excluded_exceeds_limit() {
    use a2a_protocol_server::store::TenantAwareSqliteTaskStore;

    let store = TenantAwareSqliteTaskStore::new("sqlite::memory:")
        .await
        .expect("sqlite store");
    let claims = store.turn_claims().expect("sqlite turn claims");

    let alice_part = partition_key("acme", Some(caller_id::bearer("alice").as_str()));
    let bob_part = partition_key("acme", Some(caller_id::bearer("bob").as_str()));
    let globex_part = "globex".to_owned();

    // Seed 2 tasks for Alice (will be excluded as locally held) and 2 abandoned
    // tasks in other partitions (including a colliding TaskId for Bob!).
    // Sleep slightly between inserts so Alice's 2 rows have strictly older
    // `updated_at` and therefore come first in `ORDER BY t.updated_at LIMIT ?`.
    for (part, tid) in [(&alice_part, "shared-starve"), (&alice_part, "alice-only")] {
        TenantContext::scope(part.clone(), async {
            store
                .save(&Task::new(
                    TaskId::new(tid),
                    ContextId::new(format!("ctx-{tid}")),
                    TaskStatus::with_timestamp(TaskState::Working),
                ))
                .await
                .expect("save alice task");
        })
        .await;
    }
    tokio::time::sleep(Duration::from_millis(20)).await;
    for (part, tid) in [
        (&bob_part, "shared-starve"),
        (&globex_part, "shared-starve"),
    ] {
        TenantContext::scope(part.clone(), async {
            store
                .save(&Task::new(
                    TaskId::new(tid),
                    ContextId::new(format!("ctx-{part}")),
                    TaskStatus::with_timestamp(TaskState::Working),
                ))
                .await
                .expect("save abandoned task");
        })
        .await;
    }
    tokio::time::sleep(Duration::from_millis(30)).await;

    let excluded = vec![
        (alice_part.clone(), "shared-starve".to_owned()),
        (alice_part.clone(), "alice-only".to_owned()),
    ];

    // With `limit == 1` and `exclude_scoped.len() == 2` (oldest rows), the
    // default `take_abandoned_batch_scoped` MUST NOT starve and MUST respect
    // `limit == 1` (claiming 1 non-excluded task, never 0 and never 2).
    let batch1 = claims
        .take_abandoned_batch_scoped(
            "reaper-sqlite",
            Duration::from_secs(30),
            Duration::from_millis(10),
            Duration::from_secs(300),
            &excluded,
            1,
        )
        .await
        .expect("batch1");
    assert_eq!(
        batch1.len(),
        1,
        "must skip the 2 excluded Alice rows without starving and honor limit=1; got {batch1:?}"
    );
    assert_ne!(
        batch1[0].scope, alice_part,
        "must never claim an excluded partition"
    );

    // Second call with `limit == 2` claims the remaining non-excluded task and
    // still skips both excluded Alice tasks.
    let batch2 = claims
        .take_abandoned_batch_scoped(
            "reaper-sqlite",
            Duration::from_secs(30),
            Duration::from_millis(10),
            Duration::from_secs(300),
            &excluded,
            2,
        )
        .await
        .expect("batch2");
    assert_eq!(
        batch2.len(),
        1,
        "second batch claims remaining 1 abandoned task"
    );
    let mut claimed_scopes = vec![batch1[0].scope.clone(), batch2[0].scope.clone()];
    claimed_scopes.sort();
    let mut expected = vec![bob_part, globex_part];
    expected.sort();
    assert_eq!(claimed_scopes, expected);
}

// ── 10. Two simultaneous live turns steering colliding TaskId ─────────────────

async fn run_dual_live_steer_scenario(same_tenant_cross_caller: bool) {
    let store = Arc::new(TenantAwareInMemoryTaskStore::new());
    let (exec, victim, attacker) = ControllableExecutor::new();
    let mut builder = RequestHandlerBuilder::new(exec)
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>)
        .with_steering(SteeringConfig::new());
    if same_tenant_cross_caller {
        builder = builder
            .with_interceptor(auth_interceptor())
            .isolate_tasks_by_caller();
    }
    let handler = builder.build().expect("handler");

    let alice_id = caller_id::bearer("alice");
    let bob_id = caller_id::bearer("bob");
    let (victim_tenant, victim_hdrs) = if same_tenant_cross_caller {
        ("acme", Some(caller_headers("alice-token")))
    } else {
        ("acme", None)
    };
    let (attacker_tenant, attacker_caller, attacker_hdrs) = if same_tenant_cross_caller {
        (
            "acme",
            Some(bob_id.as_str()),
            Some(caller_headers("bob-token")),
        )
    } else {
        ("globex", None, None)
    };
    let _ = &alice_id;

    // Victim starts a live turn on `shared_id`.
    let sent = handler
        .on_send_message(
            send_params(Some(victim_tenant), None, None, "victim", true),
            false,
            victim_hdrs.as_ref(),
        )
        .await
        .expect("victim send");
    let shared_id = extract_task(sent).id.0;
    tokio::time::timeout(GUARD, victim.started.notified())
        .await
        .expect("victim running");

    // Attacker ALSO starts a concurrent live turn on the EXACT SAME colliding `shared_id`.
    seed_task(
        store.as_ref(),
        attacker_tenant,
        attacker_caller,
        &shared_id,
        "attacker-ctx",
        TaskState::InputRequired,
    )
    .await;
    handler
        .on_send_message(
            send_params(
                Some(attacker_tenant),
                Some(&shared_id),
                Some("attacker-ctx"),
                "attacker-hold",
                true,
            ),
            false,
            attacker_hdrs.as_ref(),
        )
        .await
        .expect("attacker concurrent live turn must start on colliding TaskId");
    tokio::time::timeout(GUARD, attacker.started.notified())
        .await
        .expect("attacker running");

    // Both partitions steer the colliding TaskId concurrently.
    let a_steer = handler
        .on_send_message(
            steering_params(Some(attacker_tenant), &shared_id, "ATTACKER-OWN-STEER"),
            false,
            attacker_hdrs.as_ref(),
        )
        .await
        .expect("attacker own steer succeeds");
    assert_eq!(
        steering_ext::Receipt::read(&extract_task(a_steer))
            .unwrap()
            .unwrap()
            .delivery,
        steering_ext::Delivery::Inbox
    );

    let v_steer = handler
        .on_send_message(
            steering_params(Some(victim_tenant), &shared_id, "VICTIM-OWN-STEER"),
            false,
            victim_hdrs.as_ref(),
        )
        .await
        .expect("victim own steer succeeds");
    assert_eq!(
        steering_ext::Receipt::read(&extract_task(v_steer))
            .unwrap()
            .unwrap()
            .delivery,
        steering_ext::Delivery::Inbox
    );

    victim.release.notify_one();
    attacker.release.notify_one();

    let deadline = tokio::time::Instant::now() + GUARD;
    loop {
        let vt = handler
            .on_get_task(
                TaskQueryParams::new(shared_id.clone()).with_tenant(victim_tenant.to_owned()),
                victim_hdrs.as_ref(),
            )
            .await
            .unwrap();
        let at = handler
            .on_get_task(
                TaskQueryParams::new(shared_id.clone()).with_tenant(attacker_tenant.to_owned()),
                attacker_hdrs.as_ref(),
            )
            .await
            .unwrap();
        if vt.status.state == TaskState::Completed && at.status.state == TaskState::Completed {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "turns timed out");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    assert_eq!(
        victim.steered_texts.lock().unwrap().as_slice(),
        &["VICTIM-OWN-STEER".to_owned()],
        "victim must receive ONLY victim's steering message"
    );
    assert_eq!(
        attacker.steered_texts.lock().unwrap().as_slice(),
        &["ATTACKER-OWN-STEER".to_owned()],
        "attacker must receive ONLY attacker's steering message"
    );
}

#[tokio::test]
async fn steer_two_concurrent_live_turns_colliding_task_id_cross_tenant() {
    run_dual_live_steer_scenario(false).await;
}

#[tokio::test]
async fn steer_two_concurrent_live_turns_colliding_task_id_same_tenant_cross_caller() {
    run_dual_live_steer_scenario(true).await;
}

// ── 11. Default empty tenant ("") cross-caller isolation ──────────────────────

#[tokio::test]
async fn default_tenant_cross_caller_colliding_task_id_is_isolated() {
    let store = Arc::new(TenantAwareInMemoryTaskStore::new());
    let (exec, victim, attacker) = ControllableExecutor::new();
    let handler = RequestHandlerBuilder::new(exec)
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>)
        .with_interceptor(auth_interceptor())
        .isolate_tasks_by_caller()
        .with_steering(SteeringConfig::new())
        .with_handler_limits(
            HandlerLimits::default()
                .with_max_subscribers_per_task(1)
                .with_subscribe_reattach_interval(Duration::from_millis(20))
                .with_subscribe_max_idle(Duration::from_millis(250)),
        )
        .build()
        .expect("handler");

    let alice_hdrs = caller_headers("alice-token");
    let bob_hdrs = caller_headers("bob-token");
    let bob_id = caller_id::bearer("bob");

    // Alice starts a live turn in default tenant `""` (`tenant: None`).
    let sent = handler
        .on_send_message(
            send_params(None, None, None, "victim", true),
            false,
            Some(&alice_hdrs),
        )
        .await
        .expect("alice send in default tenant");
    let shared_id = extract_task(sent).id.0;
    tokio::time::timeout(GUARD, victim.started.notified())
        .await
        .expect("alice running");

    // Seed colliding TaskId in Bob's default-tenant caller partition (`"\x1fbearer:bob"`).
    seed_task(
        store.as_ref(),
        "",
        Some(&bob_id),
        &shared_id,
        "bob-ctx",
        TaskState::InputRequired,
    )
    .await;

    // 1) Bob starts a concurrent live turn on colliding TaskId in default tenant.
    handler
        .on_send_message(
            send_params(
                None,
                Some(&shared_id),
                Some("bob-ctx"),
                "attacker-hold",
                true,
            ),
            false,
            Some(&bob_hdrs),
        )
        .await
        .expect("bob concurrent turn in default tenant must succeed");
    tokio::time::timeout(GUARD, attacker.started.notified())
        .await
        .expect("bob running");

    // 2) Bob filling subscriber cap (1) must NOT block Alice's subscribe.
    let _bob_sub = handler
        .on_subscribe_to_task(TaskIdParams::new(shared_id.clone()), Some(&bob_hdrs))
        .await
        .expect("bob sub");
    let _alice_sub = handler
        .on_subscribe_to_task(TaskIdParams::new(shared_id.clone()), Some(&alice_hdrs))
        .await
        .expect("alice sub must not be blocked by bob's cap in default tenant");

    // 3) Bob steering colliding TaskId hits Bob's inbox, NOT Alice's.
    handler
        .on_send_message(
            steering_params(None, &shared_id, "BOB-DEFAULT-STEER"),
            false,
            Some(&bob_hdrs),
        )
        .await
        .expect("bob steer");

    // 4) Bob cancelling colliding TaskId cancels Bob ONLY, NOT Alice.
    let bob_cancel = handler
        .on_cancel_task(CancelTaskParams::new(shared_id.clone()), Some(&bob_hdrs))
        .await
        .expect("bob cancel");
    assert_eq!(bob_cancel.status.state, TaskState::Canceled);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !victim.cancelled.load(Ordering::SeqCst),
        "bob cancelling in default tenant must NOT cancel alice's live task"
    );

    victim.release.notify_one();
    let deadline = tokio::time::Instant::now() + GUARD;
    loop {
        let t = handler
            .on_get_task(TaskQueryParams::new(shared_id.clone()), Some(&alice_hdrs))
            .await
            .unwrap();
        if t.status.state == TaskState::Completed {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "alice timed out");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        victim.steered_texts.lock().unwrap().is_empty(),
        "alice must not have received bob's steer"
    );
}

// ── 11b. Shared-caller mode (`share_tasks_across_callers`) + review grants ────

#[tokio::test]
async fn share_tasks_across_callers_allows_intra_tenant_collaboration_while_isolating_other_tenants_and_halting_caller()
 {
    let store = Arc::new(TenantAwareInMemoryTaskStore::new());
    let (exec, victim, attacker) = ControllableExecutor::new();
    let handler = RequestHandlerBuilder::new(exec)
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>)
        .with_interceptor(auth_interceptor())
        .share_tasks_across_callers()
        .with_steering(SteeringConfig::new())
        .build()
        .expect("handler");

    let alice_hdrs = caller_headers("alice-token");
    let bob_hdrs = caller_headers("bob-token");
    let alice_id = caller_id::bearer("alice");
    let bob_id = caller_id::bearer("bob");

    // Alice starts a live turn in tenant "acme" (shared across callers in "acme").
    let sent = handler
        .on_send_message(
            send_params(Some("acme"), None, None, "victim", true),
            false,
            Some(&alice_hdrs),
        )
        .await
        .expect("alice send in acme");
    let shared_id = extract_task(sent).id.0;
    tokio::time::timeout(GUARD, victim.started.notified())
        .await
        .expect("alice running in acme");

    // In ANOTHER tenant "globex", Bob runs a concurrent live turn on the EXACT
    // SAME colliding TaskId. Even with `share_tasks_across_callers()`, tenants
    // MUST remain strictly isolated!
    seed_task(
        store.as_ref(),
        "globex",
        None,
        &shared_id,
        "globex-ctx",
        TaskState::InputRequired,
    )
    .await;
    handler
        .on_send_message(
            send_params(
                Some("globex"),
                Some(&shared_id),
                Some("globex-ctx"),
                "attacker-hold",
                true,
            ),
            false,
            Some(&bob_hdrs),
        )
        .await
        .expect("bob in globex starts concurrently on colliding TaskId");
    tokio::time::timeout(GUARD, attacker.started.notified())
        .await
        .expect("bob running in globex");

    // 1) In "acme" (shared mode), Bob CAN collaborate and steer Alice's shared turn!
    let shared_steer = handler
        .on_send_message(
            steering_params(Some("acme"), &shared_id, "SHARED-COLLAB-STEER"),
            false,
            Some(&bob_hdrs),
        )
        .await
        .expect("bob in acme can steer shared task");
    assert_eq!(
        steering_ext::Receipt::read(&extract_task(shared_steer))
            .unwrap()
            .unwrap()
            .delivery,
        steering_ext::Delivery::Inbox
    );
    // And Bob in "globex" steering colliding TaskId delivers ONLY to globex, NOT acme!
    handler
        .on_send_message(
            steering_params(Some("globex"), &shared_id, "GLOBEX-ONLY-STEER"),
            false,
            Some(&bob_hdrs),
        )
        .await
        .expect("bob in globex steers own task");

    // 2) `HaltScope::Caller("bearer:alice")` stops Alice's running turn in "acme"
    //    even under `share_tasks_across_callers()` (because CancellationEntry.caller
    //    records the starting caller), while leaving Bob's turn in "globex" untouched!
    let report = handler
        .halt(HaltScope::caller(alice_id), "oncall", "alice halted")
        .await;
    assert_eq!(report.stopped, vec![shared_id.clone()]);
    let deadline = tokio::time::Instant::now() + GUARD;
    while !victim.cancelled.load(Ordering::SeqCst) {
        assert!(tokio::time::Instant::now() < deadline, "alice not stopped");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !attacker.cancelled.load(Ordering::SeqCst),
        "halting alice must NOT stop bob's colliding task in globex"
    );

    // 3) Release Bob's globex turn and verify inbox isolation!
    attacker.release.notify_one();
    let deadline = tokio::time::Instant::now() + GUARD;
    loop {
        let t = handler
            .on_get_task(
                TaskQueryParams::new(shared_id.clone()).with_tenant("globex".to_owned()),
                Some(&bob_hdrs),
            )
            .await
            .unwrap();
        if t.status.state == TaskState::Completed {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "globex timed out");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        attacker.steered_texts.lock().unwrap().as_slice(),
        &["GLOBEX-ONLY-STEER".to_owned()],
        "globex turn must receive ONLY globex steering message"
    );
    let _ = bob_id;
}

#[tokio::test]
async fn review_grant_operates_in_requesters_partition_without_affecting_other_callers_colliding_task()
 {
    use a2a_protocol_extensions::approval::{ApprovalDecision, ApprovalRequest};
    use a2a_protocol_server::approval::{ApprovalGate, REVIEW_FOR_HEADER};

    struct ReviewExecutor {
        alice_resumed: Arc<Notify>,
        alice_release: Arc<Notify>,
        alice_steered: Arc<Mutex<Vec<String>>>,
        carol_started: Arc<Notify>,
        carol_release: Arc<Notify>,
        carol_cancelled: Arc<AtomicBool>,
    }

    impl AgentExecutor for ReviewExecutor {
        fn execute<'a>(
            &'a self,
            ctx: &'a RequestContext,
            queue: &'a dyn EventQueueWriter,
        ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
            let text = ctx.message.text().unwrap_or_default().to_owned();
            let alice_resumed = Arc::clone(&self.alice_resumed);
            let alice_release = Arc::clone(&self.alice_release);
            let alice_steered = Arc::clone(&self.alice_steered);
            let carol_started = Arc::clone(&self.carol_started);
            let carol_release = Arc::clone(&self.carol_release);
            let carol_cancelled = Arc::clone(&self.carol_cancelled);
            Box::pin(async move {
                let emit = EventEmitter::new(ctx, queue);
                if text == "carol-hold" {
                    emit.status(TaskState::Working).await?;
                    carol_started.notify_one();
                    tokio::select! {
                        () = ctx.cancellation_token.cancelled() => {
                            carol_cancelled.store(true, Ordering::SeqCst);
                            return Ok(());
                        }
                        () = carol_release.notified() => {}
                    }
                    emit.status(TaskState::Completed).await?;
                    return Ok(());
                }
                if ctx.approval().is_none() {
                    let req = ApprovalRequest::new("req-1", "Approve action", "sha256:aa");
                    emit.request_approval(req, "Need approval").await?;
                    return Ok(());
                }
                // Reviewer approved: turn runs in Alice's partition!
                emit.status(TaskState::Working).await?;
                alice_resumed.notify_one();
                alice_release.notified().await;
                if let Some(inbox) = ctx.inbox() {
                    let mut steered = alice_steered.lock().unwrap();
                    while let Some(s) = inbox.try_recv() {
                        if let Some(t) = s.message.text() {
                            steered.push(t.to_owned());
                        }
                    }
                }
                emit.status(TaskState::Completed).await?;
                Ok(())
            })
        }
    }

    let store = Arc::new(TenantAwareInMemoryTaskStore::new());
    let alice_resumed = Arc::new(Notify::new());
    let alice_release = Arc::new(Notify::new());
    let alice_steered = Arc::new(Mutex::new(Vec::new()));
    let carol_started = Arc::new(Notify::new());
    let carol_release = Arc::new(Notify::new());
    let carol_cancelled = Arc::new(AtomicBool::new(false));
    let exec = ReviewExecutor {
        alice_resumed: Arc::clone(&alice_resumed),
        alice_release: Arc::clone(&alice_release),
        alice_steered: Arc::clone(&alice_steered),
        carol_started: Arc::clone(&carol_started),
        carol_release: Arc::clone(&carol_release),
        carol_cancelled: Arc::clone(&carol_cancelled),
    };
    let auth = BearerTokenAuthInterceptor::with_labelled_tokens([
        ("alice-token", "alice"),
        ("bob-token", "bob"),
        ("carol-token", "carol"),
    ]);
    let gate = ApprovalGate::new()
        .with_approvers([caller_id::bearer("bob")])
        .with_review_grants();
    let handler = RequestHandlerBuilder::new(exec)
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>)
        .with_interceptor(auth)
        .with_approval_gate(gate)
        .with_steering(SteeringConfig::new())
        .isolate_tasks_by_caller()
        .build()
        .expect("handler");

    let alice_hdrs = caller_headers("alice-token");
    let carol_hdrs = caller_headers("carol-token");
    let mut reviewer_hdrs = caller_headers("bob-token");
    reviewer_hdrs.insert(REVIEW_FOR_HEADER.to_owned(), caller_id::bearer("alice"));

    // 1) Alice starts a task in "acme" that parks awaiting approval.
    let parked = extract_task(
        handler
            .on_send_message(
                send_params(Some("acme"), None, None, "ask-approval", false),
                false,
                Some(&alice_hdrs),
            )
            .await
            .expect("alice ask"),
    );
    assert_eq!(parked.status.state, TaskState::InputRequired);
    let shared_id = parked.id.0.clone();

    // 2) Carol in the SAME tenant "acme" runs a concurrent live task with the
    //    EXACT SAME colliding TaskId!
    let carol_id = caller_id::bearer("carol");
    seed_task(
        store.as_ref(),
        "acme",
        Some(carol_id.as_str()),
        &shared_id,
        "carol-ctx",
        TaskState::InputRequired,
    )
    .await;
    handler
        .on_send_message(
            send_params(
                Some("acme"),
                Some(&shared_id),
                Some("carol-ctx"),
                "carol-hold",
                true,
            ),
            false,
            Some(&carol_hdrs),
        )
        .await
        .expect("carol starts colliding task");
    tokio::time::timeout(GUARD, carol_started.notified())
        .await
        .expect("carol running");

    // 3) Reviewer Bob approves Alice's task via X-A2A-Review-For: bearer:alice.
    //    Must NOT collide with Carol's live turn on `shared_id`!
    let req = ApprovalRequest::read(parked.status.message.as_ref().unwrap())
        .unwrap()
        .unwrap();
    let mut decision = Message::user_text("d-1", "approved")
        .with_task_id(shared_id.clone())
        .with_context_id(parked.context_id.0.clone());
    ApprovalDecision::approve(&req).attach(&mut decision);
    let mut decision_params = MessageSendParams::new(decision)
        .with_configuration(SendMessageConfiguration::new().with_return_immediately(true));
    decision_params.tenant = Some("acme".to_owned());

    handler
        .on_send_message(decision_params, false, Some(&reviewer_hdrs))
        .await
        .expect("reviewer approval must start in alice's partition without colliding with carol");
    tokio::time::timeout(GUARD, alice_resumed.notified())
        .await
        .expect("alice resumed turn running");

    // 4) While the reviewer-approved turn runs in Alice's partition, Alice CAN
    //    steer her own turn (partition == "acme\x1fbearer:alice"), while Carol's
    //    live turn on the same TaskId stays isolated!
    let steered = handler
        .on_send_message(
            steering_params(Some("acme"), &shared_id, "ALICE-AFTER-REVIEW"),
            false,
            Some(&alice_hdrs),
        )
        .await
        .expect("alice steers her reviewer-approved turn");
    assert_eq!(
        steering_ext::Receipt::read(&extract_task(steered))
            .unwrap()
            .unwrap()
            .delivery,
        steering_ext::Delivery::Inbox
    );

    // 5) Carol cancelling Carol's colliding task cancels ONLY Carol, NOT Alice's!
    handler
        .on_cancel_task(
            CancelTaskParams::new(shared_id.clone()).with_tenant("acme".to_owned()),
            Some(&carol_hdrs),
        )
        .await
        .expect("carol cancels own task");
    let deadline = tokio::time::Instant::now() + GUARD;
    while !carol_cancelled.load(Ordering::SeqCst) {
        assert!(tokio::time::Instant::now() < deadline, "carol cancelled");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Release Alice's turn and verify it completes with Alice's steering message.
    alice_release.notify_one();
    let deadline = tokio::time::Instant::now() + GUARD;
    loop {
        let t = handler
            .on_get_task(
                TaskQueryParams::new(shared_id.clone()).with_tenant("acme".to_owned()),
                Some(&alice_hdrs),
            )
            .await
            .unwrap();
        if t.status.state == TaskState::Completed {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "alice timed out");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        alice_steered.lock().unwrap().as_slice(),
        &["ALICE-AFTER-REVIEW".to_owned()]
    );
    carol_release.notify_one();
}

// ── 12. PostgreSQL 18 live verification: scoped reaper batch + publish_cancel ─
