// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Live PostgreSQL proofs for `F-011`:
//! 1. Amortized `O(R)` replica-heartbeat renewal produces ZERO MVCC updates
//!    (unchanged `ctid` on every row in `a2a_task_claims`) in steady state,
//!    while preserving takeover protection, cancel delivery, and orphan demotion.
//! 2. Parallel `FOR UPDATE OF t SKIP LOCKED` batch reaping recovers 1,000
//!    abandoned tasks across 4 concurrent replicas with zero double-reaps.

#![cfg(feature = "postgres")]

use std::collections::HashSet;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};

use crate::store::{ClaimedAbandoned, Handed, PostgresTaskStore, TaskRepository, TurnClaimStore};

const HEARTBEAT_TASK_COUNT: usize = 200;
const REAP_TASK_COUNT: i64 = 1_000;

async fn fresh_schema(url: &str, prefix: &str) -> (PgPool, PgPool, String) {
    let schema = format!("{prefix}_{}", uuid::Uuid::new_v4().simple());
    let admin = PgPool::connect(url).await.expect("admin pool");
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .expect("create schema");
    let opts = PgConnectOptions::from_str(url)
        .expect("url")
        .options([("search_path", schema.as_str())]);
    let pool = PgPoolOptions::new()
        .max_connections(16)
        .connect_with(opts)
        .await
        .expect("schema pool");
    (admin, pool, schema)
}

async fn drop_schema(admin: &PgPool, pool: PgPool, schema: &str) {
    pool.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(admin)
        .await
        .expect("drop schema");
    admin.close().await;
}

