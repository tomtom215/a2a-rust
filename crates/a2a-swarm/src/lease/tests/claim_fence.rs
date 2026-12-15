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
use a2a_protocol_server::store::TurnClaimStore;
use a2a_protocol_server::store::claim::ClaimLost;
use a2a_protocol_server::store::tenant::TenantContext;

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
    let tasks = a2a_protocol_server::store::SqliteTaskStore::new(&url)
        .await
        .unwrap();
    let claims = a2a_protocol_server::store::TaskRepository::turn_claims(&tasks).expect("claims");
    let leases = crate::SqliteLeaseStore::new(&url).await.unwrap();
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
    let leases = crate::SqliteLeaseStore::new("sqlite::memory:")
        .await
        .unwrap();
    assert!(
        grant_as(&leases, "a-token", "t", 1_000)
            .await
            .unwrap()
            .is_some()
    );
}

/// X4-32: a lease store whose database keeps claims, but not the claims the
/// turn holds (a task store of its own beside it), names that database's
/// identity, not the claims' (which `build` refuses under the production
/// profiles). Used anyway, it cannot tell the token from a lost one: every
/// grant under a claim is refused as lost and nothing is stored. It fails
/// closed, never unfenced.
async fn claims_elsewhere_refuse(claims: Arc<dyn TurnClaimStore>, leases: &dyn LeaseStore) {
    let (theirs, ours) = (claims.authority(), leases.claim_authority());
    assert!(
        theirs.is_some() && ours.is_some() && theirs != ours,
        "{theirs:?} {ours:?}"
    );
    let task = format!("t-{}", uuid::Uuid::new_v4());
    let token = uuid::Uuid::new_v4().to_string();
    assert!(
        claims
            .claim("", &task, "a", &token, Duration::from_secs(60))
            .await
            .unwrap()
    );
    let err = grant_as(leases, &token, &task, 60_000)
        .await
        .expect_err("a grant fenced by claims it cannot see was stored");
    assert!(ClaimLost::from_error(&err).is_some(), "{err:?}");
    assert_eq!(leases.deadline("", &task).await.unwrap(), None, "no lease");
}

#[tokio::test]
async fn sqlite_a_lease_store_beside_other_claims_refuses_every_grant() {
    let paths: Vec<_> = (0..2)
        .map(|_| std::env::temp_dir().join(format!("a2a-claim-fence-{}.db", uuid::Uuid::new_v4())))
        .collect();
    let urls: Vec<_> = paths
        .iter()
        .map(|p| format!("sqlite:{}?mode=rwc", p.display()))
        .collect();
    let tasks = a2a_protocol_server::store::SqliteTaskStore::new(&urls[0])
        .await
        .unwrap();
    let claims = a2a_protocol_server::store::TaskRepository::turn_claims(&tasks).expect("claims");
    let _other = a2a_protocol_server::store::SqliteTaskStore::new(&urls[1])
        .await
        .unwrap();
    let leases = crate::SqliteLeaseStore::new(&urls[1]).await.unwrap();
    claims_elsewhere_refuse(claims, &leases).await;
    for p in &paths {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", p.display()));
        }
    }
}

#[cfg(feature = "postgres")]
mod postgres {
    use super::*;

    /// A task store, its claims and a lease store over one fresh schema;
    /// the pool the lease store uses, and the schema to drop.
    async fn stores() -> (
        Arc<dyn TurnClaimStore>,
        crate::PostgresLeaseStore,
        sqlx::PgPool,
        String,
    ) {
        let (scoped, schema) = scratch_schema().await;
        let tasks = a2a_protocol_server::store::PostgresTaskStore::new(&scoped)
            .await
            .unwrap();
        let claims =
            a2a_protocol_server::store::TaskRepository::turn_claims(&tasks).expect("claims");
        let pool = sqlx::PgPool::connect(&scoped).await.unwrap();
        let leases = crate::PostgresLeaseStore::from_pool(pool.clone())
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

    /// A scratch schema on the test database, and a pool whose
    /// `search_path` is it.
    async fn scratch_schema() -> (String, String) {
        let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
        let schema = format!("a2a_claim_fence_{}", uuid::Uuid::new_v4().simple());
        let admin = sqlx::PgPool::connect(&url).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
            .execute(&admin)
            .await
            .unwrap();
        let sep = if url.contains('?') { '&' } else { '?' };
        (
            format!("{url}{sep}options=-c%20search_path%3D{schema}"),
            schema,
        )
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
    async fn postgres_a_lease_store_beside_other_claims_refuses_every_grant() {
        let (claims, _leases, pool, schema) = stores().await;
        let (other_url, other) = scratch_schema().await;
        let _tasks = a2a_protocol_server::store::PostgresTaskStore::new(&other_url)
            .await
            .unwrap();
        let other_pool = sqlx::PgPool::connect(&other_url).await.unwrap();
        let leases = crate::PostgresLeaseStore::from_pool(other_pool.clone())
            .await
            .unwrap();
        claims_elsewhere_refuse(claims, &leases).await;
        drop_schema(other_pool, &other).await;
        drop_schema(pool, &schema).await;
    }

    struct Idle;
    a2a_protocol_server::agent_executor!(Idle, |_ctx, _q| async { Ok(()) });

    /// X4-32 under `DurableProduction`: a lease store in a schema that keeps
    /// no claims is refused, and so is one in a schema set up apart with
    /// claims of its own (a claims table there shows nothing); one on the
    /// task store's schema builds.
    #[tokio::test]
    #[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
    async fn postgres_the_durable_profile_refuses_leases_where_the_claims_are_not() {
        let (task_url, tasks_schema) = scratch_schema().await;
        let (bare_url, bare_schema) = scratch_schema().await;
        let (apart_url, apart_schema) = scratch_schema().await;
        a2a_protocol_server::store::PostgresTaskStore::new(&apart_url)
            .await
            .unwrap();
        let builder = || async {
            a2a_protocol_server::RequestHandlerBuilder::new(Idle)
                .without_agent_card()
                .with_profile(a2a_protocol_server::profile::Profile::DurableProduction)
                .with_interceptor(
                    a2a_protocol_server::BearerTokenAuthInterceptor::with_labelled_tokens([(
                        "t", "alice",
                    )]),
                )
                .with_task_store(
                    a2a_protocol_server::store::PostgresTaskStore::new(&task_url)
                        .await
                        .unwrap(),
                )
        };
        let mut pools = Vec::new();
        for (url, reason) in [(&bare_url, "is `None`"), (&apart_url, "another database")] {
            let builder = builder().await;
            let pool = sqlx::PgPool::connect(url).await.unwrap();
            let leases = crate::PostgresLeaseStore::from_pool(pool.clone())
                .await
                .unwrap();
            match builder.with_lease_store(leases).build() {
                Err(a2a_protocol_server::error::ServerError::Config(why)) => {
                    assert!(why.contains("claim_authority()"), "{why}");
                    assert!(why.contains(reason), "{why}");
                }
                other => panic!("expected a refusal, got {:?}", other.map(|_| ())),
            }
            pools.push(pool);
        }
        let builder = builder().await;
        let here = sqlx::PgPool::connect(&task_url).await.unwrap();
        let leases = crate::PostgresLeaseStore::from_pool(here.clone())
            .await
            .unwrap();
        assert!(leases.claim_authority().is_some());
        builder
            .with_lease_store(leases)
            .build()
            .expect("a lease store on the task store's schema");
        let apart = pools.pop().expect("apart");
        drop_schema(apart, &apart_schema).await;
        drop_schema(pools.pop().expect("bare"), &bare_schema).await;
        drop_schema(here, &tasks_schema).await;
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
