<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Implementing a store

Implement `TaskStore` (and `PushConfigStore`) for a database the SDK does not ship a store for. This page covers the trait, what an error from it answers, a worked example, and the contract the handler relies on. A store that several replicas share has more to provide; see [Stores shared by replicas](./multi-tenant.md#stores-shared-by-replicas).

> **Cargo feature.** `PostgresPushConfigStore`, used below, needs the `postgres` feature: `a2a-protocol-sdk = { version = "0.17", features = ["postgres"] }`, or `a2a-protocol-server = { version = "0.17", features = ["postgres"] }` on its own.

## The `TaskStore` trait

The `TaskStore` trait defines how tasks are persisted:

```rust
# use std::future::Future;
# use std::pin::Pin;
# use a2a_protocol_sdk::types::error::A2aResult;
# use a2a_protocol_sdk::types::params::ListTasksParams;
# use a2a_protocol_sdk::types::responses::TaskListResponse;
# use a2a_protocol_sdk::types::task::{Task, TaskId};
pub trait TaskStore: Send + Sync + 'static {
    fn save<'a>(&'a self, task: &'a Task)
        -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>>;

    fn get<'a>(&'a self, id: &'a TaskId)
        -> Pin<Box<dyn Future<Output = A2aResult<Option<Task>>> + Send + 'a>>;

    fn list<'a>(&'a self, params: &'a ListTasksParams)
        -> Pin<Box<dyn Future<Output = A2aResult<TaskListResponse>> + Send + 'a>>;

    fn insert_if_absent<'a>(&'a self, task: &'a Task)
        -> Pin<Box<dyn Future<Output = A2aResult<bool>> + Send + 'a>>;

    fn delete<'a>(&'a self, id: &'a TaskId)
        -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>>;

    /// Returns the total number of tasks. Default returns 0.
    fn count<'a>(&'a self)
        -> Pin<Box<dyn Future<Output = A2aResult<u64>> + Send + 'a>> {
        Box::pin(async { Ok(0) })
    }

    // Further provided methods have defaults; see the API docs and the
    // capability summary below: durability, readiness health, fenced
    // idempotency keys, parked-task listing, delta saves, `isolates_tenants`,
    // `get_with_position`, `database`, an event log for stream resumption, and
    // `save_appending_history(task, messages, limit: HistoryLimit)`. A store
    // that overrides the last one trims with `limit.trim(&mut history)`, which
    // bounds the history by messages and by bytes.
}
# // The signatures above are the real trait's, and the five without defaults
# // (`save`, `get`, `list`, `insert_if_absent`, `delete`) are all it requires.
# struct Probe;
# impl a2a_protocol_sdk::server::store::TaskRepository for Probe {
#     fn save<'a>(&'a self, _: &'a Task) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> { Box::pin(async { Ok(()) }) }
#     fn get<'a>(&'a self, _: &'a TaskId) -> Pin<Box<dyn Future<Output = A2aResult<Option<Task>>> + Send + 'a>> { Box::pin(async { Ok(None) }) }
#     fn list<'a>(&'a self, _: &'a ListTasksParams) -> Pin<Box<dyn Future<Output = A2aResult<TaskListResponse>> + Send + 'a>> { Box::pin(async { Ok(TaskListResponse::new(vec![])) }) }
#     fn insert_if_absent<'a>(&'a self, _: &'a Task) -> Pin<Box<dyn Future<Output = A2aResult<bool>> + Send + 'a>> { Box::pin(async { Ok(true) }) }
#     fn delete<'a>(&'a self, _: &'a TaskId) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> { Box::pin(async { Ok(()) }) }
# }
# impl a2a_protocol_sdk::server::store::TaskStore for Probe {}
```

### Production-profile and wrapper capabilities

The five methods above are enough to compile, but `Profile::Production`,
`Profile::DurableProduction`, and `Profile::RegulatedData` check additional
provided methods — and any wrapper store that delegates to an inner `TaskStore`
must forward them:

- **Durability (`durability`, `is_process_local`)** — Defaults to
  `Durability::Unknown`, which `Profile::Production` and
  `Profile::DurableProduction` reject. A durable store returns
  `Durability::Persistent`.
- **Readiness (`health`, `health_verified`)** — `health()` defaults to calling
  `count()` (which defaults to `Ok(0)` without touching the backend), so
  `health_verified()` defaults to `false`. Override `health()` with a cheap
  write-capable check and return `true` from `health_verified()`, or production
  profiles reject the store.
- **Fenced idempotency (`supports_idempotency`, `binds_request_content`,
  `claim_idempotency_key_for`, `commit_idempotency_key`,
  `release_idempotency_key_for`)** — Production profiles require stores that
  honour idempotency keys to also bind request content (`binds_request_content`
  returns `true`) so reusing one key and message ID for a different body is
  refused. Fenced `Pending -> Committed` claims (`commit_idempotency_key` and
  `release_idempotency_key_for`) prevent a crash before the initial task write
  from orphaning the key until its TTL expires.
- **Halt support (`parked_tasks`, `lists_parked_tasks`)** — Required by
  `Profile::Production` so a fleet halt can reach and end tasks parked in
  `input-required` or `auth-required`.
- **Encryption at rest (`seals_content`)** — Returns `true` when the store
  seals task content before persistence (as `EncryptedTaskStore` does); checked
  by `Profile::RegulatedData`.
- **Metrics adoption (`adopt_metrics`)** — Called by
  `RequestHandlerBuilder::build` so store-level retries and event-log warnings
  report through the handler's `Metrics`.

## What a store error answers

An error a store returns answers the request: `A2aError::internal` as HTTP
`500` and gRPC `INTERNAL`, which tell a client not to retry. When a retry may
get past it, because the database is busy, has no free connection or is
restarting, return `A2aError::unavailable` instead: HTTP `503` with status
`UNAVAILABLE`, gRPC `UNAVAILABLE` (§3.3.2), which a client retries. The SQL
stores do. A send and a push config's creation answer `500` either way: a
client re-sends those on `503` as refused before any work began, and a store
failure can come after the executor ran.

An internal error's text does not reach the caller: it is answered
`internal error (reference …)`, and the text is logged under the reference
(feature `tracing`), unless the handler is built with
`expose_internal_errors()`. The SQL stores' errors are internal or
unavailable; an unavailable one's text, sqlx's, is sent as it is.

The handler makes a turn's event writes again while the store answers
unavailable, for up to `HandlerLimits::store_write_retry`
([PostgreSQL](./backends.md#when-the-connection-is-lost-or-the-database-is-busy)).
Every write it makes leaves the store as one would when made again (an
upsert, a compare-and-set, an append keyed by position), so a write that
applied before its answer was lost is not applied twice. A custom store
must keep that true of its own writes.

## A custom implementation

```rust
# use std::future::Future;
# use std::pin::Pin;
# use a2a_protocol_sdk::types::error::A2aResult;
# use a2a_protocol_sdk::types::params::ListTasksParams;
# use a2a_protocol_sdk::types::responses::TaskListResponse;
# use a2a_protocol_sdk::types::task::{Task, TaskId};
# use a2a_protocol_sdk::types::error::A2aError;
# use a2a_protocol_sdk::server::store::{TaskRepository, TaskStore};
struct PgJsonTaskStore {
    pool: sqlx::PgPool,
}

impl TaskRepository for PgJsonTaskStore {
    fn get<'a>(&'a self, id: &'a TaskId)
        -> Pin<Box<dyn Future<Output = A2aResult<Option<Task>>> + Send + 'a>>
    {
        Box::pin(async move {
            let data: Option<serde_json::Value> =
                sqlx::query_scalar("SELECT data FROM tasks WHERE id = $1")
                    .bind(id.as_ref())
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(|e| A2aError::internal(e.to_string()))?;

            data.map(serde_json::from_value)
                .transpose()
                .map_err(|e| A2aError::internal(format!("stored task does not parse: {e}")))
        })
    }

    // ... implement save, list, delete, insert_if_absent similarly
#     fn save<'a>(&'a self, _: &'a Task) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> { unimplemented!() }
#     fn list<'a>(&'a self, _: &'a ListTasksParams) -> Pin<Box<dyn Future<Output = A2aResult<TaskListResponse>> + Send + 'a>> { unimplemented!() }
#     fn insert_if_absent<'a>(&'a self, _: &'a Task) -> Pin<Box<dyn Future<Output = A2aResult<bool>> + Send + 'a>> { unimplemented!() }
#     fn delete<'a>(&'a self, _: &'a TaskId) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> { unimplemented!() }
}

impl TaskStore for PgJsonTaskStore {}
```

## Wiring custom stores

```rust,no_run
# fn card() -> a2a_protocol_types::agent_card::AgentCard {
#     use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
#     AgentCard::new("my-agent", "1.0.0", AgentInterface::jsonrpc("http://localhost:3000"))
#         .with_description("An example agent")
#         .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]))
#         .with_capabilities(AgentCapabilities::none().with_streaming(true))
# }
# use std::future::Future;
# use std::pin::Pin;
# use a2a_protocol_sdk::prelude::*;
# use a2a_protocol_sdk::types::task::TaskId;
# use a2a_protocol_sdk::server::store::{TaskRepository, TaskStore};
# struct MyExecutor;
# agent_executor!(MyExecutor, |_ctx, _queue| async { Ok(()) });
# struct PgJsonTaskStore { pool: sqlx::PgPool }
# impl TaskRepository for PgJsonTaskStore {
#     fn save<'a>(&'a self, _: &'a Task) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> { unimplemented!() }
#     fn get<'a>(&'a self, _: &'a TaskId) -> Pin<Box<dyn Future<Output = A2aResult<Option<Task>>> + Send + 'a>> { unimplemented!() }
#     fn list<'a>(&'a self, _: &'a ListTasksParams) -> Pin<Box<dyn Future<Output = A2aResult<TaskListResponse>> + Send + 'a>> { unimplemented!() }
#     fn insert_if_absent<'a>(&'a self, _: &'a Task) -> Pin<Box<dyn Future<Output = A2aResult<bool>> + Send + 'a>> { unimplemented!() }
#     fn delete<'a>(&'a self, _: &'a TaskId) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> { unimplemented!() }
# }
# impl TaskStore for PgJsonTaskStore {}
# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
# let executor = MyExecutor;
# let database_url = "postgres://user:pass@localhost/a2a";
use a2a_protocol_server::PostgresPushConfigStore;

let pool = sqlx::PgPool::connect(database_url).await?;
let handler = RequestHandlerBuilder::new(executor)
    .with_agent_card(card())
    .with_task_store(PgJsonTaskStore { pool })
    .with_push_config_store(PostgresPushConfigStore::new(database_url).await?)
    .build()?;
# Ok(())
# }
```

## Object safety

Both traits use `Pin<Box<dyn Future>>` return types for object safety. This allows the handler to store them as `Arc<dyn TaskStore>`.

## Pagination

The `list` method receives `ListTasksParams` with:
- `page_size` — Number of results per page. The handler refuses a value
  outside 1 to 100 before your store sees it, and an unset value lists 50. A
  store may cap it lower: `TaskStoreConfig::max_page_size` on
  `InMemoryTaskStore` and `with_max_page_size` on each SQL store (default
  `DEFAULT_MAX_PAGE_SIZE`, 1,000, so the cap binds only when set below 100)
- `page_token` — Opaque cursor for the next page
- Various filter fields

Your implementation should return a `TaskListResponse` with a `next_page_token`
if more results exist. Per spec §3.1.4, tasks **must** be returned
most-recently-updated first; the built-in stores order by last-update time
(descending) with a stable cursor, and a custom store should do the same so
pagination is deterministic across updates. The `page_token` is opaque — encode
whatever your ordering needs into it; treat a token you did not issue as an
empty page rather than scanning from the top.

## Concurrency

Both traits require `Send + Sync`, and every method takes `&self`. Use a
connection pool rather than a single connection: a query needs `&mut` access
to a connection, so a store holding one has to put it behind a lock, and every
call then waits for the one before it.

```rust
// Good — the pool hands each call its own connection
struct MyStore { pool: sqlx::PgPool }

// Compiles, but serializes every store call behind one connection
struct MySerialStore { conn: tokio::sync::Mutex<sqlx::PgConnection> }
# fn assert_send_sync<T: Send + Sync>() {}
# assert_send_sync::<MyStore>();
# assert_send_sync::<MySerialStore>();
```


## Push-config stores

A push-config store holds the webhook configurations clients register for their tasks. The SQL variants, and sealing the secrets a config carries, are covered in [Push config storage](../push-notifications/setup.md#push-config-storage).

### The `PushConfigStore` trait

The `PushConfigStore` trait manages push notification configurations:

```rust
# use std::future::Future;
# use std::pin::Pin;
# use a2a_protocol_sdk::types::error::A2aResult;
# use a2a_protocol_sdk::types::push::TaskPushNotificationConfig;
pub trait PushConfigStore: Send + Sync + 'static {
    fn set<'a>(&'a self, config: TaskPushNotificationConfig)
        -> Pin<Box<dyn Future<Output = A2aResult<TaskPushNotificationConfig>> + Send + 'a>>;

    fn get<'a>(&'a self, task_id: &'a str, id: &'a str)
        -> Pin<Box<dyn Future<Output = A2aResult<Option<TaskPushNotificationConfig>>> + Send + 'a>>;

    fn list<'a>(&'a self, task_id: &'a str)
        -> Pin<Box<dyn Future<Output = A2aResult<Vec<TaskPushNotificationConfig>>> + Send + 'a>>;

    fn delete<'a>(&'a self, task_id: &'a str, id: &'a str)
        -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>>;

    // Optional: fn isolates_tenants(&self) -> bool, false by default (see
    // Tenant-aware stores).
    //
    // Optional: fn is_process_local(&self) -> bool and fn durability(&self) -> Durability.
    // Custom persistent stores must override `durability()` to return
    // `Durability::Persistent` for `Profile::Production` and
    // `Profile::DurableProduction`; wrapper stores forward their inner store's.

    // Optional: total stored configs, counted against the handler's global
    // push-config ceiling. The default implementation returns `None`
    // (only the per-task cap is then enforced), so existing custom
    // implementations keep compiling unchanged.
    fn count(&self)
        -> Pin<Box<dyn Future<Output = A2aResult<Option<usize>>> + Send + '_>> {
        Box::pin(async { Ok(None) })
    }
}
# // The real trait requires exactly these four; this impl of it compiles.
# struct Probe;
# impl a2a_protocol_sdk::server::PushConfigStore for Probe {
#     fn set<'a>(&'a self, c: TaskPushNotificationConfig) -> Pin<Box<dyn Future<Output = A2aResult<TaskPushNotificationConfig>> + Send + 'a>> { Box::pin(async { Ok(c) }) }
#     fn get<'a>(&'a self, _: &'a str, _: &'a str) -> Pin<Box<dyn Future<Output = A2aResult<Option<TaskPushNotificationConfig>>> + Send + 'a>> { Box::pin(async { Ok(None) }) }
#     fn list<'a>(&'a self, _: &'a str) -> Pin<Box<dyn Future<Output = A2aResult<Vec<TaskPushNotificationConfig>>> + Send + 'a>> { Box::pin(async { Ok(vec![]) }) }
#     fn delete<'a>(&'a self, _: &'a str, _: &'a str) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> { Box::pin(async { Ok(()) }) }
# }
```

#### The per-task cap with several replicas

The handler enforces `max_push_configs_per_task` for every store, so a store
does not count for itself. Within one process it serializes check-then-act
writes on `(partition, PushConfig, task_id)` using a 256-stripe tenant-scoped
lock table bounded by `HandlerLimits::max_context_locks` (default 10,000,
returning `503 Overloaded` if saturated). It reads the task's configs under that
lock, stores the new config, then reads the task's configs again and withdraws
the new one (a `delete`, then the same "maximum" `InvalidParams`) if the task
is over the cap. Replicas sharing a store that create at once can therefore
both be refused, and a retry succeeds; they cannot both be admitted past the
cap. An update of an existing config is never withdrawn. A store that
implements `delete` correctly and answers `list` from the same data as `set`
gets this for free; one whose `list` lags its `set` (an eventually consistent
read replica) can miss the overshoot.

### `InMemoryPushConfigStore`

The default implementation stores configs in a `HashMap` with a secondary index for efficient per-task counting:

```rust,no_run
use a2a_protocol_sdk::server::InMemoryPushConfigStore;

let store = InMemoryPushConfigStore::new();
```

Features:
- Config IDs (a UUID is assigned when the config names none)
- Per-task config limits (prevents abuse) — uses a secondary index (`task_counts`) for O(1) per-task count lookups instead of scanning all keys
- Global config limit (`max_total_configs`, default 100,000) — prevents unbounded memory growth across all tasks
- Thread-safe access
