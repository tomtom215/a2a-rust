<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Task store backends (In-memory, SQLite & PostgreSQL)

Built-in `TaskStore` implementations for local development, single-node persistence, and horizontally scaled fleets.

## In-memory task store

`InMemoryTaskStore` is the default task store: nothing to set up, gone when the process exits. Use it for development, tests, and agents whose tasks need not outlive the process. This page covers its limits, eviction and the `TaskStoreConfig` that tunes it. For one partition per tenant or caller, see [Tenant-aware stores](./multi-tenant.md#tenant-aware-stores).

The default implementation with optional TTL and capacity limits:

```rust,no_run
use a2a_protocol_sdk::server::{InMemoryTaskStore, TaskStoreConfig};
use std::time::Duration;

// Default: 1hr TTL, 10k capacity
let store = InMemoryTaskStore::new();

// With custom limits
let store = InMemoryTaskStore::with_config(
    TaskStoreConfig::default()
        .with_task_ttl(Some(Duration::from_secs(7200))) // 2 hour TTL
        .with_max_capacity(Some(50_000)),
);
```

Features:
- Thread-safe (`RwLock` — concurrent readers, exclusive writers)
- Pre-allocated `HashMap::with_capacity(max_capacity)` — eliminates resize-induced latency spikes under load
- O(1) `get()` via `HashMap`; `save()` and `delete()` also maintain the ordered indexes, so they are O(log n)
- **O(log n + page\_size) `list()` with secondary indexes**:
  - `BTreeMap<(i64, u64), TaskId>` order index keyed by the task's status
    timestamp (Unix milliseconds) and a monotonic per-write sequence that
    breaks ties — iterated in reverse to return tasks most-recently-updated
    first (spec §3.1.4: sorted by status timestamp, descending), with no
    O(n log n) per-call sort
  - `HashMap<String, BTreeMap<(i64, u64), TaskId>>` context index — O(log m + page\_size) filtered queries
  - The pair is a collision-free pagination cursor (the page token is
    `millis:seq`); a write that does not change the status timestamp, such as
    an artifact append, keeps the task's place in the list
- Automatic TTL eviction on write (every `eviction_interval` writes, or when you
  call `run_eviction()`); a read never evicts, so `get` can still return a
  terminal task past its TTL until the next sweep (maintains all indexes)
- Capacity eviction (oldest terminal tasks first; falls back to non-terminal tasks when needed) when limit exceeded — `save` does not return with the store over capacity. Measured with 16 concurrent writers against a capacity of 100: a concurrent reader saw a peak of 102 and a final count of exactly 100, so the transient overshoot is bounded by the number of writes in flight
- Cursor-based pagination, most-recently-updated first
- Filtering by `context_id` (index-accelerated) and `status`

#### What capacity eviction will and will not take

In order: terminal tasks, oldest first; then, if that is not enough, the oldest tasks that are **working**. A task in `input-required` or `auth-required` is a person's pending decision and is **never** evicted by default, however old. Two things follow, and the second is the one to plan for:

- A working task evicted for room answers `GetTask` with task-not-found until its next event is saved. Each such eviction logs a warning (with the `tracing` feature) and is counted by `InMemoryTaskStore::live_evictions()`; a non-zero count means `max_capacity` is below the number of tasks in flight at once.
- When the store is at `max_capacity` and **every** task in it is parked, a new task is refused with a temporary error (HTTP `503`, gRPC `UNAVAILABLE`, "task store full: every task is waiting for input or authorization") instead of an old one being evicted. `task_ttl` expires only terminal tasks, so by default a parked task whose client never comes back stays until it is answered, cancelled or deleted, and enough of them stop the store taking work until they are. If you prefer expiring abandoned parked tasks over refusing new work, opt in with `TaskStoreConfig::with_parked_task_ttl(ttl)`: once a parked task's last write is older than `ttl`, TTL sweeps remove it (and capacity eviction treats it like an expired terminal task), counting each removal in `InMemoryTaskStore::parked_evictions()`. Otherwise size `max_capacity` above the number of tasks that can be parked at once, cancel or delete abandoned tasks explicitly, or use `SqliteTaskStore` or `PostgresTaskStore`, which hold what is written to them.

### `TaskStoreConfig` fields

**`TaskStoreConfig` configures `InMemoryTaskStore` only.** The SQL stores take
a connection URL, not a config — `max_capacity`, `task_ttl`, `parked_task_ttl`
and `eviction_interval` have no meaning for them (the database holds the rows,
and retention is `purge_expired`; see
[Retention, Erasure and Audit](./multi-tenant.md#retention-erasure-and-audit)). Each SQL store configures its
own page-size cap via `with_max_page_size` (default `DEFAULT_MAX_PAGE_SIZE`,
1,000).

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `max_capacity` | `Option<usize>` | `Some(10_000)` | Max tasks in store; oldest terminal, then oldest working, evicted when exceeded; unexpired parked tasks never are (see above) |
| `task_ttl` | `Option<Duration>` | `Some(1 hour)` | TTL for terminal-state tasks; `None` disables eviction |
| `parked_task_ttl` | `Option<Duration>` | `None` | Opt-in TTL for parked (`input-required` / `auth-required`) tasks via `with_parked_task_ttl(ttl)`; `None` never evicts parked tasks (removals counted by `parked_evictions()`) |
| `eviction_interval` | `u64` | 64 | Writes between automatic eviction sweeps (amortizes the sweep's cost) — see the note below |
| `max_page_size` | `u32` | 1000 | Maximum allowed page size for list queries |
| `max_events_per_task` | `Option<usize>` | `Some(512)` | Events one task's log keeps for stream resumption; `None` removes the bound |
| `max_held_events_factor` | `Option<usize>` | `Some(8)` | Times `max_events_per_task` a log may hold while an attached stream still owes its oldest events |
| `idempotency_key_ttl` | `Option<Duration>` | `Some(24 h)` | How long a client's idempotency key is honoured; `None` keeps keys for the life of the process |
| `max_idempotency_keys` | `Option<usize>` | `Some(100_000)` | Keys held at once; a send with a new key past it is refused as temporarily unavailable (HTTP `503`; gRPC `RESOURCE_EXHAUSTED`) |

#### `eviction_interval` is a tail-latency knob

The TTL sweep is not spawned: it is awaited inside `save`, and it holds the
store's write lock for its whole duration, so the write that triggers it pays
for it and every concurrent writer waits.

The sweep walks only the tasks last written at least `task_ttl` (or
`parked_task_ttl`) ago via an index ordered by write time, plus every held
idempotency key (`idempotency_key_ttl`), so sweep duration scales with expired
tasks and held keys rather than with total store size. Raising
`eviction_interval` keeps sweeps off most writes.

If p99.9 write latency matters to you, raise `eviction_interval` and drive
cleanup yourself with `run_eviction()` on your own schedule, so the stall lands
where you chose it. The capacity pass is separate: it runs on any write that
leaves the store over `max_capacity` and removes only the overflow, oldest
first, rather than scanning for it.

## SQLite task store

`SqliteTaskStore` keeps tasks in one SQLite file: durable across restarts, with no database server to run. It suits one process, or processes on one host sharing the file; for replicas on several hosts, use [PostgreSQL](#postgresql-task-store). For the tenant-aware variant, see [Tenant-aware stores](./multi-tenant.md#tenant-aware-stores).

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

### Open only database files you own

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

## PostgreSQL task store

The PostgreSQL stores are the ones to use when several replicas share one store. This page covers setup, the connection pool, and what the store does when the database goes away for a moment. For partitioning by tenant or caller, see [Tenant-aware stores](./multi-tenant.md#tenant-aware-stores); for what replicas sharing a store rely on, see [Stores shared by replicas](./multi-tenant.md#stores-shared-by-replicas).

PostgreSQL-backed stores ship with the crate — `PostgresTaskStore`,
`PostgresPushConfigStore`, tenant-aware variants, and a forward-only
migration runner — and are exercised against live PostgreSQL 16, 18, and 19
services in CI (`postgres_store_tests.rs`):

```toml
[dependencies]
a2a-protocol-server = { version = "0.17", features = ["postgres"] }
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
```

```rust,no_run
# fn card() -> a2a_protocol_types::agent_card::AgentCard {
#     use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
#     AgentCard::new("my-agent", "1.0.0", AgentInterface::jsonrpc("http://localhost:3000"))
#         .with_description("An example agent")
#         .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]))
#         .with_capabilities(AgentCapabilities::none().with_streaming(true))
# }
# use a2a_protocol_sdk::prelude::*;
# struct MyExecutor;
# agent_executor!(MyExecutor, |_ctx, _queue| async { Ok(()) });
# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
use a2a_protocol_server::store::PostgresTaskStore;

let store = PostgresTaskStore::with_migrations("postgres://user:pass@localhost/a2a").await?;
let handler = RequestHandlerBuilder::new(MyExecutor)
    .with_agent_card(card())
    .with_task_store(store)
    .build()?;
# Ok(())
# }
```

### The connection pool

`new` and `with_migrations` open a pool of 10 connections, as does
`TenantAwarePostgresTaskStore::new`. Call `new_with_pool_size(url, size)` on
either store to choose a different pool size while keeping the store's pool
settings. sqlx's default pings a pooled connection
every time it is handed out, a round trip before every statement; these pools
ping one only when it has been idle for a second or more, and a statement
that finds its connection gone is handled as the next section describes.

To customize other pool options yourself, build a pool from the same baseline
with `PostgresTaskStore::pool_options()` and pass it to `from_pool`:

```rust,no_run
# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
use a2a_protocol_server::store::PostgresTaskStore;

let pool = PostgresTaskStore::pool_options()
    .max_connections(20)
    .connect("postgres://user:pass@localhost/a2a")
    .await?;
let store = PostgresTaskStore::from_pool(pool).await?;
# Ok(())
# }
```

Share such a pool only with the PostgreSQL task stores, plain and
tenant-aware, which are written for it. The push-config, rate-limit and audit
stores are not: give them a pool with sqlx's defaults, or a statement of
theirs can meet a connection the server closed while it sat idle. A pool you
build without `pool_options` keeps its own settings; with sqlx's defaults it
pings before every statement.

### Schema and migrations

`with_migrations` runs versioned forward-only migrations (tracked in
`schema_versions`), and `from_pool` applies the matching idempotent DDL under
the crate-wide schema advisory lock. Key tables and schema evolutions include:

- **Fenced idempotency leases (Migration 11)** — `idempotency_keys` tracks a
  `pending_until` lease for uncommitted (`Pending`) claims. A send commits its
  claim once the initial task row is persisted (`commit_idempotency_key`), so a
  process crash between claiming a key and writing the task allows retries to
  reclaim the key once the short pending lease expires
  (`with_idempotency_pending_lease`) rather than waiting 24 h.
- **Normalized message history (Migration 12)** — Per-task message history
  lives in `a2a_task_messages` (`a2a_tenant_task_messages` on tenant-aware
  stores) with per-row `byte_len` and monotonic prefix sums (`cum_bytes`). That
  keeps `tasks.data` compact, makes `save_appending_history` `O(1)` in history
  length instead of rewriting the full JSONB blob on every continuation turn,
  and implements exact count and byte `HistoryLimit` trimming via indexed B-tree
  prefix deletes. Rows written before Migration 12 with embedded history stay
  readable and migrate lazily on their next write.
- **Amortized replica heartbeats and indexed hand-off (Migration 13)** — Adds
  `a2a_replica_heartbeats` and `heartbeat_managed` on `a2a_task_claims` so
  liveness scales as `O(R)` writes/sec across replicas rather than `O(N)`
  per-task claim renewals, plus a stored generated column `hand_off_until` with
  a partial index so the claim reaper avoids reading or decompressing `TOASTed`
  `tasks.data` JSONB blobs (see [Stores shared by replicas](./multi-tenant.md#stores-shared-by-replicas)).

### Event-log notifications

By default, a `SubscribeToTask` stream attached on a replica with no local
queue polls the task's event log. Call `with_log_notifications` on
`PostgresTaskStore` (or `TenantAwarePostgresTaskStore`) on every replica to
wake waiting subscribers immediately via PostgreSQL `LISTEN`/`NOTIFY`:

```rust,no_run
# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
use a2a_protocol_server::store::{LogListen, PostgresTaskStore};

// Direct PostgreSQL (holds one connection from the pool — size the pool +1):
let store = PostgresTaskStore::new_with_pool_size("postgres://user:pass@localhost/a2a", 11)
    .await?
    .with_log_notifications(LogListen::Pool);

// Behind PgBouncer in transaction pooling mode (bypass the pooler for LISTEN):
let behind_pooler = PostgresTaskStore::new("postgres://user:pass@pgbouncer:6432/a2a")
    .await?
    .with_log_notifications(LogListen::Direct(
        "postgres://user:pass@pg-primary:5432/a2a".into(),
    ));
# let _ = (store, behind_pooler);
# Ok(())
# }
```

Each `append_event` and terminal status transition (including remote cancels
and reaper endings) runs `pg_notify` in the same statement on one of **64
sharded channels** (`a2a_task_log_0` through `a2a_task_log_63`, selected by a
deterministic FNV-1a hash of the task's partition and ID). Each replica lazily
`LISTEN`s only on shards with active `SubscribeToTask` waiters, debounces
`UNLISTEN` after an idle grace period, and reconnects with jittered backoff and
staggered resyncs; `subscribe_reattach_max_interval` polling remains active as
a fallback.

> **Connection poolers (PgBouncer / RDS Proxy):** `LogListen::Pool` takes one
> long-lived connection from the store's pool (size the pool one connection
> larger). Behind a pooler in **transaction pooling mode**, always pass
> `LogListen::Direct(direct_pg_url)` pointing straight at PostgreSQL — running
> `LISTEN` through a transaction-pooled session corrupts session state across
> clients.

### Running as a role that does not own the schema

Each store's constructor brings its schema up to date as it starts: it
creates a table, an index or a function only when it is missing, and
replaces a function only when the one there was installed by an earlier
release (each records the release that installed it in its comment,
`a2a <version>`, such as `a2a 0.17.0`), all under one advisory lock. Against a schema that is up to
date, that needs no privilege beyond using the tables, so an agent can run
as a role with only these, once the schema's owner has started each store
it uses, or run the migrations, once:

```sql
GRANT USAGE ON SCHEMA public TO a2a_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO a2a_app;
GRANT USAGE ON ALL SEQUENCES IN SCHEMA public TO a2a_app;
```

Run the owner's start again after an upgrade that adds a table or changes
a function, before the app role's replicas start; until then they start as
the earlier release's schema allows, and a write that needs what is missing
fails. Checking existence and recorded versions first ensures non-owner roles
never hit `permission denied for schema public` on PostgreSQL 15+ and older
replicas starting during a rolling upgrade or rollback never overwrite newer
function bodies.

### When the connection is lost or the database is busy

**A lost connection.** When a statement fails because its connection is gone
(an I/O error, SQLSTATE class `08`, or the server ending the backend: `57P01`,
`57P02`, `57P05`), the store runs it once more on a connection pinged first,
if a second run leaves the database as one run would: a read, a write keyed
by something only this caller holds, an append that does nothing at a
position already taken. Other statements, such as a delete keyed by
something another caller could take in between, are pinged before they run
instead. A lost connection does not prove the statement did not run, which
is why not everything is retried. Each second run is counted in
`a2a.server.store_retries` with `operation="statement"` and
`cause="connection_lost"`. This holds for a pool passed to `from_pool` too.

**A failover to a new primary.** After a failover that moves a DNS name or a
virtual IP, a connection still open to the old primary, now a standby,
answers every write with `25006` (`read_only_sql_transaction`) and every
ping with success, so nothing above would retire it. The first `25006` any
store in the process meets marks every connection opened before it: each
pool these stores open closes such a connection the next time it would hand
it out, and opens a new one, which resolves the name afresh. A statement
refused this way did not run, so the store runs it once more, counted with
`cause="read_only"`, and the error is `A2aError::unavailable` rather than
internal. A pool you build without `pool_options` does not retire its
connections this way.

**"Not now" errors.** An error a retry may get past (no connection free
before the pool's acquire timeout, a closed pool, a lost connection, a
serialization failure or deadlock, a lock or statement timeout, too many
connections, a server starting up or shutting down, a read-only server) is returned as
`A2aError::unavailable`; a full disk and any other error stay
`A2aError::internal`. What a client sees for each is under
[Implementing a store](./custom.md#what-a-store-error-answers).

**A turn's event writes.** While a turn runs, the handler writes each event
to the task's log and to the task. A write the store answers as unavailable
is made again after 50 ms, then twice as long each time up to 1 s, for up to
`HandlerLimits::store_write_retry` (30 s by default; set it with
`RequestHandlerBuilder::with_handler_limits(HandlerLimits::default().with_store_write_retry(…))`).
The events after it wait, so the log keeps their order; each retry is counted
with `cause="unavailable"`. A write that still fails is logged and counted and
its event is lost; a `store_write_retry` of zero writes each event once. During an outage sqlx
itself waits up to its acquire timeout (30 s) for a connection, so one write
can take about a minute at the defaults; set `store_write_retry` past the
longest failover you expect beyond that. The measurements behind these
numbers are in
[Running More Than One Replica](../../deployment/horizontal-scaling.md).
