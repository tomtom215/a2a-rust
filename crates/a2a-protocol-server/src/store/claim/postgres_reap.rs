// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Amortized replica-heartbeat DDL, indexed `hand_off_until` reaper queries,
//! and atomic `FOR UPDATE OF t SKIP LOCKED` batch claiming for PostgreSQL
//! (`F-011`).

#[path = "postgres_reap_ops.rs"]
mod ops;

pub(super) use ops::{
    request_cancel, sweep_claims, take_abandoned_batch, take_abandoned_batch_scoped,
};

/// Replica heartbeat table: one row per live replica, updated once per renewal
/// interval (`O(R)` writes/sec instead of `O(N)` per-task claim writes).
pub const CREATE_HEARTBEATS_TABLE_SQL: &str = "CREATE TABLE IF NOT EXISTS a2a_replica_heartbeats (
    owner TEXT PRIMARY KEY,
    expires_at TIMESTAMPTZ NOT NULL
)";

/// Adds `heartbeat_managed` to `a2a_task_claims` without taking an `ACCESS
/// EXCLUSIVE` lock or requiring owner privilege when already present.
pub const ADD_HEARTBEAT_MANAGED_SQL: &str = "DO $$ BEGIN \
    IF NOT EXISTS (SELECT 1 FROM information_schema.columns \
        WHERE table_schema = current_schema() AND table_name = 'a2a_task_claims' \
          AND column_name = 'heartbeat_managed') \
    THEN ALTER TABLE a2a_task_claims ADD COLUMN heartbeat_managed BOOLEAN NOT NULL DEFAULT FALSE; \
    END IF; END $$";

/// Supports expired-claim sweeps and ended-unreleased ordering.
pub const CREATE_EXPIRES_INDEX_SQL: &str =
    "CREATE INDEX IF NOT EXISTS idx_a2a_task_claims_expires ON a2a_task_claims(expires_at)";

/// Generated stored column indexing `hand-off` markers on `tasks` so the
/// reaper never reads or decompresses `TOASTed` `tasks.data` JSONB (`F-011`).
pub const ADD_HAND_OFF_PLAIN_SQL: &str = "DO $$ BEGIN \
    IF NOT EXISTS (SELECT 1 FROM information_schema.columns \
        WHERE table_schema = current_schema() AND table_name = 'tasks' \
          AND column_name = 'hand_off_until') \
    THEN ALTER TABLE tasks ADD COLUMN hand_off_until TIMESTAMPTZ GENERATED ALWAYS AS ( \
        CASE WHEN data->'status'->'message'->'metadata'->'a2a-rust.com/hand-off' = 'true'::jsonb \
             THEN updated_at ELSE NULL END \
    ) STORED; END IF; END $$";

/// Partial index covering handed-off tasks in `tasks`.
pub const CREATE_HAND_OFF_PLAIN_INDEX_SQL: &str = "CREATE INDEX IF NOT EXISTS idx_tasks_hand_off \
    ON tasks(hand_off_until) WHERE hand_off_until IS NOT NULL";

/// Generated stored column indexing `hand-off` markers on `tenant_tasks`.
pub const ADD_HAND_OFF_TENANT_SQL: &str = "DO $$ BEGIN \
    IF NOT EXISTS (SELECT 1 FROM information_schema.columns \
        WHERE table_schema = current_schema() AND table_name = 'tenant_tasks' \
          AND column_name = 'hand_off_until') \
    THEN ALTER TABLE tenant_tasks ADD COLUMN hand_off_until TIMESTAMPTZ GENERATED ALWAYS AS ( \
        CASE WHEN data->'status'->'message'->'metadata'->'a2a-rust.com/hand-off' = 'true'::jsonb \
             THEN updated_at ELSE NULL END \
    ) STORED; END IF; END $$";

/// Partial index covering handed-off tasks in `tenant_tasks`.
pub const CREATE_HAND_OFF_TENANT_INDEX_SQL: &str = "CREATE INDEX IF NOT EXISTS idx_tenant_tasks_hand_off \
    ON tenant_tasks(hand_off_until) WHERE hand_off_until IS NOT NULL";

