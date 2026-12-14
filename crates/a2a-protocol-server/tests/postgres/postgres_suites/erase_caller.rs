// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Spec §13.4 caller data erasure and GDPR controller tests on PostgreSQL.

#[path = "../../support/erase_caller.rs"]
mod shared;

use std::sync::Arc;

#[cfg(feature = "encryption")]
use a2a_protocol_server::store::TaskStore;
#[cfg(feature = "encryption")]
use shared::start;
use shared::{alice_is_erased_and_bob_is_not, handler};

#[tokio::test]
#[ignore = "requires a live PostgreSQL server (set A2A_TEST_POSTGRES_URL)"]
async fn erase_caller_removes_a_callers_data_from_the_postgres_stores() {
    use a2a_protocol_server::push::TenantAwarePostgresPushConfigStore;
    use a2a_protocol_server::store::TenantAwarePostgresTaskStore;

    let admin_url = std::env::var("A2A_TEST_POSTGRES_URL")
        .expect("A2A_TEST_POSTGRES_URL must point at a live PostgreSQL server");
    let (base, _) = admin_url.rsplit_once('/').expect("a database path");
    let name = format!("a2a_test_erase_{}", uuid::Uuid::new_v4().simple());
    let admin = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&admin_url)
        .await
        .expect("admin");
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
        .execute(&admin)
        .await
        .expect("create");
    let url = format!("{base}/{name}");
    {
        let tasks = Arc::new(
            TenantAwarePostgresTaskStore::new(&url)
                .await
                .expect("tasks"),
        );
        let push = Arc::new(
            TenantAwarePostgresPushConfigStore::new(&url)
                .await
                .expect("push store"),
        );
        let h = handler(tasks.clone(), push.clone());
        let erase = Box::pin(async {
            (
                tasks.erase_caller("bearer:alice").await.expect("tasks"),
                push.erase_caller("bearer:alice").await.expect("webhooks"),
            )
        });
        alice_is_erased_and_bob_is_not(&h, erase).await;
    }
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"
    )))
    .execute(&admin)
    .await
    .expect("drop");
}

#[cfg(feature = "encryption")]
async fn verify_pg_outbox_dlq(url: &str, alice: &str) {
    use std::time::Duration;

    use a2a_protocol_server::push::outbox::NewDelivery;
    use a2a_protocol_server::push::{PostgresPushOutbox, PushOutbox};
    use a2a_protocol_server::store::encrypted::{AES_256_KEY_LEN, Aes256GcmCipher};
    use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
    use a2a_protocol_types::task::{ContextId, TaskId, TaskState, TaskStatus};

    let event = StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
        TaskId::new("t-dlq"),
        ContextId::new("ctx"),
        TaskStatus::new(TaskState::Working),
    ));
    let cipher_a = Arc::new(Aes256GcmCipher::new("ka", [11u8; AES_256_KEY_LEN]).expect("ca"));
    let cipher_b = Arc::new(Aes256GcmCipher::new("kb", [22u8; AES_256_KEY_LEN]).expect("cb"));
    let writer = PostgresPushOutbox::new(url)
        .await
        .expect("outbox writer")
        .with_cipher(cipher_a);
    writer
        .record(
            vec![NewDelivery {
                delivery_id: "pg-dlq-1".into(),
                tenant: "acme".into(),
                caller: Some(alice.into()),
                task_id: "t-dlq".into(),
                config_id: "c1".into(),
                event,
                ends_turn: false,
            }],
            10,
        )
        .await
        .expect("record");

    let reader = PostgresPushOutbox::new(url)
        .await
        .expect("outbox reader")
        .with_cipher(cipher_b);
    assert!(
        reader.export_caller(alice).await.is_err(),
        "PG export_caller must fail closed on undecodable live outbox rows"
    );
    assert_eq!(
        reader
            .claim("w1", 10, Duration::from_secs(30))
            .await
            .expect("claim")
            .len(),
        0
    );
    assert!(
        reader
            .export_caller(alice)
            .await
            .expect("export after dlq")
            .is_empty()
    );
    let dlq = reader.list_dead_letter(10).await.expect("list dlq");
    assert_eq!(dlq.len(), 1);
    assert_eq!(dlq[0].delivery_id, "pg-dlq-1");
    let seq = dlq[0].seq;
    assert!(reader.replay_dead_letter(seq).await.expect("replay"));
    assert_eq!(reader.list_dead_letter(10).await.expect("after").len(), 0);
    let _ = reader
        .claim("w1", 10, Duration::from_secs(30))
        .await
        .expect("re-quarantine");
    assert!(reader.purge_dead_letter(seq).await.expect("purge"));
    assert_eq!(reader.list_dead_letter(10).await.expect("empty").len(), 0);
}

