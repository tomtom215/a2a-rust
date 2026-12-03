// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A lease grant made under a turn claim that was taken over is refused
//! (FUP-05): the send that granted it had read its task under its claim, but
//! that read is not ownership at the moment of the grant. A sender that
//! stalls between the two, past its claim's time to live, wakes after
//! another send took the claim over and granted its own lease. Until
//! 2026-12-03 its grant replaced that lease: a new generation and the stale
//! sender's deadline, so the newer owner's fenced release deleted nothing
//! and the stale turn's release deleted the lease the newer turn ran under.
//! The SQL stores now refuse it in the grant's own statement, by the claim
//! token the turn's writes carry (`claim::current_fence`), when the claims
//! table is in the lease store's database.

use std::sync::Arc;
use std::time::Duration;

use super::super::{LeaseStore, now_unix_ms};
use crate::store::TurnClaimStore;
use crate::store::claim::ClaimLost;
use crate::store::tenant::TenantContext;

/// The claim taken by the stale sender, then taken over by the newer one.
const TTL: Duration = Duration::from_millis(300);

async fn grant_as(
    leases: &dyn LeaseStore,
    token: &str,
    task: &str,
    ttl_ms: i64,
) -> a2a_protocol_types::error::A2aResult<Option<u64>> {
    let deadline = now_unix_ms() + ttl_ms;
    TenantContext::scope_partition("", token, leases.grant_fenced("", task, ttl_ms, deadline)).await
}

