// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The PostgreSQL outbox's table, and what an earlier build's table is missing.

/// Applied in order, under the crate's schema lock.
pub(super) const SCHEMA: [&str; 22] = [
    "CREATE TABLE IF NOT EXISTS a2a_push_outbox (
        seq                BIGSERIAL   PRIMARY KEY,
        delivery_id        TEXT        NOT NULL UNIQUE,
        tenant             TEXT        NOT NULL,
        caller             TEXT,
        task_id            TEXT        NOT NULL,
        config_id          TEXT        NOT NULL,
        event              TEXT        NOT NULL,
        ends_turn          BOOLEAN     NOT NULL,
        attempts           INTEGER     NOT NULL DEFAULT 0,
        recorded_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
        due_at             TIMESTAMPTZ NOT NULL DEFAULT now(),
        owner              TEXT,
        lease_until        TIMESTAMPTZ,
        armed              BOOLEAN     NOT NULL DEFAULT TRUE,
        reservation        TEXT,
        log_seq            BIGINT,
        hold_until         TIMESTAMPTZ,
        bytes              BIGINT,
        dead_lettered_at   TIMESTAMPTZ,
        dead_letter_reason TEXT
    )",
    // A table an earlier build created has none of the two-phase columns
    // (audit H14); rows it holds are armed.
    "ALTER TABLE a2a_push_outbox ADD COLUMN IF NOT EXISTS armed BOOLEAN NOT NULL DEFAULT TRUE",
    "ALTER TABLE a2a_push_outbox ADD COLUMN IF NOT EXISTS reservation TEXT",
    "ALTER TABLE a2a_push_outbox ADD COLUMN IF NOT EXISTS log_seq BIGINT",
    "ALTER TABLE a2a_push_outbox ADD COLUMN IF NOT EXISTS hold_until TIMESTAMPTZ",
    // The quota (X4-4): `NULL` in a row an earlier build wrote, counted as its
    // body's length; the index serves a tenant's use.
    "ALTER TABLE a2a_push_outbox ADD COLUMN IF NOT EXISTS bytes BIGINT",
    // Poison-pill quarantine (F-008): undecryptable / corrupt rows are marked
    // dead-lettered once instead of head-of-line blocking subsequent deliveries.
    "ALTER TABLE a2a_push_outbox ADD COLUMN IF NOT EXISTS dead_lettered_at TIMESTAMPTZ",
    "ALTER TABLE a2a_push_outbox ADD COLUMN IF NOT EXISTS dead_letter_reason TEXT",
    "CREATE INDEX IF NOT EXISTS a2a_push_outbox_tenant ON a2a_push_outbox (tenant, bytes)",
    "CREATE INDEX IF NOT EXISTS a2a_push_outbox_reservation
        ON a2a_push_outbox (reservation) WHERE reservation IS NOT NULL",
    // What `held` looks for, without reading a backlog of armed rows.
    "CREATE INDEX IF NOT EXISTS a2a_push_outbox_unarmed
        ON a2a_push_outbox (hold_until) WHERE NOT armed",
    "CREATE INDEX IF NOT EXISTS a2a_push_outbox_webhook
        ON a2a_push_outbox (tenant, caller, task_id, config_id, seq)",
    "CREATE INDEX IF NOT EXISTS a2a_push_outbox_due ON a2a_push_outbox (due_at)",
    // Supports owner-scoped lease renewal and release queries without table scans.
    "CREATE INDEX IF NOT EXISTS a2a_push_outbox_owner
        ON a2a_push_outbox (owner) WHERE owner IS NOT NULL",
    // Indexed caller lookups for GDPR export and erasure without table scans.
    "CREATE INDEX IF NOT EXISTS a2a_push_outbox_caller
        ON a2a_push_outbox (caller, seq) WHERE caller IS NOT NULL",
    r"CREATE INDEX IF NOT EXISTS a2a_push_outbox_tenant_caller
        ON a2a_push_outbox ((substr(tenant, strpos(tenant, E'\x1f') + 1)), seq)
        WHERE strpos(tenant, E'\x1f') > 0",
    // Pre-allocated replica global-quota leases (F-005): one row per active
    // replica so normal writes take only per-tenant advisory locks.
    "CREATE TABLE IF NOT EXISTS a2a_push_outbox_leases (
        replica_id TEXT        PRIMARY KEY,
        rows       BIGINT      NOT NULL,
        bytes      BIGINT      NOT NULL,
        expires_at TIMESTAMPTZ NOT NULL
    )",
    // What the quota reads (X4-4): each tenant's rows and bytes (`t:tenant`),
    // and the total in 16 shards (`s:0` to `s:15`, a tenant's shard fixed by
    // its name), kept by the triggers below in the transaction that changes a
    // row, so they never differ from the rows, a replica of an earlier build
    // included. The shards spread the rows that deliveries' deletes update, which
    // a single total would serialize. Locks are taken total first, then
    // tenants, in the order of their keys, so two statements cannot deadlock.
    "CREATE OR REPLACE FUNCTION a2a_push_outbox_usage_count() RETURNS trigger
     LANGUAGE plpgsql AS $fn$
     DECLARE sign BIGINT := CASE WHEN TG_OP = 'DELETE' THEN -1 ELSE 1 END;
     BEGIN
         INSERT INTO a2a_push_outbox_usage AS u (scope, rows, bytes)
         SELECT scope, sign * COUNT(*), sign * COALESCE(SUM(b), 0)
         FROM (SELECT 's:' || (hashtext(tenant) & 15) AS scope,
                      COALESCE(bytes, octet_length(event))::BIGINT AS b
               FROM changed WHERE dead_lettered_at IS NULL
               UNION ALL
               SELECT 't:' || tenant, COALESCE(bytes, octet_length(event))::BIGINT
               FROM changed WHERE dead_lettered_at IS NULL) x
         GROUP BY scope ORDER BY scope
         ON CONFLICT (scope) DO UPDATE
             SET rows = u.rows + EXCLUDED.rows, bytes = u.bytes + EXCLUDED.bytes;
         RETURN NULL;
     END $fn$",
    "CREATE OR REPLACE FUNCTION a2a_push_outbox_usage_move() RETURNS trigger
     LANGUAGE plpgsql AS $fn$
     DECLARE
         old_n BIGINT := CASE WHEN OLD.dead_lettered_at IS NULL THEN -1 ELSE 0 END;
         new_n BIGINT := CASE WHEN NEW.dead_lettered_at IS NULL THEN 1 ELSE 0 END;
         was BIGINT := CASE WHEN OLD.dead_lettered_at IS NULL
                            THEN COALESCE(OLD.bytes, octet_length(OLD.event)) ELSE 0 END;
         now_ BIGINT := CASE WHEN NEW.dead_lettered_at IS NULL
                             THEN COALESCE(NEW.bytes, octet_length(NEW.event)) ELSE 0 END;
     BEGIN
         IF old_n = 0 AND new_n = 0 THEN
             RETURN NULL;
         END IF;
         INSERT INTO a2a_push_outbox_usage AS u (scope, rows, bytes)
         SELECT scope, SUM(n), SUM(b)
         FROM (VALUES ('s:' || (hashtext(OLD.tenant) & 15), old_n, -was),
                      ('t:' || OLD.tenant, old_n, -was),
                      ('s:' || (hashtext(NEW.tenant) & 15), new_n, now_),
                      ('t:' || NEW.tenant, new_n, now_)) v(scope, n, b)
         GROUP BY scope ORDER BY scope
         ON CONFLICT (scope) DO UPDATE
             SET rows = u.rows + EXCLUDED.rows, bytes = u.bytes + EXCLUDED.bytes;
         RETURN NULL;
     END $fn$",
    // `TRUNCATE` fires no delete trigger: it clears the counts and leases with the rows.
    "CREATE OR REPLACE FUNCTION a2a_push_outbox_usage_clear() RETURNS trigger
     LANGUAGE plpgsql AS $fn$
     BEGIN
         DELETE FROM a2a_push_outbox_usage;
         DELETE FROM a2a_push_outbox_leases;
         RETURN NULL;
     END $fn$",
    // Made once, with the counts of the rows there then: the table is locked
    // against writers, an earlier build's included, until this commits.
    "DO $usage$ BEGIN
     IF to_regclass(format('%I.%I', current_schema(), 'a2a_push_outbox_usage')) IS NULL THEN
         LOCK TABLE a2a_push_outbox IN SHARE ROW EXCLUSIVE MODE;
         -- Left by counts dropped by hand: made again with them.
         DROP TRIGGER IF EXISTS a2a_push_outbox_usage_insert ON a2a_push_outbox;
         DROP TRIGGER IF EXISTS a2a_push_outbox_usage_delete ON a2a_push_outbox;
         DROP TRIGGER IF EXISTS a2a_push_outbox_usage_update ON a2a_push_outbox;
         DROP TRIGGER IF EXISTS a2a_push_outbox_usage_truncate ON a2a_push_outbox;
         CREATE TABLE a2a_push_outbox_usage (
             scope TEXT   PRIMARY KEY,
             rows  BIGINT NOT NULL,
             bytes BIGINT NOT NULL
         );
         CREATE TRIGGER a2a_push_outbox_usage_insert AFTER INSERT ON a2a_push_outbox
             REFERENCING NEW TABLE AS changed
             FOR EACH STATEMENT EXECUTE FUNCTION a2a_push_outbox_usage_count();
         CREATE TRIGGER a2a_push_outbox_usage_delete AFTER DELETE ON a2a_push_outbox
             REFERENCING OLD TABLE AS changed
             FOR EACH STATEMENT EXECUTE FUNCTION a2a_push_outbox_usage_count();
         CREATE TRIGGER a2a_push_outbox_usage_update
             AFTER UPDATE OF tenant, bytes, event, dead_lettered_at ON a2a_push_outbox
             FOR EACH ROW EXECUTE FUNCTION a2a_push_outbox_usage_move();
         CREATE TRIGGER a2a_push_outbox_usage_truncate AFTER TRUNCATE ON a2a_push_outbox
             FOR EACH STATEMENT EXECUTE FUNCTION a2a_push_outbox_usage_clear();
         INSERT INTO a2a_push_outbox_usage (scope, rows, bytes)
         SELECT scope, COUNT(*), COALESCE(SUM(b), 0)
         FROM (SELECT 's:' || (hashtext(tenant) & 15) AS scope,
                      COALESCE(bytes, octet_length(event))::BIGINT AS b
               FROM a2a_push_outbox WHERE dead_lettered_at IS NULL
               UNION ALL
               SELECT 't:' || tenant, COALESCE(bytes, octet_length(event))::BIGINT
               FROM a2a_push_outbox WHERE dead_lettered_at IS NULL) x
         GROUP BY scope;
     END IF;
     END $usage$",
    // Upgrade existing DBs so dead-lettering decrements outbox quota usage.
    "DO $dl_trig$ BEGIN
     DROP TRIGGER IF EXISTS a2a_push_outbox_usage_update ON a2a_push_outbox;
     CREATE TRIGGER a2a_push_outbox_usage_update
         AFTER UPDATE OF tenant, bytes, event, dead_lettered_at ON a2a_push_outbox
         FOR EACH ROW EXECUTE FUNCTION a2a_push_outbox_usage_move();
     END $dl_trig$",
];