#[cfg(feature = "encryption")]
async fn seed_pg_caller_controller(
    url: &str,
    alice: &str,
) -> a2a_protocol_server::gdpr::CallerDataController {
    use std::time::Duration;

    use a2a_protocol_extensions::delegation_journal::{DelegationJournal, DelegationRecord};
    use a2a_protocol_server::gdpr::CallerDataController;
    use a2a_protocol_server::push::outbox::NewDelivery;
    use a2a_protocol_server::push::{
        PostgresPushOutbox, PushOutbox, TenantAwarePostgresPushConfigStore,
    };
    use a2a_protocol_server::store::{
        LeaseStore, PostgresDelegationJournal, PostgresLeaseStore, TenantAwarePostgresTaskStore,
    };
    use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
    use a2a_protocol_types::task::{ContextId, TaskId, TaskState, TaskStatus};

    let partition = format!("acme\x1f{alice}");
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect(url)
        .await
        .expect("pg pool");
    let tasks = Arc::new(TenantAwarePostgresTaskStore::new(url).await.expect("tasks"));
    let push = Arc::new(
        TenantAwarePostgresPushConfigStore::new(url)
            .await
            .expect("push"),
    );
    let outbox = Arc::new(PostgresPushOutbox::new(url).await.expect("outbox"));
    let delegations = Arc::new(
        PostgresDelegationJournal::from_pool(pool.clone())
            .await
            .expect("del"),
    );
    let leases = Arc::new(PostgresLeaseStore::from_pool(pool).await.expect("leases"));
    let claims = tasks.turn_claims().expect("pg turn claims");

    let h = handler(tasks.clone(), push.clone());
    let _ = start(&h, "alice-token", "acme").await;
    let _ = start(&h, "bob-token", "acme").await;
    outbox
        .record(
            vec![NewDelivery {
                delivery_id: "pg-d1".into(),
                tenant: partition.clone(),
                caller: Some(alice.into()),
                task_id: "t1".into(),
                config_id: "c1".into(),
                event: StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
                    TaskId::new("t1"),
                    ContextId::new("c"),
                    TaskStatus::new(TaskState::Working),
                )),
                ends_turn: false,
            }],
            10,
        )
        .await
        .expect("record");
    delegations
        .begin(
            &DelegationRecord::new("del-pg-1", alice, "https://worker", 100)
                .with_tenant(Some(partition.clone())),
        )
        .await
        .expect("del");
    leases
        .grant_grouped_fenced(&partition, "t1", "grp-pg", 10_000, 999_999)
        .await
        .expect("lease");
    assert!(
        claims
            .claim(
                &partition,
                "t1",
                "r1",
                "tok-pg-alice",
                Duration::from_secs(60)
            )
            .await
            .expect("claim")
    );
    CallerDataController::new()
        .with_task_store(tasks)
        .with_push_config_store(push)
        .with_push_outbox(outbox)
        .with_delegation_journal(delegations)
        .with_lease_store(leases)
        .with_turn_claims(claims)
}

#[cfg(feature = "encryption")]
async fn run_pg_caller_controller_test(url: &str) {
    let alice = "bearer:alice";
    let ctrl = seed_pg_caller_controller(url, alice).await;
    let before = ctrl.export_caller(alice).await.expect("export before");
    assert_eq!(before.tasks.len(), 1);
    assert_eq!(before.push_configs.len(), 1);
    assert_eq!(before.push_outbox.len(), 1);
    assert_eq!(before.delegations.len(), 1);

    let report = ctrl
        .erase_caller(alice, "dpo", "")
        .await
        .expect("erase_caller");
    assert_eq!(report.tasks.partitions, 1);
    assert_eq!(report.push_configs.partitions, 1);
    assert_eq!(report.outbox_rows, 1);
    assert_eq!(report.delegation_rows, 1);
    assert_eq!(report.lease_rows, 2);
    assert_eq!(report.claim_and_steering_rows, 1);

    let after = ctrl.export_caller(alice).await.expect("export after");
    assert_eq!(after.tasks.len(), 0);
    assert_eq!(after.push_configs.len(), 0);
    assert_eq!(after.push_outbox.len(), 0);
    assert_eq!(after.delegations.len(), 0);
    assert_eq!(
        ctrl.export_caller("bearer:bob")
            .await
            .expect("bob")
            .tasks
            .len(),
        1
    );
    verify_pg_outbox_dlq(url, alice).await;
}

/// AUD-P0-06: End-to-end PostgreSQL GDPR Art. 15/17/20 `CallerDataController`,
/// `a2a_caller_partitions` catalog, and `PostgresPushOutbox` dead-letter APIs.
#[cfg(feature = "encryption")]
#[tokio::test]
#[ignore = "requires a live PostgreSQL server (set A2A_TEST_POSTGRES_URL)"]
async fn postgres_caller_data_controller_export_erase_and_outbox_dlq() {
    let admin_url = std::env::var("A2A_TEST_POSTGRES_URL")
        .expect("A2A_TEST_POSTGRES_URL must point at a live PostgreSQL server");
    let (base, _) = admin_url.rsplit_once('/').expect("a database path");
    let name = format!("a2a_test_gdpr_{}", uuid::Uuid::new_v4().simple());
    let admin = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&admin_url)
        .await
        .expect("admin");
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
        .execute(&admin)
        .await
        .expect("create");
    let url = format!("{base}/{name}");
    run_pg_caller_controller_test(&url).await;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"
    )))
    .execute(&admin)
    .await
    .expect("drop");
}
