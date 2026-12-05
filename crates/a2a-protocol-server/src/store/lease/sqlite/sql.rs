// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The statements of `SqliteLeaseStore`.

pub(super) const CREATE_TABLE_SQL: &str = "CREATE TABLE IF NOT EXISTS a2a_leases (
    tenant               TEXT NOT NULL,
    task_id              TEXT NOT NULL,
    ttl_ms               INTEGER NOT NULL,
    deadline_ms          INTEGER NOT NULL,
    expired_deadline_ms  INTEGER,
    generation           INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (tenant, task_id)
)";

/// One row: the last generation granted (ENG07-D8), so a key released and
/// granted again never repeats one. Raised in the grant's own transaction.
pub(super) const CREATE_GENERATION_SQL: &str = "CREATE TABLE IF NOT EXISTS a2a_lease_generation (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    n  INTEGER NOT NULL
)";
pub(super) const SEED_GENERATION_SQL: &str =
    "INSERT OR IGNORE INTO a2a_lease_generation (id, n) VALUES (1, 0)";
pub(super) const NEXT_GENERATION_SQL: &str =
    "UPDATE a2a_lease_generation SET n = n + 1 WHERE id = 1 RETURNING n";

/// The reaper's list (`LAPSED_LEASES_SQL`) reads this in its own order, so
/// a look neither scans nor sorts the table.
pub(super) const CREATE_INDEX_SQL: &str = "CREATE INDEX IF NOT EXISTS a2a_leases_deadline
    ON a2a_leases (deadline_ms DESC, tenant, task_id)";

pub(super) const GRANT_SQL: &str =
    "INSERT INTO a2a_leases (tenant, task_id, ttl_ms, deadline_ms, generation)
    VALUES (?1, ?2, ?3, ?4, ?5)
    ON CONFLICT (tenant, task_id) DO UPDATE
    SET ttl_ms = excluded.ttl_ms, deadline_ms = excluded.deadline_ms,
        expired_deadline_ms = NULL, generation = excluded.generation";

/// [`GRANT_SQL`] for a turn holding claim token `?6`: no row is written
/// unless that token still holds the claim on the task (FUP-05). Read in the
/// grant's transaction, which already holds the database's write lock (the
/// generation's `UPDATE`), so no takeover commits between the check and the
/// write.
pub(super) const GRANT_CLAIMED_SQL: &str =
    "INSERT INTO a2a_leases (tenant, task_id, ttl_ms, deadline_ms, generation)
    SELECT ?1, ?2, ?3, ?4, ?5
    WHERE EXISTS (SELECT 1 FROM a2a_task_claims WHERE token = ?6 AND task_id = ?2)
    ON CONFLICT (tenant, task_id) DO UPDATE
    SET ttl_ms = excluded.ttl_ms, deadline_ms = excluded.deadline_ms,
        expired_deadline_ms = NULL, generation = excluded.generation";

/// Whether this database keeps turn claims: the task store's, when the lease
/// store shares its database, as it usually does.
pub(super) const CLAIMS_HERE_SQL: &str =
    "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'a2a_task_claims')";

/// The release of one grant: the row goes only while it is still that
/// grant (`LeaseStore::release_fenced`).
pub(super) const RELEASE_FENCED_SQL: &str =
    "DELETE FROM a2a_leases WHERE tenant = ?1 AND task_id = ?2 AND generation = ?3";

/// Marks the lease expired at its deadline, if that is still `?3` and has
/// passed at `?4` (`LeaseStore::expire`).
pub(super) const EXPIRE_SQL: &str = "UPDATE a2a_leases SET expired_deadline_ms = deadline_ms
    WHERE tenant = ?1 AND task_id = ?2 AND deadline_ms = ?3 AND deadline_ms < ?4";

/// [`EXPIRE_SQL`], while the row is still the grant of generation `?5`
/// (`LeaseStore::expire_grant`, R-032).
pub(super) const EXPIRE_GRANT_SQL: &str = "UPDATE a2a_leases SET expired_deadline_ms = deadline_ms
    WHERE tenant = ?1 AND task_id = ?2 AND deadline_ms = ?3 AND deadline_ms < ?4
      AND generation = ?5";

/// The cleanup of a lapsed lease read with deadline `?3` and, when not
/// NULL, generation `?4` (`LeaseStore::release_lapsed`, R-032).
pub(super) const RELEASE_LAPSED_SQL: &str = "DELETE FROM a2a_leases
    WHERE tenant = ?1 AND task_id = ?2 AND deadline_ms = ?3
      AND (?4 IS NULL OR generation = ?4)";

/// Each lease of a JSON array of `[tenant, task]` pairs, with its deadline,
/// in one statement whatever the number: one bound parameter, so SQLite's
/// limit on them is never reached (`LeaseStore::lapsed_many`).
pub(super) const DEADLINES_SQL: &str = "SELECT l.tenant, l.task_id, l.deadline_ms FROM a2a_leases l
    JOIN json_each(?1) AS k
      ON l.tenant = json_extract(k.value, '$[0]') AND l.task_id = json_extract(k.value, '$[1]')";

/// `now_ms + ttl_ms`, saturating at `i64::MAX` as the in-memory store's
/// `saturating_add` does: SQLite turns an integer sum that overflows into a
/// floating-point one, which would read back as an error.
pub(super) const RENEW_SQL: &str = "UPDATE a2a_leases SET deadline_ms = CASE
        WHEN ttl_ms > 0 AND ?3 > 9223372036854775807 - ttl_ms THEN 9223372036854775807
        WHEN ttl_ms < 0 AND ?3 < -9223372036854775808 - ttl_ms THEN -9223372036854775808
        ELSE ?3 + ttl_ms
    END
    WHERE tenant = ?1 AND task_id = ?2
      AND (expired_deadline_ms IS NULL OR expired_deadline_ms <> deadline_ms)";

/// The first page of lapsed leases: lapsed is `now_ms > deadline_ms`, as
/// `deadline_lapsed` says, so `?1` is `now_ms`. Read along
/// `a2a_leases_deadline` in its order.
pub(super) const LAPSED_HEAD_SQL: &str =
    "SELECT tenant, task_id, deadline_ms, generation FROM a2a_leases
    WHERE deadline_ms < ?1
    ORDER BY deadline_ms DESC, tenant, task_id LIMIT ?2";

/// The page after a lease whose deadline is `?2`: `?1` is the lower of
/// `now_ms - 1` and `?2`, one bound, so the index is entered at the lease
/// and not read from its start.
pub(super) const LAPSED_AFTER_SQL: &str =
    "SELECT tenant, task_id, deadline_ms, generation FROM a2a_leases
    WHERE deadline_ms <= ?1
      AND (deadline_ms < ?2 OR tenant > ?3 OR (tenant = ?3 AND task_id > ?4))
    ORDER BY deadline_ms DESC, tenant, task_id LIMIT ?5";
