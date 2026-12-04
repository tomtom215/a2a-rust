// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The PostgreSQL outbox's table, and what an earlier build's table is missing.

/// Applied in order, under the crate's schema lock.
pub(super) const SCHEMA: [&str; 11] = [
    "CREATE TABLE IF NOT EXISTS a2a_push_outbox (
        seq         BIGSERIAL   PRIMARY KEY,
        delivery_id TEXT        NOT NULL UNIQUE,
        tenant      TEXT        NOT NULL,
        caller      TEXT,
        task_id     TEXT        NOT NULL,
        config_id   TEXT        NOT NULL,
        event       TEXT        NOT NULL,
        ends_turn   BOOLEAN     NOT NULL,
        attempts    INTEGER     NOT NULL DEFAULT 0,
        recorded_at TIMESTAMPTZ NOT NULL DEFAULT now(),
        due_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
        owner       TEXT,
        lease_until TIMESTAMPTZ,
        armed       BOOLEAN     NOT NULL DEFAULT TRUE,
        reservation TEXT,
        log_seq     BIGINT,
        hold_until  TIMESTAMPTZ,
        bytes       BIGINT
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
    "CREATE INDEX IF NOT EXISTS a2a_push_outbox_tenant ON a2a_push_outbox (tenant, bytes)",
    "CREATE INDEX IF NOT EXISTS a2a_push_outbox_reservation
        ON a2a_push_outbox (reservation) WHERE reservation IS NOT NULL",
    // What `held` looks for, without reading a backlog of armed rows.
    "CREATE INDEX IF NOT EXISTS a2a_push_outbox_unarmed
        ON a2a_push_outbox (hold_until) WHERE NOT armed",
    "CREATE INDEX IF NOT EXISTS a2a_push_outbox_webhook
        ON a2a_push_outbox (tenant, caller, task_id, config_id, seq)",
    "CREATE INDEX IF NOT EXISTS a2a_push_outbox_due ON a2a_push_outbox (due_at)",
];
