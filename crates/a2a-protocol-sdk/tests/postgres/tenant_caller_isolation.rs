// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

#[path = "../../../a2a-protocol-server/tests/support/tenant_caller_isolation.rs"]
mod shared;
#[allow(unused_imports)]
use shared::*;

#[tokio::test]
#[ignore = "requires live PostgreSQL via A2A_TEST_POSTGRES_URL"]
async fn postgres_take_abandoned_batch_scoped_and_publish_cancel_partition_isolation() {
    use a2a_protocol_server::store::{PostgresTaskStore, TaskRepository};
    use a2a_swarm::PostgresHaltStore;
    use std::str::FromStr as _;

    let admin_url = std::env::var("A2A_TEST_POSTGRES_URL")
        .expect("A2A_TEST_POSTGRES_URL must point at live PostgreSQL");
    let schema = format!("w1_01_{}", uuid::Uuid::new_v4().simple());
    let admin = sqlx::PgPool::connect(&admin_url)
        .await
        .expect("connect admin pg");
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .expect("create schema");

    // Set `search_path` in `PgConnectOptions` (not `after_connect`) so derived
    // pools such as `PostgresTurnClaims`'s dedicated renewal pool inherit the
    // isolated schema instead of falling back to `public`.
    let options = sqlx::postgres::PgConnectOptions::from_str(&admin_url)
        .expect("parse pg url")
        .options([("search_path", schema.as_str())]);
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(8)
        .connect_with(options)
        .await
        .expect("connect schema pool");

    let store = Arc::new(
        PostgresTaskStore::from_pool(pool.clone())
            .await
            .expect("init pg task store"),
    );
    let claims = store.turn_claims().expect("pg turn claims");
    let shared_id = "pg-colliding-id";
    let alice_part = format!("acme{CALLER_SEP}{}", caller_id::bearer("alice"));
    let bob_part = format!("acme{CALLER_SEP}{}", caller_id::bearer("bob"));
    let globex_part = "globex".to_owned();

    // Seed colliding abandoned Working tasks across 3 partitions (aged past quiet window).
    for part in [&alice_part, &bob_part, &globex_part] {
        TenantContext::scope(part.clone(), async {
            store
                .save(&Task::new(
                    TaskId::new(shared_id),
                    ContextId::new(format!("ctx-{part}")),
                    TaskStatus::with_timestamp(TaskState::Working),
                ))
                .await
                .expect("save pg task");
        })
        .await;
    }
    let mut tx = pool.begin().await.expect("begin age tx");
    sqlx::query("SET LOCAL a2a.claims = 'on'")
        .execute(&mut *tx)
        .await
        .expect("mark claims writer");
    sqlx::query("UPDATE tenant_tasks SET updated_at = NOW() - INTERVAL '1 hour' WHERE id = $1")
        .bind(shared_id)
        .execute(&mut *tx)
        .await
        .expect("age pg tasks");
    tx.commit().await.expect("commit age tx");

    // Part A: `take_abandoned_batch_scoped` excluding ONLY (alice_part, shared_id)
    // must claim bob_part and globex_part while leaving alice_part untouched!
    let excluded = vec![(alice_part.clone(), shared_id.to_owned())];
    let claimed = claims
        .take_abandoned_batch_scoped(
            "reaper-pg",
            Duration::from_secs(30),
            Duration::from_secs(5),
            Duration::from_secs(300),
            &excluded,
            10,
        )
        .await
        .expect("take_abandoned_batch_scoped");
    let mut scopes: Vec<String> = claimed.iter().map(|c| c.scope.clone()).collect();
    scopes.sort();
    let mut expected_scopes = vec![bob_part.clone(), globex_part.clone()];
    expected_scopes.sort();
    assert_eq!(
        scopes, expected_scopes,
        "PG18 take_abandoned_batch_scoped must skip ONLY Alice's excluded partition and claim Bob + Globex"
    );

    // Part B: PostgresHaltStore::publish_cancel preserves `\u{1f}` caller partition
    // over PG LISTEN/NOTIFY and cancels ONLY Bob's live task across replicas!
    let halt_a = PostgresHaltStore::from_pool(pool.clone())
        .await
        .expect("halt store A");
    let halt_b = PostgresHaltStore::from_pool(pool.clone())
        .await
        .expect("halt store B");

    let (exec_a, alice_ctrl, bob_ctrl) = ControllableExecutor::new();
    let replica_a = RequestHandlerBuilder::new(exec_a)
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>)
        .with_halt_store(halt_a)
        .with_interceptor(auth_interceptor())
        .isolate_tasks_by_caller()
        .build()
        .expect("replica_a");

    let (exec_b, _, _) = ControllableExecutor::new();
    let replica_b = RequestHandlerBuilder::new(exec_b)
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&store) as Arc<dyn TaskStore>)
        .with_halt_store(halt_b)
        .with_interceptor(auth_interceptor())
        .isolate_tasks_by_caller()
        .build()
        .expect("replica_b");

    let alice_hdrs = caller_headers("alice-token");
    let bob_hdrs = caller_headers("bob-token");

    // Start live turns on Replica A for BOTH Alice and Bob on colliding TaskId.
    let pg_cancel_id = "pg-cancel-colliding";
    for (caller_opt, ctx_id) in [
        (Some(caller_id::bearer("alice")), "pg-a-ctx"),
        (Some(caller_id::bearer("bob")), "pg-b-ctx"),
    ] {
        seed_task(
            store.as_ref(),
            "acme",
            caller_opt.as_deref(),
            pg_cancel_id,
            ctx_id,
            TaskState::InputRequired,
        )
        .await;
    }
    replica_a
        .on_send_message(
            send_params(
                Some("acme"),
                Some(pg_cancel_id),
                Some("pg-a-ctx"),
                "victim",
                true,
            ),
            false,
            Some(&alice_hdrs),
        )
        .await
        .expect("alice live on A");
    tokio::time::timeout(GUARD, alice_ctrl.started.notified())
        .await
        .expect("alice running");

    replica_a
        .on_send_message(
            send_params(
                Some("acme"),
                Some(pg_cancel_id),
                Some("pg-b-ctx"),
                "attacker-hold",
                true,
            ),
            false,
            Some(&bob_hdrs),
        )
        .await
        .expect("bob live on A");
    tokio::time::timeout(GUARD, bob_ctrl.started.notified())
        .await
        .expect("bob running");

    // Give PG LISTEN subscriber a brief moment to attach.
    tokio::time::sleep(Duration::from_millis(150)).await;

    // Bob cancels colliding TaskId via Replica B -> PG NOTIFY with "acme\x1fbearer:bob".
    let cancelled = replica_b
        .on_cancel_task(
            CancelTaskParams::new(pg_cancel_id.to_owned()).with_tenant("acme".to_owned()),
            Some(&bob_hdrs),
        )
        .await
        .expect("bob cancel via replica B");
    assert_eq!(cancelled.status.state, TaskState::Canceled);

    // Bob's running turn on Replica A MUST be cancelled via PG LISTEN/NOTIFY.
    let wait_bob = tokio::time::Instant::now() + GUARD;
    while !bob_ctrl.cancelled.load(Ordering::SeqCst) {
        assert!(
            tokio::time::Instant::now() < wait_bob,
            "bob's live turn on Replica A was not cancelled via PG publish_cancel"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Alice's colliding live turn on Replica A MUST stay alive and uncancelled!
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        !alice_ctrl.cancelled.load(Ordering::SeqCst),
        "SECURITY BREACH: PG publish_cancel for Bob cancelled Alice's colliding TaskId!"
    );

    alice_ctrl.release.notify_one();
    let _ = replica_a.shutdown().await;
    let _ = replica_b.shutdown().await;

    pool.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP SCHEMA IF EXISTS {schema} CASCADE"
    )))
    .execute(&admin)
    .await
    .expect("drop schema");
    admin.close().await;
}