/// Single-script DDL for PostgreSQL migration 13 (`F-011`), including updated
/// `a2a_legacy_write_check` and `a2a_claim_turn` functions so databases
/// upgraded via `PgMigrationRunner` alone become heartbeat-aware.
pub const MIGRATION_13_SQL: &str = concat!(
    "CREATE TABLE IF NOT EXISTS a2a_replica_heartbeats (
        owner TEXT PRIMARY KEY,
        expires_at TIMESTAMPTZ NOT NULL
    );\n",
    "DO $$ BEGIN \
        IF NOT EXISTS (SELECT 1 FROM information_schema.columns \
            WHERE table_schema = current_schema() AND table_name = 'a2a_task_claims' \
              AND column_name = 'heartbeat_managed') \
        THEN ALTER TABLE a2a_task_claims ADD COLUMN heartbeat_managed BOOLEAN NOT NULL DEFAULT FALSE; \
        END IF; END $$;\n",
    "CREATE INDEX IF NOT EXISTS idx_a2a_task_claims_expires ON a2a_task_claims(expires_at);\n",
    "DO $$ BEGIN \
        IF NOT EXISTS (SELECT 1 FROM information_schema.columns \
            WHERE table_schema = current_schema() AND table_name = 'tasks' \
              AND column_name = 'hand_off_until') \
        THEN ALTER TABLE tasks ADD COLUMN hand_off_until TIMESTAMPTZ GENERATED ALWAYS AS ( \
            CASE WHEN data->'status'->'message'->'metadata'->'a2a-rust.com/hand-off' = 'true'::jsonb \
                 THEN updated_at ELSE NULL END \
        ) STORED; END IF; END $$;\n",
    "CREATE INDEX IF NOT EXISTS idx_tasks_hand_off \
        ON tasks(hand_off_until) WHERE hand_off_until IS NOT NULL;\n",
    crate::store::claim::upgrade::check_function!(),
    ";\n",
    crate::store::claim::upgrade::claim_function!(),
);

/// Shared heartbeat-aware liveness predicate for a claim alias `c`.
macro_rules! claim_is_live {
    () => {
        "(CASE WHEN c.heartbeat_managed THEN EXISTS ( \
            SELECT 1 FROM a2a_replica_heartbeats h \
             WHERE h.owner = c.owner AND h.expires_at > now()) \
          ELSE c.expires_at > now() END)"
    };
}

