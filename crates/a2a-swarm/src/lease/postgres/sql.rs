// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The statements of [`PostgresLeaseStore`](super::PostgresLeaseStore).

pub(super) const CREATE_TABLE_SQL: &str = "CREATE TABLE IF NOT EXISTS a2a_leases (
    tenant       TEXT NOT NULL,
    task_id      TEXT NOT NULL,
    ttl_ms       BIGINT NOT NULL,
    deadline_ms  BIGINT NOT NULL,
    PRIMARY KEY (tenant, task_id)
)";

/// The deadline `LeaseStore::expire` marked (COR-08). Added to a table made
/// before it; a 0.16.0 replica's statements name their columns, and leave
/// it alone, and any deadline one of them writes voids the mark.
pub(super) const ADD_EXPIRED_SQL: &str =
    "ALTER TABLE a2a_leases ADD COLUMN IF NOT EXISTS expired_deadline_ms BIGINT";

/// Which key a row was granted under: 2 for the task's partition (since
/// 2026-11-26), NULL for a row a 0.16.0 replica granted under the tenant
/// alone (`LeaseStore::pre_partition_leases`).
pub(super) const ADD_KEY_VERSION_SQL: &str =
    "ALTER TABLE a2a_leases ADD COLUMN IF NOT EXISTS key_version SMALLINT";

/// A grant's generation (ENG07-D8), from one sequence, so a key released and
/// granted again never repeats one. Added to a table made before it; its
/// rows read 0, which no grant of this release gives.
pub(super) const ADD_GENERATION_SQL: &str =
    "ALTER TABLE a2a_leases ADD COLUMN IF NOT EXISTS generation BIGINT NOT NULL DEFAULT 0";
pub(super) const CREATE_GENERATION_SEQUENCE_SQL: &str =
    "CREATE SEQUENCE IF NOT EXISTS a2a_lease_generation";

/// Finds the rows a 0.16.0 replica granted without reading the others, so
/// the readiness probe that counts them costs a lookup, not a scan.
pub(super) const CREATE_PRE_PARTITION_INDEX_SQL: &str =
    "CREATE INDEX IF NOT EXISTS a2a_leases_pre_partition
    ON a2a_leases (tenant) WHERE key_version IS NULL";

/// The reaper's list (`LAPSED_LEASES_SQL`) reads this in its own order, so a
/// look neither scans nor sorts the table.
pub(super) const CREATE_INDEX_SQL: &str = "CREATE INDEX IF NOT EXISTS a2a_leases_deadline
    ON a2a_leases (deadline_ms DESC, tenant, task_id)";

/// The database's clock in whole milliseconds since the Unix epoch.
macro_rules! now_ms {
    () => {
        "floor(extract(epoch from now()) * 1000)::bigint"
    };
}

/// The deadline of a lease of `$ttl` milliseconds starting now, on the
/// database's clock, saturating at `i64::MAX` as the in-process arithmetic
/// does, so that an absurd time to live is a lease that does not lapse and
/// not an overflow error.
macro_rules! deadline_after {
    ($ttl:expr) => {
        concat!(
            now_ms!(),
            " + LEAST(",
            $ttl,
            ", 9223372036854775807 - ",
            now_ms!(),
            ")"
        )
    };
}

