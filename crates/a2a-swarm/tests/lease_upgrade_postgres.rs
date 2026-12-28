// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! An upgrade interrupted with a 0.16.0 replica still running, on
//! PostgreSQL (X2-27): the 0.16.0 replica grants a lease the way it does,
//! with no `key_version`, after the new replica was ready. The new replica
//! then turns unready, and a send asking for a lease that reaches it
//! directly is refused before any work, marked so; a send without a lease is
//! served. Once the row is drained the replica is ready and grants again.

#![cfg(feature = "postgres")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use a2a_protocol_extensions::lease::Lease;
use a2a_protocol_types::message::{Message, MessageId, MessageRole, Part};
use a2a_protocol_types::params::{ListTasksParams, MessageSendParams};
use a2a_protocol_types::responses::SendMessageResponse;

use a2a_protocol_server::auth::BearerTokenAuthInterceptor;
use a2a_protocol_server::builder::RequestHandlerBuilder;
use a2a_protocol_server::store::{PostgresTaskStore, TaskStore};
use a2a_protocol_server::{EventEmitter, RequestHandler, SendMessageResult, agent_executor};
use a2a_swarm::PostgresLeaseStore;

struct Parks;
agent_executor!(Parks, |ctx, queue| async {
    EventEmitter::new(ctx, queue)
        .status(a2a_protocol_types::task::TaskState::InputRequired)
        .await
});

fn alice() -> HashMap<String, String> {
    HashMap::from([("authorization".to_owned(), "Bearer t-alice".to_owned())])
}

fn send(leased: bool) -> MessageSendParams {
    let mut message = Message::new(
        MessageId::new(uuid::Uuid::new_v4().to_string()),
        MessageRole::User,
        vec![Part::text("work")],
    );
    if leased {
        Lease::new(Duration::from_secs(30)).attach(&mut message);
    }
    MessageSendParams::new(message)
}

/// How many tasks alice can see, and how many rows the lease table holds of
/// each key version (`None`: written by 0.16.0).
async fn counts(h: &RequestHandler, pool: &sqlx::PgPool) -> (usize, Vec<(Option<i16>, i64)>) {
    let tasks = h
        .on_list_tasks(ListTasksParams::default(), Some(&alice()))
        .await
        .unwrap()
        .tasks
        .len();
    let rows = sqlx::query_as(
        "SELECT key_version, count(*) FROM a2a_leases GROUP BY key_version ORDER BY key_version",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    (tasks, rows)
}

/// A PostgreSQL schema of its own: an admin pool, a pool whose `search_path`
/// is the schema, and its name.
async fn own_schema() -> (sqlx::PgPool, sqlx::PgPool, String) {
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let schema = format!("a2a_upgrade_{}", uuid::Uuid::new_v4().simple());
    let admin = sqlx::PgPool::connect(&url).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .unwrap();
    let sep = if url.contains('?') { '&' } else { '?' };
    let pool = sqlx::PgPool::connect(&format!("{url}{sep}options=-c%20search_path%3D{schema}"))
        .await
        .unwrap();
    (admin, pool, schema)
}

/// A caller-isolating handler over the PostgreSQL task and lease stores.
async fn handler(pool: &sqlx::PgPool) -> RequestHandler {
    let tasks: Arc<dyn TaskStore> =
        Arc::new(PostgresTaskStore::from_pool(pool.clone()).await.unwrap());
    RequestHandlerBuilder::new(Parks)
        .without_agent_card()
        .with_task_store_arc(tasks)
        .with_lease_store(PostgresLeaseStore::from_pool(pool.clone()).await.unwrap())
        .with_interceptor(BearerTokenAuthInterceptor::with_labelled_tokens([(
            "t-alice", "alice",
        )]))
        .isolate_tasks_by_caller()
        .build()
        .expect("handler")
}

#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn an_interrupted_upgrade_refuses_leased_sends_until_the_old_leases_are_drained() {
    let (admin, pool, schema) = own_schema().await;
    let h = handler(&pool).await;

    // Upgraded, nothing of 0.16.0 left: ready, and a leased send is granted
    // under the partition.
    assert_eq!(h.readiness().await, Ok(()));
    let sent = h.on_send_message(send(true), false, Some(&alice())).await;
    assert!(
        matches!(
            sent,
            Ok(SendMessageResult::Response(SendMessageResponse::Task(_)))
        ),
        "{sent:?}"
    );
    assert_eq!(counts(&h, &pool).await, (1, vec![(Some(2), 1)]));

    // A 0.16.0 replica still running grants a lease as it does: its insert
    // names the four columns it knows.
    sqlx::query(
        "INSERT INTO a2a_leases (tenant, task_id, ttl_ms, deadline_ms) VALUES ('', 'old', 60000, $1)",
    )
    .bind(a2a_protocol_server::store::lease::now_unix_ms() + 60_000)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(h.readiness().await, Err("pre_partition_leases"));

    // A leased send that reaches this replica directly is refused before any
    // work: no task, no lease row, and marked as not accepted.
    let refused = h
        .on_send_message(send(true), false, Some(&alice()))
        .await
        .expect_err("refused while 0.16.0 leases remain");
    let error = refused.to_a2a_error();
    assert!(
        a2a_protocol_extensions::acceptance::is_not_accepted(&error),
        "{error:?}"
    );
    assert!(error.message.contains("drained"), "{error:?}");
    assert_eq!(
        counts(&h, &pool).await,
        (1, vec![(Some(2), 1), (None, 1)]),
        "nothing stored for the refused send"
    );
    // A send that asks for no lease is not the drain's business.
    assert!(
        h.on_send_message(send(false), false, Some(&alice()))
            .await
            .is_ok()
    );

    // The 0.16.0 replica's parent stops renewing and releases its lease (it
    // deletes the row): drained, ready, granting again.
    sqlx::query("DELETE FROM a2a_leases WHERE key_version IS NULL")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(h.readiness().await, Ok(()));
    assert!(
        h.on_send_message(send(true), false, Some(&alice()))
            .await
            .is_ok()
    );
    assert_eq!(counts(&h, &pool).await, (3, vec![(Some(2), 2)]));

    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&admin)
        .await
        .unwrap();
}