/// Tasks left `submitted` or `working` with no live claim (plain table),
/// filtering hand-offs via the indexed `hand_off_until` column (`F-011`).
pub(super) const ABANDONED_PLAIN_SQL: &str = concat!(
    "SELECT '' AS scope, t.id FROM tasks t
     WHERE t.state IN ('TASK_STATE_SUBMITTED', 'TASK_STATE_WORKING')
       AND t.updated_at < now() - $1 * interval '1 millisecond'
       AND NOT EXISTS (SELECT 1 FROM a2a_task_claims c
                       WHERE c.scope = '' AND c.task_id = t.id AND ",
    claim_is_live!(),
    ")
       AND (t.hand_off_until IS NULL OR t.hand_off_until <= now() - $3 * interval '1 millisecond')
     ORDER BY t.updated_at LIMIT $2"
);

/// Tasks left `submitted` or `working` with no live claim (tenant table),
/// preserving `idx_tenant_tasks_state` and reading zero JSONB (`F-011`).
pub const ABANDONED_TENANT_SQL: &str = concat!(
    "SELECT t.tenant_id, t.id FROM tenant_tasks t
     WHERE t.state IN ('TASK_STATE_SUBMITTED', 'TASK_STATE_WORKING')
       AND t.updated_at < now() - $1 * interval '1 millisecond'
       AND NOT EXISTS (SELECT 1 FROM a2a_task_claims c
                       WHERE c.scope = t.tenant_id AND c.task_id = t.id AND ",
    claim_is_live!(),
    ")
       AND (t.hand_off_until IS NULL OR t.hand_off_until <= now() - $3 * interval '1 millisecond')
     ORDER BY t.updated_at LIMIT $2"
);

/// Finished tasks whose claim is still present and whose effective expiry
/// (including `a2a_replica_heartbeats` when `heartbeat_managed`) is at least
/// `$1` ms in the past.
pub(super) const ENDED_UNRELEASED_PLAIN_SQL: &str = "SELECT c.scope, c.task_id
    FROM a2a_task_claims c
    JOIN tasks t ON c.scope = '' AND t.id = c.task_id
    LEFT JOIN a2a_replica_heartbeats h ON c.heartbeat_managed AND h.owner = c.owner
    WHERE t.state IN ('TASK_STATE_COMPLETED', 'TASK_STATE_FAILED',
                      'TASK_STATE_CANCELED', 'TASK_STATE_REJECTED')
      AND (CASE WHEN c.heartbeat_managed
                THEN COALESCE(h.expires_at, '-infinity'::timestamptz)
                ELSE c.expires_at END) < now() - $1 * interval '1 millisecond'
    ORDER BY (CASE WHEN c.heartbeat_managed
                   THEN COALESCE(h.expires_at, '-infinity'::timestamptz)
                   ELSE c.expires_at END)
    LIMIT $2";

pub(super) const ENDED_UNRELEASED_TENANT_SQL: &str = "SELECT c.scope, c.task_id
    FROM a2a_task_claims c
    JOIN tenant_tasks t ON t.tenant_id = c.scope AND t.id = c.task_id
    LEFT JOIN a2a_replica_heartbeats h ON c.heartbeat_managed AND h.owner = c.owner
    WHERE t.state IN ('TASK_STATE_COMPLETED', 'TASK_STATE_FAILED',
                      'TASK_STATE_CANCELED', 'TASK_STATE_REJECTED')
      AND (CASE WHEN c.heartbeat_managed
                THEN COALESCE(h.expires_at, '-infinity'::timestamptz)
                ELSE c.expires_at END) < now() - $1 * interval '1 millisecond'
    ORDER BY (CASE WHEN c.heartbeat_managed
                   THEN COALESCE(h.expires_at, '-infinity'::timestamptz)
                   ELSE c.expires_at END)
    LIMIT $2";

/// Single-CTE `FOR UPDATE OF t SKIP LOCKED` candidate lock + fast-path insert
/// for plain `tasks`. Existing claim rows return `token = NULL` and are locked
/// `FOR UPDATE OF c SKIP LOCKED` before checking `a2a_replica_heartbeats` in a
/// fresh snapshot so concurrent `RENEW_SQL` promotions never trigger
/// `EvalPlanQual` skew or deadlock against fenced writes.
const TAKE_ABANDONED_PLAIN_SQL: &str = concat!(
    "WITH candidates AS (
         SELECT '' AS scope, t.id AS task_id
           FROM tasks t
          WHERE t.state IN ('TASK_STATE_SUBMITTED', 'TASK_STATE_WORKING')
            AND t.updated_at < now() - $1 * interval '1 millisecond'
            AND NOT EXISTS (SELECT 1 FROM unnest($6::text[]) AS ex(id) WHERE ex.id = t.id)
            AND NOT EXISTS (
                SELECT 1 FROM a2a_task_claims c
                 WHERE c.scope = '' AND c.task_id = t.id AND ",
    claim_is_live!(),
    "       )
            AND NOT EXISTS (
                SELECT 1 FROM a2a_task_claims lc
                 WHERE lc.scope = 'a2a.legacy' AND lc.task_id = t.id AND lc.expires_at >= now()
            )
            AND (t.hand_off_until IS NULL OR t.hand_off_until <= now() - $3 * interval '1 millisecond')
          ORDER BY t.updated_at
          LIMIT $2
          FOR UPDATE OF t SKIP LOCKED
     ),
     inserted AS (
         INSERT INTO a2a_task_claims
             (scope, task_id, owner, token, cancel_requested, expires_at, heartbeat_managed)
         SELECT c.scope, c.task_id, $4, $7 || ':' || (row_number() OVER ())::text, FALSE,
                now() + $5 * interval '1 millisecond', FALSE
           FROM candidates c
         ON CONFLICT (scope, task_id) DO NOTHING
         RETURNING scope, task_id, token
     )
     SELECT c.scope, c.task_id, i.token
       FROM candidates c
       LEFT JOIN inserted i ON i.scope = c.scope AND i.task_id = c.task_id"
);

/// Single-CTE `FOR UPDATE OF t SKIP LOCKED` candidate lock + fast-path insert
/// for `tenant_tasks`.
const TAKE_ABANDONED_TENANT_SQL: &str = concat!(
    "WITH candidates AS (
         SELECT t.tenant_id AS scope, t.id AS task_id
           FROM tenant_tasks t
          WHERE t.state IN ('TASK_STATE_SUBMITTED', 'TASK_STATE_WORKING')
            AND t.updated_at < now() - $1 * interval '1 millisecond'
            AND NOT EXISTS (SELECT 1 FROM unnest($6::text[]) AS ex(id) WHERE ex.id = t.id)
            AND NOT EXISTS (
                SELECT 1 FROM a2a_task_claims c
                 WHERE c.scope = t.tenant_id AND c.task_id = t.id AND ",
    claim_is_live!(),
    "       )
            AND NOT EXISTS (
                SELECT 1 FROM a2a_task_claims lc
                 WHERE lc.scope = 'a2a.legacy' AND lc.task_id = t.id AND lc.expires_at >= now()
            )
            AND (t.hand_off_until IS NULL OR t.hand_off_until <= now() - $3 * interval '1 millisecond')
          ORDER BY t.updated_at
          LIMIT $2
          FOR UPDATE OF t SKIP LOCKED
     ),
     inserted AS (
         INSERT INTO a2a_task_claims
             (scope, task_id, owner, token, cancel_requested, expires_at, heartbeat_managed)
         SELECT c.scope, c.task_id, $4, $7 || ':' || (row_number() OVER ())::text, FALSE,
                now() + $5 * interval '1 millisecond', FALSE
           FROM candidates c
         ON CONFLICT (scope, task_id) DO NOTHING
         RETURNING scope, task_id, token
     )
     SELECT c.scope, c.task_id, i.token
       FROM candidates c
       LEFT JOIN inserted i ON i.scope = c.scope AND i.task_id = c.task_id"
);

/// Partition-scoped counterpart to [`TAKE_ABANDONED_PLAIN_SQL`], excluding
/// `(scope, task_id)` pairs rather than bare task ids.
const TAKE_ABANDONED_PLAIN_SCOPED_SQL: &str = concat!(
    "WITH candidates AS (
         SELECT '' AS scope, t.id AS task_id
           FROM tasks t
          WHERE t.state IN ('TASK_STATE_SUBMITTED', 'TASK_STATE_WORKING')
            AND t.updated_at < now() - $1 * interval '1 millisecond'
            AND NOT EXISTS (
                SELECT 1 FROM unnest($6::text[], $7::text[]) AS ex(scope, id)
                 WHERE ex.scope = '' AND ex.id = t.id
            )
            AND NOT EXISTS (
                SELECT 1 FROM a2a_task_claims c
                 WHERE c.scope = '' AND c.task_id = t.id AND ",
    claim_is_live!(),
    "       )
            AND NOT EXISTS (
                SELECT 1 FROM a2a_task_claims lc
                 WHERE lc.scope = 'a2a.legacy' AND lc.task_id = t.id AND lc.expires_at >= now()
            )
            AND (t.hand_off_until IS NULL OR t.hand_off_until <= now() - $3 * interval '1 millisecond')
          ORDER BY t.updated_at
          LIMIT $2
          FOR UPDATE OF t SKIP LOCKED
     ),
     inserted AS (
         INSERT INTO a2a_task_claims
             (scope, task_id, owner, token, cancel_requested, expires_at, heartbeat_managed)
         SELECT c.scope, c.task_id, $4, $8 || ':' || (row_number() OVER ())::text, FALSE,
                now() + $5 * interval '1 millisecond', FALSE
           FROM candidates c
         ON CONFLICT (scope, task_id) DO NOTHING
         RETURNING scope, task_id, token
     )
     SELECT c.scope, c.task_id, i.token
       FROM candidates c
       LEFT JOIN inserted i ON i.scope = c.scope AND i.task_id = c.task_id"
);

/// Partition-scoped counterpart to [`TAKE_ABANDONED_TENANT_SQL`], excluding
/// `(scope, task_id)` pairs so a local turn on one partition never blocks
/// reaping an abandoned colliding `task_id` in another partition.
pub(in crate::store::claim) const TAKE_ABANDONED_TENANT_SCOPED_SQL: &str = concat!(
    "WITH candidates AS (
         SELECT t.tenant_id AS scope, t.id AS task_id
           FROM tenant_tasks t
          WHERE t.state IN ('TASK_STATE_SUBMITTED', 'TASK_STATE_WORKING')
            AND t.updated_at < now() - $1 * interval '1 millisecond'
            AND NOT EXISTS (
                SELECT 1 FROM unnest($6::text[], $7::text[]) AS ex(scope, id)
                 WHERE ex.scope = t.tenant_id AND ex.id = t.id
            )
            AND NOT EXISTS (
                SELECT 1 FROM a2a_task_claims c
                 WHERE c.scope = t.tenant_id AND c.task_id = t.id AND ",
    claim_is_live!(),
    "       )
            AND NOT EXISTS (
                SELECT 1 FROM a2a_task_claims lc
                 WHERE lc.scope = 'a2a.legacy' AND lc.task_id = t.id AND lc.expires_at >= now()
            )
            AND (t.hand_off_until IS NULL OR t.hand_off_until <= now() - $3 * interval '1 millisecond')
          ORDER BY t.updated_at
          LIMIT $2
          FOR UPDATE OF t SKIP LOCKED
     ),
     inserted AS (
         INSERT INTO a2a_task_claims
             (scope, task_id, owner, token, cancel_requested, expires_at, heartbeat_managed)
         SELECT c.scope, c.task_id, $4, $8 || ':' || (row_number() OVER ())::text, FALSE,
                now() + $5 * interval '1 millisecond', FALSE
           FROM candidates c
         ON CONFLICT (scope, task_id) DO NOTHING
         RETURNING scope, task_id, token
     )
     SELECT c.scope, c.task_id, i.token
       FROM candidates c
       LEFT JOIN inserted i ON i.scope = c.scope AND i.task_id = c.task_id"
);

/// Amortized `O(R)` replica-heartbeat renewal (`F-011`):
/// - Updates 1 row in `a2a_replica_heartbeats` per replica per tick.
/// - Promotes newly claimed tokens (`NOT heartbeat_managed`) once and demotes
///   any previously heartbeat-managed token no longer named in `$3` (e.g.
///   `keep_for_repair()`), locking only rows that flip in global
///   `(scope, task_id)` order (`FOR NO KEY UPDATE`) to prevent AB-BA deadlocks.
/// - Performs ZERO locks and ZERO updates on `a2a_task_claims` in steady state.
pub(in crate::store::claim) const RENEW_SQL: &str = "WITH old_hb AS (
        SELECT expires_at FROM a2a_replica_heartbeats WHERE owner = $1
    ),
    hb AS (
        INSERT INTO a2a_replica_heartbeats (owner, expires_at)
        VALUES ($1, now() + $2 * interval '1 millisecond')
        ON CONFLICT (owner) DO UPDATE
            SET expires_at = EXCLUDED.expires_at
        RETURNING expires_at
    ),
    to_flip AS MATERIALIZED (
        SELECT scope, task_id, (token = ANY($3)) AS promote
          FROM a2a_task_claims
         WHERE owner = $1
           AND ((token = ANY($3) AND NOT heartbeat_managed)
             OR (heartbeat_managed AND NOT (token = ANY($3))))
         ORDER BY scope, task_id
           FOR NO KEY UPDATE
    ),
    flipped AS (
        UPDATE a2a_task_claims c
           SET heartbeat_managed = f.promote,
               expires_at = CASE WHEN f.promote
                                 THEN (SELECT expires_at FROM hb)
                                 ELSE COALESCE((SELECT expires_at FROM old_hb), c.expires_at) END
          FROM to_flip f
         WHERE c.scope = f.scope AND c.task_id = f.task_id
    )
    SELECT c.token, c.cancel_requested
      FROM a2a_task_claims c
     WHERE c.owner = $1 AND c.token = ANY($3)
       AND EXISTS (SELECT 1 FROM hb)";

/// Deletes expired replica heartbeats with no remaining managed claims.
pub(super) const SWEEP_HEARTBEATS_SQL: &str = "DELETE FROM a2a_replica_heartbeats h
    WHERE h.expires_at < now() - $1 * interval '1 millisecond'
      AND NOT EXISTS (
          SELECT 1 FROM a2a_task_claims c
           WHERE c.owner = h.owner AND c.heartbeat_managed
      )";
