<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# SQLite task store

`SqliteTaskStore` keeps tasks in one SQLite file: durable across restarts, with no database server to run. It suits one process, or processes on one host sharing the file; for replicas on several hosts, use [PostgreSQL](./postgres.md). For the tenant-aware variant, see [Tenant-aware stores](./tenants.md).

Enable the `sqlite` feature for a production-ready persistent store:

```toml
[dependencies]
a2a-protocol-server = { version = "0.17", features = ["sqlite"] }
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
```

```rust,no_run
# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
use a2a_protocol_server::store::SqliteTaskStore;

let store = SqliteTaskStore::new("sqlite:tasks.db").await?;
// Or use an in-memory database for testing:
let store = SqliteTaskStore::new("sqlite::memory:").await?;
# Ok(())
# }
```

`SqliteTaskStore::with_migrations(url)` runs the versioned migrations (tracked
in a `schema_versions` table) instead of `CREATE TABLE IF NOT EXISTS`; use it
in production. `from_pool` takes a `sqlx` 0.9 `SqlitePool` (`PgPool` for
PostgreSQL), so an application that builds its own pool, or writes a custom
store with `sqlx` ([Implementing a store](./custom.md)), depends on `sqlx = "0.9"` (Rust 1.94 or later).

Features:
- Auto-creates schema on first use
- Stores task envelopes as JSON with indexed `context_id` and `state` columns,
  and stores message history in a normalized `a2a_task_messages` table
  (Migration 12; `a2a_tenant_task_messages` for tenant-aware stores) with
  per-row `byte_len` and prefix sums (`cum_bytes`), enabling `O(1)`
  `save_appending_history` appends and exact count/byte `HistoryLimit` trimming
  without rewriting the `tasks.data` JSON blob (pre-Migration-12 embedded
  history stays readable and migrates lazily on write)
- Uses `BEGIN IMMEDIATE` write transactions (`sqlite_pool::begin_immediate`),
  acquiring the reserved write lock up front so concurrent writers wait under
  `busy_timeout` instead of failing immediately with `SQLITE_BUSY_SNAPSHOT` on
  write upgrade
- Fenced `Pending -> Committed` idempotency claims (Migration 11,
  `with_idempotency_pending_lease`) so a crash between claiming a key and
  saving the initial task row lets retries reclaim the key once the pending
  lease expires
- Cursor-based pagination ordered by `(updated_at DESC, id DESC)` — tasks
  most-recently-updated first (spec §3.1.4), with a composite row-value cursor
  that never drops or repeats a row even when timestamps tie
- Atomic `insert_if_absent` via `INSERT OR IGNORE`
- Upsert via `ON CONFLICT DO UPDATE`
- **Production-ready defaults** on every connection the store opens: WAL
  journal mode, `busy_timeout=5000ms`, `synchronous=NORMAL`, `foreign_keys=ON`,
  `secure_delete=ON`, and a pool of 8. `secure_delete` zeroes deleted content in
  the database file, so `delete` and `purge_expired` do not leave it in a free
  page; it does not reach the write-ahead log until a checkpoint truncates it,
  nor a backup. A pool you pass to `from_pool` keeps your own pragmas.

## Open only database files you own

Release 0.16.0 and earlier build in a SQLite older than 3.54.0 (`libsqlite3-sys`
0.37, pinned by `sqlx` 0.9.0): RUSTSEC-2026-0459 / CVE-2026-119375. Since
0.17.0, the `sqlite` feature requires `libsqlite3-sys` 0.39 or later, which
`sqlx` 0.9.1 allows and which fixes it. On an affected build, a
process that opens a database file together with a sibling `-wal` file whose page size differs from the database's can be made to return
stale bytes from its own memory. The attack is local and needs a file pair that
someone else wrote, so open only paths the process's own user controls (the
store's path is one you configure; keep the directory writable by that user
alone). The advice holds on any build: SQLite trusts the database file and
its `-wal` as it reads them, so they should be files only the process's own
user can write.