/// One statement: the generation is the sequence's next value, taken once
/// in `VALUES`, written whether the row is inserted or replaced, and
/// returned.
pub(super) const GRANT_SQL: &str = concat!(
    "INSERT INTO a2a_leases (tenant, task_id, ttl_ms, deadline_ms, key_version, generation, group_id)
    VALUES ($1, $2, $3, ",
    deadline_after!("$3::bigint"),
    ", 2, nextval('a2a_lease_generation'), NULL)
    ON CONFLICT (tenant, task_id) DO UPDATE
    SET ttl_ms = EXCLUDED.ttl_ms, deadline_ms = EXCLUDED.deadline_ms,
        expired_deadline_ms = NULL, key_version = 2, generation = EXCLUDED.generation,
        group_id = NULL
    RETURNING generation"
);

/// [`GRANT_SQL`] for a turn holding claim token `$4`: no row is written, and
/// none is returned, unless that token still holds the claim on the task
/// (FUP-05). The claim row is locked `FOR SHARE`, so a takeover's `UPDATE`
/// of it waits for this grant to commit, and a takeover committed first is
/// seen: the row is read again at its latest version and no longer matches.
pub(super) const GRANT_CLAIMED_SQL: &str = concat!(
    "WITH held AS (
        SELECT 1 FROM a2a_task_claims WHERE token = $4 AND task_id = $2 FOR SHARE
    )
    INSERT INTO a2a_leases (tenant, task_id, ttl_ms, deadline_ms, key_version, generation, group_id)
    SELECT $1, $2, $3, ",
    deadline_after!("$3::bigint"),
    ", 2, nextval('a2a_lease_generation'), NULL FROM held
    ON CONFLICT (tenant, task_id) DO UPDATE
    SET ttl_ms = EXCLUDED.ttl_ms, deadline_ms = EXCLUDED.deadline_ms,
        expired_deadline_ms = NULL, key_version = 2, generation = EXCLUDED.generation,
        group_id = NULL
    RETURNING generation"
);

/// Whether the schema the pool reads keeps turn claims: the task store's,
/// when the lease store shares its database, as it usually does.
pub(super) const CLAIMS_HERE_SQL: &str = "SELECT to_regclass('a2a_task_claims') IS NOT NULL";

/// The release of one grant: the row goes only while it is still that grant
/// (`LeaseStore::release_fenced`).
pub(super) const RELEASE_FENCED_SQL: &str =
    "DELETE FROM a2a_leases WHERE tenant = $1 AND task_id = $2 AND generation = $3";

pub(super) const RENEW_SQL: &str = concat!(
    "UPDATE a2a_leases SET deadline_ms = ",
    deadline_after!("ttl_ms"),
    "
    WHERE tenant = $1 AND task_id = $2
      AND expired_deadline_ms IS DISTINCT FROM deadline_ms"
);

/// Marks the lease expired at its deadline, if that is still `$3` and its
/// effective deadline (including any parent lease group) has passed on the
/// database's clock (`LeaseStore::expire`).
pub(super) const EXPIRE_SQL: &str = concat!(
    "UPDATE a2a_leases l SET expired_deadline_ms = l.deadline_ms
    WHERE l.tenant = $1 AND l.task_id = $2 AND l.deadline_ms = $3 AND ",
    now_ms!(),
    " > l.deadline_ms
      AND (l.group_id IS NULL OR NOT EXISTS (
          SELECT 1 FROM a2a_lease_groups g
          WHERE g.tenant = l.tenant AND g.group_id = l.group_id AND ",
    now_ms!(),
    " <= g.deadline_ms
      ))"
);

/// The rows a 0.16.0 replica granted, keyed by the tenant alone: it names
/// the columns it writes and so leaves `key_version` NULL.
pub(super) const PRE_PARTITION_SQL: &str =
    "SELECT count(*) FROM a2a_leases WHERE key_version IS NULL";

/// Whether the deadline has passed: it holds through its own millisecond,
/// as [`deadline_lapsed`](super::super::deadline_lapsed) does, honoring any
/// parent lease group's renewed deadline unless already expired.
pub(super) const LAPSED_SQL: &str = concat!(
    "SELECT (l.expired_deadline_ms IS NOT DISTINCT FROM l.deadline_ms OR ",
    now_ms!(),
    " > GREATEST(l.deadline_ms, COALESCE(g.deadline_ms, l.deadline_ms)))
    FROM a2a_leases l
    LEFT JOIN a2a_lease_groups g ON g.tenant = l.tenant AND g.group_id = l.group_id
    WHERE l.tenant = $1 AND l.task_id = $2"
);

