// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! `TurnClaimStore::release_unless_ended` (ENG07-D7) on every SQL store: a
//! claim behind a task stored ended is kept, one behind a task still running
//! is released, and the race with the turn's own terminal write is decided
//! by the store in both orders, run one after the other, not by timing.

#![cfg(any(feature = "sqlite", feature = "postgres"))]

use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};

use super::super::{ClaimLost, ClaimRelease};
use super::TTL;
#[cfg(feature = "postgres")]
use crate::store::TaskRepository;
use crate::store::TaskStore;
use crate::store::tenant::TenantContext;

fn task(id: &str, state: TaskState) -> Task {
    Task::new(TaskId::new(id), ContextId::new("c"), TaskStatus::new(state))
}

fn ending(id: &str) -> StreamResponse {
    StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
        TaskId::new(id),
        ContextId::new("c"),
        TaskStatus::new(TaskState::Completed),
    ))
}

/// Whether another owner can take `id`'s claim now (and gives it back).
async fn free(store: &dyn TaskStore, id: &str) -> bool {
    let claims = store.turn_claims().unwrap();
    let probe = uuid::Uuid::new_v4().to_string();
    let taken = claims.claim("", id, "probe", &probe, TTL).await.unwrap();
    if taken {
        claims.release(&probe).await.unwrap();
    }
    taken
}

/// A task of `id` saved `working`, and a claim on it for `token`.
async fn claimed(store: &dyn TaskStore, id: &str, token: &str) {
    store.save(&task(id, TaskState::Working)).await.unwrap();
    let claims = store.turn_claims().expect("a SQL store has claims");
    assert!(claims.claim("", id, "me", token, TTL).await.unwrap());
}

/// A task still running: released.
async fn released_when_running(store: &dyn TaskStore, run: &str) {
    let (id, token) = (format!("running-{run}"), format!("tok-running-{run}"));
    claimed(store, &id, &token).await;
    let claims = store.turn_claims().unwrap();
    assert_eq!(
        claims.release_unless_ended(&token).await.unwrap(),
        ClaimRelease::Released
    );
    assert!(free(store, &id).await);
}

/// The turn stored its ending first: the claim is kept, and the turn can
/// still append the ending under it.
async fn kept_when_ended(store: &dyn TaskStore, run: &str) {
    let (id, token) = (format!("ended-{run}"), format!("tok-ended-{run}"));
    claimed(store, &id, &token).await;
    let claims = store.turn_claims().unwrap();
    TenantContext::scope_request("", async {
        assert!(TenantContext::set_fence(&token));
        store.save(&task(&id, TaskState::Completed)).await.unwrap();
        assert_eq!(
            claims.release_unless_ended(&token).await.unwrap(),
            ClaimRelease::KeptEnded
        );
        store
            .event_log()
            .expect("event log")
            .append_event(&TaskId::new(id.as_str()), 1, &ending(&id))
            .await
            .expect("the ending is appended under the kept claim");
    })
    .await;
    assert!(!free(store, &id).await, "kept for the reaper");
    claims.release(&token).await.unwrap();
}

/// The release first: the turn's terminal write after it is refused, and
/// the task is not left ended without a claim.
async fn refused_after_release(store: &dyn TaskStore, run: &str) {
    let (id, token) = (format!("raced-{run}"), format!("tok-raced-{run}"));
    claimed(store, &id, &token).await;
    let claims = store.turn_claims().unwrap();
    assert_eq!(
        claims.release_unless_ended(&token).await.unwrap(),
        ClaimRelease::Released
    );
    TenantContext::scope_request("", async {
        assert!(TenantContext::set_fence(&token));
        let err = store
            .save(&task(&id, TaskState::Completed))
            .await
            .expect_err("fenced out after the release");
        assert!(ClaimLost::from_error(&err).is_some(), "{err}");
    })
    .await;
    assert_eq!(
        store
            .get(&TaskId::new(id.as_str()))
            .await
            .unwrap()
            .unwrap()
            .status
            .state,
        TaskState::Working
    );
}

pub(super) async fn contract(store: &dyn TaskStore) {
    let run = uuid::Uuid::new_v4().simple().to_string();
    released_when_running(store, &run).await;
    kept_when_ended(store, &run).await;
    refused_after_release(store, &run).await;
    // A token that holds nothing: nothing to release.
    assert_eq!(
        store
            .turn_claims()
            .unwrap()
            .release_unless_ended("no-such-token")
            .await
            .unwrap(),
        ClaimRelease::Released
    );
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_releases_unless_ended() {
    let store = crate::store::SqliteTaskStore::new("sqlite::memory:")
        .await
        .unwrap();
    contract(&store).await;
    let tenant = crate::store::SqliteTaskStore::new("sqlite::memory:")
        .await
        .unwrap();
    contract(&tenant).await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_releases_unless_ended() {
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    contract(&crate::store::PostgresTaskStore::new(&url).await.unwrap()).await;
    contract(&crate::store::PostgresTaskStore::new(&url).await.unwrap()).await;
}

/// The interleaving on PostgreSQL, held open by hand: a turn's terminal
/// write has locked its claim (`FOR KEY SHARE`, as `fence_sql!` does) and
/// written the task, and has not committed. The release waits for it, then
/// reads the task ended and keeps the claim. Without the claim's lock it
/// would read the task's committed state, running, and release.
#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_release_waits_for_a_terminal_write_in_flight() {
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let store = crate::store::PostgresTaskStore::new(&url).await.unwrap();
    let claims = store.turn_claims().unwrap();
    let run = uuid::Uuid::new_v4().simple().to_string();
    let (id, token) = (format!("inflight-{run}"), format!("tok-inflight-{run}"));
    store.save(&task(&id, TaskState::Working)).await.unwrap();
    assert!(claims.claim("", &id, "me", &token, TTL).await.unwrap());

    let pool = sqlx::PgPool::connect(&url).await.unwrap();
    let mut write = pool.begin().await.unwrap();
    // The store's own fence, as a turn's write carries it: this release's
    // mark, and the claim locked `FOR KEY SHARE`.
    let done = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE tenant_tasks SET state = 'TASK_STATE_COMPLETED' \
         WHERE tenant_id = '' AND id = $1 AND {}",
        crate::store::claim::fence_sql!(postgres "$2::text", "$1")
    )))
    .bind(&id)
    .bind(&token)
    .execute(&mut *write)
    .await
    .unwrap();
    assert_eq!(
        done.rows_affected(),
        1,
        "the fenced write landed, uncommitted"
    );

    let releasing = tokio::spawn({
        let claims = std::sync::Arc::clone(&claims);
        let token = token.clone();
        async move { claims.release_unless_ended(&token).await.unwrap() }
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        !releasing.is_finished(),
        "the release waits for the write in flight"
    );
    write.commit().await.unwrap();
    assert_eq!(releasing.await.unwrap(), ClaimRelease::KeptEnded);
    claims.release(&token).await.unwrap();
}