pub(super) async fn contract(claims: Arc<dyn TurnClaimStore>, leases: &dyn LeaseStore) {
    let task = format!("t-{}", uuid::Uuid::new_v4());
    let (stale, newer) = (
        uuid::Uuid::new_v4().to_string(),
        uuid::Uuid::new_v4().to_string(),
    );
    assert!(claims.claim("", &task, "a", &stale, TTL).await.unwrap());
    tokio::time::sleep(TTL * 2).await;
    assert!(
        claims
            .claim("", &task, "b", &newer, Duration::from_secs(60))
            .await
            .unwrap(),
        "the claim taken over"
    );
    let granted = grant_as(leases, &newer, &task, 60_000)
        .await
        .unwrap()
        .expect("a generation");
    let deadline = leases.deadline("", &task).await.unwrap();

    let refused = grant_as(leases, &stale, &task, 1_000).await;
    let err = refused.expect_err("the stale sender's grant was stored");
    assert!(
        ClaimLost::from_error(&err).is_some(),
        "refused as a lost claim: {err:?}"
    );
    assert_eq!(
        leases.deadline("", &task).await.unwrap(),
        deadline,
        "the newer grant's deadline"
    );
    assert!(
        leases.release_fenced("", &task, granted).await.unwrap(),
        "the newer grant is still the row"
    );

    // Outside a turn, and under the claim that holds, a grant is made.
    assert!(
        grant_as(leases, &newer, &task, 60_000)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        leases
            .grant_fenced("", &task, 1_000, now_unix_ms() + 1_000)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn sqlite_a_grant_under_a_claim_taken_over_is_refused() {
    let path = std::env::temp_dir().join(format!("a2a-claim-fence-{}.db", uuid::Uuid::new_v4()));
    let url = format!("sqlite:{}?mode=rwc", path.display());
    let tasks = crate::store::SqliteTaskStore::new(&url).await.unwrap();
    let claims = crate::store::TaskStore::turn_claims(&tasks).expect("claims");
    let leases = crate::store::SqliteLeaseStore::new(&url).await.unwrap();
    contract(claims, &leases).await;
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

/// A lease store whose database holds no claims (its own file, beside
/// claims kept elsewhere) grants under a fence as before: it has nothing to
/// check the token against.
#[tokio::test]
async fn sqlite_a_lease_store_without_the_claims_grants_under_a_fence() {
    let leases = crate::store::SqliteLeaseStore::new("sqlite::memory:")
        .await
        .unwrap();
    assert!(
        grant_as(&leases, "a-token", "t", 1_000)
            .await
            .unwrap()
            .is_some()
    );
}

#[cfg(feature = "postgres")]
mod postgres {
    use super::*;

    /// A task store, its claims and a lease store over one fresh schema;
    /// the pool the lease store uses, and the schema to drop.
    async fn stores() -> (
        Arc<dyn TurnClaimStore>,
        crate::store::PostgresLeaseStore,
        sqlx::PgPool,
        String,
    ) {
        let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
        let schema = format!("a2a_claim_fence_{}", uuid::Uuid::new_v4().simple());
        let admin = sqlx::PgPool::connect(&url).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
            .execute(&admin)
            .await
            .unwrap();
        let sep = if url.contains('?') { '&' } else { '?' };
        let scoped = format!("{url}{sep}options=-c%20search_path%3D{schema}");
        let tasks = crate::store::PostgresTaskStore::new(&scoped).await.unwrap();
        let claims = crate::store::TaskStore::turn_claims(&tasks).expect("claims");
        let pool = sqlx::PgPool::connect(&scoped).await.unwrap();
        let leases = crate::store::PostgresLeaseStore::from_pool(pool.clone())
            .await
            .unwrap();
        (claims, leases, pool, schema)
    }

    async fn drop_schema(pool: sqlx::PgPool, schema: &str) {
        pool.close().await;
        let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
        let admin = sqlx::PgPool::connect(&url).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&admin)
            .await
            .unwrap();
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
    async fn postgres_a_grant_under_a_claim_taken_over_is_refused() {
        let (claims, leases, pool, schema) = stores().await;
        contract(claims, &leases).await;
        drop_schema(pool, &schema).await;
    }

    /// The takeover and the stale grant at once: the takeover's `UPDATE` of
    /// the claim row is open, not committed, when the stale sender's grant
    /// starts. The grant waits for it (it locks the claim row `FOR SHARE`),
    /// and once the takeover commits it reads the row again and finds it no
    /// longer its own. Reading the claim without the lock, the grant saw the
    /// committed row, its own token, and was stored.
    #[tokio::test]
    #[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
    async fn postgres_a_grant_racing_a_takeover_is_refused() {
        let (claims, leases, pool, schema) = stores().await;
        let leases = Arc::new(leases);
        let task = format!("t-{}", uuid::Uuid::new_v4());
        let (stale, newer) = (
            uuid::Uuid::new_v4().to_string(),
            uuid::Uuid::new_v4().to_string(),
        );
        assert!(
            claims
                .claim("", &task, "a", &stale, Duration::from_secs(60))
                .await
                .unwrap()
        );
        let mut takeover = pool.begin().await.unwrap();
        let takeover_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *takeover)
            .await
            .unwrap();
        sqlx::query("UPDATE a2a_task_claims SET token = $1, owner = 'b' WHERE token = $2")
            .bind(&newer)
            .bind(&stale)
            .execute(&mut *takeover)
            .await
            .unwrap();
        let granting = tokio::spawn({
            let (leases, task, stale) = (Arc::clone(&leases), task.clone(), stale.clone());
            async move { grant_as(&*leases, &stale, &task, 60_000).await }
        });
        // Until the database reports a backend blocked by the takeover's
        // transaction, which only the grant can be; a grant that does not
        // wait finishes instead.
        let waiting: i64 = loop {
            let waiting = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid))",
            )
            .bind(takeover_pid)
            .fetch_one(&pool)
            .await
            .unwrap();
            if waiting > 0 || granting.is_finished() {
                break waiting;
            }
            tokio::task::yield_now().await;
        };
        assert_eq!(waiting, 1, "the grant did not wait for the takeover");
        takeover.commit().await.unwrap();
        let refused = granting.await.unwrap();
        let err = refused.expect_err("the stale sender's grant was stored");
        assert!(ClaimLost::from_error(&err).is_some(), "{err:?}");
        assert_eq!(leases.deadline("", &task).await.unwrap(), None, "no lease");
        drop_schema(pool, &schema).await;
    }
}