/// Whether each of a list of leases has lapsed, in one statement
/// (`LeaseStore::lapsed_many`); a lease that is gone has no row.
pub(super) const LAPSED_MANY_SQL: &str = concat!(
    "SELECT l.tenant, l.task_id, (l.expired_deadline_ms IS NOT DISTINCT FROM l.deadline_ms OR ",
    now_ms!(),
    " > GREATEST(l.deadline_ms, COALESCE(g.deadline_ms, l.deadline_ms)))
    FROM a2a_leases l
    JOIN unnest($1::text[], $2::text[]) AS k(tenant, task_id)
      ON l.tenant = k.tenant AND l.task_id = k.task_id
    LEFT JOIN a2a_lease_groups g ON g.tenant = l.tenant AND g.group_id = l.group_id"
);

/// Leases whose effective deadline passed more than `$1` milliseconds ago, on
/// the database's clock (`LeaseStore::sweep`).
pub(super) const SWEEP_SQL: &str = concat!(
    "DELETE FROM a2a_leases l
    WHERE l.deadline_ms < ",
    now_ms!(),
    " - $1
      AND (l.group_id IS NULL OR NOT EXISTS (
          SELECT 1 FROM a2a_lease_groups g
          WHERE g.tenant = l.tenant AND g.group_id = l.group_id
            AND g.deadline_ms >= ",
    now_ms!(),
    " - $1
      ))"
);

/// The first page of leases whose effective deadline has passed on the
/// database's clock, the most recently lapsed first (`LeaseStore::lapsed_leases`),
/// read along `a2a_leases_deadline` in its order.
pub(super) const LAPSED_HEAD_SQL: &str = concat!(
    "SELECT l.tenant, l.task_id, l.deadline_ms, l.generation
    FROM a2a_leases l
    LEFT JOIN a2a_lease_groups g ON g.tenant = l.tenant AND g.group_id = l.group_id
    WHERE ",
    now_ms!(),
    " > l.deadline_ms
      AND (l.expired_deadline_ms IS NOT DISTINCT FROM l.deadline_ms OR g.deadline_ms IS NULL OR ",
    now_ms!(),
    " > g.deadline_ms)
    ORDER BY l.deadline_ms DESC, l.tenant, l.task_id LIMIT $1"
);

/// The page after a lease whose deadline is `$1`: `deadline_ms <= $1` is an
/// index condition, so the scan starts at that lease.
pub(super) const LAPSED_AFTER_SQL: &str = concat!(
    "SELECT l.tenant, l.task_id, l.deadline_ms, l.generation
    FROM a2a_leases l
    LEFT JOIN a2a_lease_groups g ON g.tenant = l.tenant AND g.group_id = l.group_id
    WHERE ",
    now_ms!(),
    " > l.deadline_ms
      AND (l.expired_deadline_ms IS NOT DISTINCT FROM l.deadline_ms OR g.deadline_ms IS NULL OR ",
    now_ms!(),
    " > g.deadline_ms)
      AND l.deadline_ms <= $1
      AND (l.deadline_ms < $1 OR (l.tenant, l.task_id) > ($2::TEXT, $3::TEXT))
    ORDER BY l.deadline_ms DESC, l.tenant, l.task_id LIMIT $4"
);

/// [`EXPIRE_SQL`], while the row is still the grant of generation `$4`
/// (`LeaseStore::expire_grant`, R-032).
pub(super) const EXPIRE_GRANT_SQL: &str = concat!(
    "UPDATE a2a_leases l SET expired_deadline_ms = l.deadline_ms
    WHERE l.tenant = $1 AND l.task_id = $2 AND l.deadline_ms = $3 AND l.generation = $4 AND ",
    now_ms!(),
    " > l.deadline_ms
      AND (l.group_id IS NULL OR NOT EXISTS (
          SELECT 1 FROM a2a_lease_groups g
          WHERE g.tenant = l.tenant AND g.group_id = l.group_id AND ",
    now_ms!(),
    " <= g.deadline_ms
      ))"
);

/// The cleanup of a lapsed lease read with deadline `$3` and, when not NULL,
/// generation `$4` (`LeaseStore::release_lapsed`, R-032).
pub(super) const RELEASE_LAPSED_SQL: &str = "DELETE FROM a2a_leases
    WHERE tenant = $1 AND task_id = $2 AND deadline_ms = $3
      AND ($4::BIGINT IS NULL OR generation = $4)";