async fn claim_ctids(pool: &PgPool, owner: &str) -> Vec<(String, String)> {
    sqlx::query_as("SELECT token, ctid::text FROM a2a_task_claims WHERE owner = $1 ORDER BY token")
        .bind(owner)
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn seed_heartbeat_claims(claims: &dyn TurnClaimStore, n: usize) -> Vec<String> {
    let mut tokens = Vec::with_capacity(n);
    for i in 0..n {
        let task_id = format!("hb-task-{i}");
        let tok = format!("tok-{i}");
        assert!(
            claims
                .claim("", &task_id, "replica-1", &tok, Duration::from_secs(60))
                .await
                .unwrap()
        );
        tokens.push(tok);
    }
    tokens
}

async fn verify_heartbeat_protection(pool: &PgPool, claims: &dyn TurnClaimStore) {
    // Even if a claim row's initial `expires_at` is in the past, the live
    // replica heartbeat keeps it protected against takeover and eligible for cancel.
    sqlx::query(
        "UPDATE a2a_task_claims SET expires_at = now() - interval '10 seconds'
          WHERE task_id = 'hb-task-0'",
    )
    .execute(pool)
    .await
    .unwrap();
    assert!(
        !claims
            .claim(
                "",
                "hb-task-0",
                "replica-2",
                "steal-0",
                Duration::from_secs(60)
            )
            .await
            .unwrap(),
        "live heartbeat must block takeover"
    );
    assert!(
        claims.request_cancel("", "hb-task-0").await.unwrap(),
        "live heartbeat must accept cancel request"
    );
}

async fn verify_demotion_and_expiry(
    pool: &PgPool,
    claims: &dyn TurnClaimStore,
    tokens: &mut Vec<String>,
) {
    // Dropping the last token demotes ONLY that token (`keep_for_repair`).
    let dropped = tokens.pop().unwrap();
    let held = claims
        .renew("replica-1", tokens, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(held.len(), tokens.len());
    assert!(
        held.iter()
            .any(|h| h.token == "tok-0" && h.cancel_requested)
    );
    let dropped_managed: bool =
        sqlx::query_scalar("SELECT heartbeat_managed FROM a2a_task_claims WHERE token = $1")
            .bind(&dropped)
            .fetch_one(pool)
            .await
            .unwrap();
    assert!(
        !dropped_managed,
        "dropped token must be demoted off the replica heartbeat"
    );

    // Once replica-1's heartbeat expires, replica-2 takes over immediately —
    // including hb-task-1 whose initial claim row expires_at is still 60s ahead.
    sqlx::query(
        "UPDATE a2a_replica_heartbeats SET expires_at = now() - interval '1 second'
          WHERE owner = 'replica-1'",
    )
    .execute(pool)
    .await
    .unwrap();
    for (task_id, tok) in [("hb-task-0", "takeover-0"), ("hb-task-1", "takeover-1")] {
        assert!(
            claims
                .claim("", task_id, "replica-2", tok, Duration::from_secs(60))
                .await
                .unwrap(),
            "expired heartbeat must allow immediate takeover of {task_id}"
        );
    }
}

/// Steady-state renewal updates 1 row in `a2a_replica_heartbeats` and 0 rows
/// in `a2a_task_claims` (verified via exact PostgreSQL tuple `ctid` stability),
/// while demoting dropped tokens (`keep_for_repair`) and blocking takeovers
/// until the replica's heartbeat expires (`F-011`).
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn steady_state_replica_heartbeat_renewal_creates_zero_claim_row_updates() {
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let (admin, pool, schema) = fresh_schema(&url, "hb_mvcc").await;
    let store = PostgresTaskStore::from_pool(pool.clone())
        .await
        .expect("store");
    let claims = store.turn_claims().expect("claims");
    let mut tokens = seed_heartbeat_claims(&*claims, HEARTBEAT_TASK_COUNT).await;

    // First renew promotes all rows once and writes 1 heartbeat row.
    let first = claims
        .renew("replica-1", &tokens, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(first.len(), HEARTBEAT_TASK_COUNT);
    let hb_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM a2a_replica_heartbeats")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(hb_rows, 1, "exactly one heartbeat row for the replica");

    let before_ctids = claim_ctids(&pool, "replica-1").await;
    assert_eq!(before_ctids.len(), HEARTBEAT_TASK_COUNT);
    for _ in 0..5 {
        let held = claims
            .renew("replica-1", &tokens, Duration::from_secs(60))
            .await
            .unwrap();
        assert_eq!(held.len(), HEARTBEAT_TASK_COUNT);
    }
    let after_ctids = claim_ctids(&pool, "replica-1").await;
    assert_eq!(
        before_ctids, after_ctids,
        "steady-state renewals must produce 0 MVCC row rewrites on a2a_task_claims"
    );

    verify_heartbeat_protection(&pool, &*claims).await;
    verify_demotion_and_expiry(&pool, &*claims, &mut tokens).await;
    drop_schema(&admin, pool, &schema).await;
}

async fn seed_killed_replica_tasks(pool: &PgPool, total: i64) {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL a2a.claims = 'on'")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO tenant_tasks (tenant_id, id, context_id, state, data, updated_at)
         SELECT '', 'dead-' || g, 'ctx-' || g, 'TASK_STATE_WORKING',
                jsonb_build_object('id', 'dead-' || g, 'contextId', 'ctx-' || g,
                                   'status', jsonb_build_object('state', 'TASK_STATE_WORKING')),
                now() - interval '2 minutes' - g * interval '1 millisecond'
           FROM generate_series(1, $1) g",
    )
    .bind(total)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO a2a_replica_heartbeats (owner, expires_at)
         VALUES ('killed-replica', now() - interval '30 seconds')",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO a2a_task_claims
             (scope, task_id, owner, token, cancel_requested, expires_at, heartbeat_managed)
         SELECT '', 'dead-' || g, 'killed-replica', 'dead-tok-' || g, FALSE,
                now() - interval '30 seconds', TRUE
           FROM generate_series(1, $1) g",
    )
    .bind(total)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

async fn drain_reaper_worker(
    claims: Arc<dyn TurnClaimStore>,
    owner: String,
) -> Vec<ClaimedAbandoned> {
    let mut claimed = Vec::new();
    loop {
        let batch = claims
            .take_abandoned_batch(
                &owner,
                Duration::from_secs(60),
                Duration::from_secs(15),
                Duration::from_secs(600),
                &[],
                256,
            )
            .await
            .expect("take_abandoned_batch");
        if batch.is_empty() {
            break;
        }
        claimed.extend(batch);
    }
    claimed
}

/// Four concurrent surviving replicas drain 1,000 abandoned tasks from a
/// killed replica using `FOR UPDATE OF t SKIP LOCKED` in parallel with zero
/// double-claims and zero lost tasks (`F-011`).
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn parallel_skip_locked_reaper_recovers_1000_killed_replica_tasks_with_zero_double_reaps() {
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let (admin, pool, schema) = fresh_schema(&url, "reap_1k").await;
    let store = PostgresTaskStore::from_pool(pool.clone())
        .await
        .expect("store");
    let claims: Arc<dyn TurnClaimStore> = store.turn_claims().expect("claims");

    seed_killed_replica_tasks(&pool, REAP_TASK_COUNT).await;
    let handed_off: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM tenant_tasks WHERE hand_off_until IS NOT NULL")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(handed_off, 0);

    let started = Instant::now();
    let per_worker = futures_util::future::join_all(
        (0..4).map(|idx| drain_reaper_worker(Arc::clone(&claims), format!("survivor-{idx}"))),
    )
    .await;
    let elapsed = started.elapsed();

    let expected = usize::try_from(REAP_TASK_COUNT).unwrap();
    let total_claimed: usize = per_worker.iter().map(Vec::len).sum();
    let unique_tasks: HashSet<String> = per_worker
        .iter()
        .flatten()
        .map(|c| c.task_id.clone())
        .collect();
    let unique_tokens: HashSet<String> = per_worker
        .iter()
        .flatten()
        .map(|c| c.token.clone())
        .collect();

    assert_eq!(total_claimed, expected);
    assert_eq!(
        unique_tasks.len(),
        expected,
        "every abandoned task claimed exactly once (0 double-reaps)"
    );
    assert_eq!(
        unique_tokens.len(),
        expected,
        "every claim carries a globally unique fencing token"
    );
    assert!(
        elapsed < Duration::from_secs(10),
        "1,000-task parallel SKIP LOCKED reap took too long: {elapsed:?}"
    );
    eprintln!(
        "F-011 proof: 4 parallel replicas atomically claimed {total_claimed} killed-replica tasks \
         with 0 double-reaps in {elapsed:?}"
    );

    drop_schema(&admin, pool, &schema).await;
}

const EPQ_TTL: Duration = Duration::from_secs(60);
const EPQ_SPECS: [(&str, &str); 4] = [
    ("epq-claim", "epq-tok-claim"),
    ("epq-cancel", "epq-tok-cancel"),
    ("epq-legacy", "epq-tok-legacy"),
    ("epq-steer", "epq-tok-steer"),
];

async fn seed_epq_claims(
    pool: &PgPool,
    store: &PostgresTaskStore,
    claims: &dyn TurnClaimStore,
) -> Vec<String> {
    store
        .save(&Task::new(
            TaskId::new("epq-legacy"),
            ContextId::new("ctx"),
            TaskStatus::new(TaskState::Working),
        ))
        .await
        .unwrap();
    for (task_id, token) in EPQ_SPECS {
        assert!(
            claims
                .claim("", task_id, "replica-epq", token, EPQ_TTL)
                .await
                .unwrap()
        );
    }
    // Backdate `epq-steer` so pre-promotion readers see it expired, proving
    // `hand_steering` waits on `FOR SHARE` and `sweep` skips locked rows.
    sqlx::query(
        "UPDATE a2a_task_claims SET expires_at = now() - interval '10 seconds'
          WHERE task_id = 'epq-steer'",
    )
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        claims
            .hand_steering("", "epq-missing", "init", 1)
            .await
            .unwrap(),
        Handed::NoClaim
    );
    EPQ_SPECS.iter().map(|&(_, t)| t.to_owned()).collect()
}

async fn assert_epq_state(pool: &PgPool, legacy_err: &sqlx::Error) {
    assert!(
        matches!(
            legacy_err,
            sqlx::Error::Database(db) if db.code().as_deref() == Some("A2A01")
        ),
        "expected A2A01 legacy-write refusal, got {legacy_err}"
    );
    let (owner, managed): (String, bool) = sqlx::query_as(
        "SELECT owner, heartbeat_managed FROM a2a_task_claims WHERE task_id = 'epq-claim'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(owner, "replica-epq");
    assert!(managed);
    let cancel_flag: bool = sqlx::query_scalar(
        "SELECT cancel_requested FROM a2a_task_claims WHERE task_id = 'epq-cancel'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(cancel_flag);
    let steer_managed: bool = sqlx::query_scalar(
        "SELECT heartbeat_managed FROM a2a_task_claims WHERE task_id = 'epq-steer'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(steer_managed);
}

/// Deterministic proof against PostgreSQL `READ COMMITTED` `EvalPlanQual`
/// snapshot skew: while a first-time `RENEW_SQL` holds row locks on
/// `a2a_task_claims` and an uncommitted insert into `a2a_replica_heartbeats`,
/// concurrent `claim`, `request_cancel`, `hand_steering`, and legacy trigger
/// writes wait for the commit and read `a2a_replica_heartbeats` in a fresh
/// snapshot, while `sweep` skips the locked row.
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn concurrent_heartbeat_promotion_blocks_epq_takeover_cancel_miss_and_legacy_delete() {
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let (admin, pool, schema) = fresh_schema(&url, "hb_epq").await;
    let store = PostgresTaskStore::from_pool(pool.clone())
        .await
        .expect("store");
    let claims: Arc<dyn TurnClaimStore> = store.turn_claims().expect("claims");
    let tokens = seed_epq_claims(&pool, &store, &*claims).await;

    let mut tx = pool.begin().await.unwrap();
    let promoted: Vec<(String, bool)> =
        sqlx::query_as(crate::store::claim::postgres::reap::RENEW_SQL)
            .bind("replica-epq")
            .bind(60_000_i64)
            .bind(&tokens)
            .fetch_all(&mut *tx)
            .await
            .unwrap();
    assert_eq!(promoted.len(), EPQ_SPECS.len());
    assert_eq!(claims.sweep(Duration::ZERO).await.unwrap(), 0);

    let claims_for_claim = Arc::clone(&claims);
    let takeover = tokio::spawn(async move {
        claims_for_claim
            .claim("", "epq-claim", "thief", "steal-epq", EPQ_TTL)
            .await
            .unwrap()
    });
    let claims_for_cancel = Arc::clone(&claims);
    let cancel = tokio::spawn(async move {
        claims_for_cancel
            .request_cancel("", "epq-cancel")
            .await
            .unwrap()
    });
    let claims_for_steer = Arc::clone(&claims);
    let steer = tokio::spawn(async move {
        claims_for_steer
            .hand_steering("", "epq-steer", "steer-msg", 4)
            .await
            .unwrap()
    });
    let pool_for_legacy = pool.clone();
    let legacy = tokio::spawn(async move {
        sqlx::query(
            "UPDATE tenant_tasks SET state = 'TASK_STATE_WORKING' \
             WHERE tenant_id = '' AND id = 'epq-legacy'",
        )
        .execute(&pool_for_legacy)
        .await
        .expect_err("legacy unmarked write must be refused while live")
    });

    tokio::time::sleep(Duration::from_millis(80)).await;
    tx.commit().await.unwrap();

    assert!(!takeover.await.unwrap(), "must not steal promoted claim");
    assert!(cancel.await.unwrap(), "must see newly inserted heartbeat");
    assert_eq!(steer.await.unwrap(), Handed::Queued);
    assert_epq_state(&pool, &legacy.await.unwrap()).await;
    drop_schema(&admin, pool, &schema).await;
}
