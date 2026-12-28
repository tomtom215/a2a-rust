// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Parked leased-child expiration and renewal tests across `SqliteLeaseStore`
//! and `PostgresLeaseStore`.

#![cfg(any(feature = "sqlite", feature = "postgres"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use a2a_protocol_extensions::cancel_cause::{CancelCause, cause_of};
use a2a_protocol_extensions::lease::{LEASE_EXTENSION_URI, Lease};
use a2a_protocol_server::builder::RequestHandlerBuilder;
use a2a_protocol_server::handler::MIN_TURN_CLAIM_TTL;
use a2a_protocol_server::store::claim::InMemoryTurnClaims;
use a2a_protocol_server::store::{InMemoryTaskStore, LeaseStore};
use a2a_protocol_server::{EventEmitter, RequestHandler, SendMessageResult, agent_executor};
use a2a_protocol_types::message::Message;
use a2a_protocol_types::params::{MessageSendParams, TaskQueryParams};
use a2a_protocol_types::responses::SendMessageResponse;
use a2a_protocol_types::task::TaskState;

struct Asks;
agent_executor!(Asks, |ctx, queue| async {
    EventEmitter::new(ctx, queue)
        .status(TaskState::InputRequired)
        .await
});

const LEASE: Duration = MIN_TURN_CLAIM_TTL;

fn handler(leases: impl LeaseStore) -> Arc<RequestHandler> {
    Arc::new(
        RequestHandlerBuilder::new(Asks)
            .without_agent_card()
            .with_task_store_arc(Arc::new(InMemoryTaskStore::new()))
            .with_turn_claims(InMemoryTurnClaims::new())
            .with_turn_claim_timing(MIN_TURN_CLAIM_TTL, Duration::from_secs(1))
            .with_lease_store(leases)
            .build()
            .expect("handler"),
    )
}

async fn start(h: &RequestHandler, lease: Option<Duration>) -> String {
    let mut msg = Message::user_text(format!("m-{}", uuid::Uuid::new_v4()), "work");
    if let Some(ttl) = lease {
        Lease::new(ttl).attach(&mut msg);
    }
    let mut params = MessageSendParams::new(msg);
    params.configuration =
        serde_json::from_value(serde_json::json!({ "returnImmediately": true })).ok();
    match h.on_send_message(params, false, None).await.expect("send") {
        SendMessageResult::Response(SendMessageResponse::Task(t)) => t.id.0,
        other => panic!("unexpected result: {other:?}"),
    }
}

async fn read(h: &RequestHandler, id: &str, renew: bool) -> TaskState {
    let headers = renew
        .then(|| HashMap::from([("a2a-extensions".to_owned(), LEASE_EXTENSION_URI.to_owned())]));
    h.on_get_task(TaskQueryParams::new(id.to_owned()), headers.as_ref())
        .await
        .expect("get_task")
        .status
        .state
}

async fn reaches(h: &RequestHandler, id: &str, want: TaskState, within: Duration) {
    let deadline = Instant::now() + within;
    loop {
        if read(h, id, false).await == want {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "task {id} did not reach {want:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn a_parked_child_of_a_quiet_parent_ends(leases: impl LeaseStore) {
    let h = handler(leases);
    let id = start(&h, Some(LEASE)).await;
    reaches(&h, &id, TaskState::InputRequired, Duration::from_secs(5)).await;
    reaches(&h, &id, TaskState::Canceled, 3 * LEASE).await;
    let task = h
        .on_get_task(TaskQueryParams::new(id), None)
        .await
        .expect("get_task");
    assert_eq!(
        task.status.message.as_ref().and_then(cause_of),
        Some(CancelCause::LeaseLapsed)
    );
}

#[cfg(feature = "postgres")]
async fn a_parked_child_of_a_live_parent_stays(leases: impl LeaseStore) {
    let h = handler(leases);
    let id = start(&h, Some(LEASE)).await;
    reaches(&h, &id, TaskState::InputRequired, Duration::from_secs(5)).await;
    let began = Instant::now();
    while began.elapsed() < 3 * LEASE {
        assert_eq!(read(&h, &id, true).await, TaskState::InputRequired);
        tokio::time::sleep(LEASE / 3).await;
    }
    assert_eq!(read(&h, &id, false).await, TaskState::InputRequired);
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_a_parked_child_of_a_quiet_parent_ends() {
    let leases = a2a_swarm::SqliteLeaseStore::new("sqlite::memory:")
        .await
        .unwrap();
    a_parked_child_of_a_quiet_parent_ends(leases).await;
}

#[cfg(feature = "postgres")]
mod postgres {
    use super::*;
    use a2a_swarm::PostgresLeaseStore;

    async fn own_schema() -> (sqlx::PgPool, String) {
        let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
        let schema = format!("a2a_parked_{}", uuid::Uuid::new_v4().simple());
        let admin = sqlx::PgPool::connect(&url).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
            .execute(&admin)
            .await
            .unwrap();
        let sep = if url.contains('?') { '&' } else { '?' };
        let pool = sqlx::PgPool::connect(&format!("{url}{sep}options=-c%20search_path%3D{schema}"))
            .await
            .unwrap();
        (pool, schema)
    }

    async fn drop_schema(schema: &str) {
        let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
        let admin = sqlx::PgPool::connect(&url).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&admin)
            .await
            .unwrap();
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
    async fn postgres_a_parked_child_of_a_quiet_parent_ends() {
        let (pool, schema) = own_schema().await;
        let leases = PostgresLeaseStore::from_pool(pool.clone()).await.unwrap();
        a_parked_child_of_a_quiet_parent_ends(leases).await;
        pool.close().await;
        drop_schema(&schema).await;
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
    async fn postgres_a_parked_child_of_a_live_parent_stays() {
        let (pool, schema) = own_schema().await;
        let leases = PostgresLeaseStore::from_pool(pool.clone()).await.unwrap();
        a_parked_child_of_a_live_parent_stays(leases).await;
        pool.close().await;
        drop_schema(&schema).await;
    }
}
