<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Tenants, replicas & retention

Tenant partitioning, multi-replica store coordination, retention sweeps, and data erasure.

## Tenant-aware stores

A tenant-aware store keeps one partition per tenant, and per caller when the handler isolates callers. Behind an authenticating interceptor the handler requires one.

### Stores behind an authenticating interceptor

Behind an authenticating interceptor the handler gives each identified
caller its own partition (spec §13.1), and `build()` refuses any custom task
store or push-config store that does not partition by tenant (`isolates_tenants() == false`).
All six built-in stores (`InMemoryTaskStore`, `SqliteTaskStore`, `PostgresTaskStore`,
and the three `PushConfigStore` backends) partition natively by `TenantContext::partition()`,
or you may call `RequestHandlerBuilder::share_tasks_across_callers()` to keep one set
of records per tenant. Left unset, both default to the in-memory
stores, whose per-partition capacity (`with_task_store_config`, 10,000 tasks by
default) applies per caller. See
[Multi-Tenancy](../../deployment/multi-tenancy.md#callers-within-one-tenant).

### `InMemoryTaskStore`

`InMemoryTaskStore` provides native tenant isolation using `tokio::task_local!` with a zero-lock fast path for the default single-tenant partition `""`:

```rust
# use a2a_protocol_sdk::types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};
# #[tokio::main]
# async fn main() -> () {
# let task_id = TaskId::new("task-1");
# let task = Task::new(task_id.clone(), ContextId::new("ctx-1"), TaskStatus::new(TaskState::Submitted));
use a2a_protocol_server::store::{InMemoryTaskStore, TaskRepository, TenantContext};
use std::sync::Arc;

let store = Arc::new(InMemoryTaskStore::new());

// Each tenant gets an independent store instance.
// Use TenantContext::scope() to set the active tenant:
TenantContext::scope("tenant-alpha".to_string(), {
    let store = store.clone();
    async move {
        store.save(&task).await.unwrap();
    }
}).await;

// Tasks saved under one tenant are invisible to others:
TenantContext::scope("tenant-beta".to_string(), {
    let store = store.clone();
    async move {
        let result = store.get(&task_id).await.unwrap();
        assert!(result.is_none()); // tenant-beta can't see tenant-alpha's task
    }
}).await;

// Track tenant count for capacity monitoring:
let count = store.tenant_count().await;
# }
```

The `TenantContext::scope()` pattern uses `tokio::task_local!` to thread the tenant ID through the async call stack without passing it as a parameter. The `RequestHandler` sets the tenant scope for every request from `params.tenant`, or from the `TenantResolver` when one is configured (the resolver's tenant wins, and a different `params.tenant` is refused).

Configure capacity bounds across partitions with `TenantStoreConfig` (passed to
`InMemoryTaskStore::with_tenant_config`): `max_tenants` caps the number of
distinct partitions (default 1,000), `max_total_tasks` caps tasks held across
every partition together (default `None`), `with_tenant_override` customizes
`TaskStoreConfig` for a specific tenant, and `prune_empty_tenants()` reclaims
partitions whose task count has dropped to zero.

### `SqliteTaskStore` (`sqlite` feature)

For persistent multi-tenant storage on a single host, enable the `sqlite` feature:

```rust,no_run
# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
use a2a_protocol_server::store::SqliteTaskStore;

let store = SqliteTaskStore::new("sqlite:tasks.db").await?;
# Ok(())
# }
```

This store reads the tenant from `TenantContext` and stores it in a
`tenant_id` column (under caller isolation, both tenant and caller), keeping
data in a local SQLite database file so tenant state survives restarts on a
single host. Because SQLite is a local-file database (avoid network filesystems
such as NFS), multi-instance or multi-host deployments should use
`PostgresTaskStore` below.

### `PostgresTaskStore` (`postgres` feature)

For multi-tenant production fleets spanning multiple server instances, enable
the `postgres` feature and pair `PostgresTaskStore` (storing rows in
`tenant_tasks` and normalized history in `a2a_tenant_task_messages`) with
`PostgresPushConfigStore`:

```rust,no_run
# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
use a2a_protocol_server::push::PostgresPushConfigStore;
use a2a_protocol_server::store::{LogListen, PostgresTaskStore};

let url = "postgres://user:pass@localhost/a2a";
let task_store = PostgresTaskStore::new_with_pool_size(url, 11)
    .await?
    .with_log_notifications(LogListen::Pool);
let push_store = PostgresPushConfigStore::new(url).await?;
# let _ = (task_store, push_store);
# Ok(())
# }
```

Use `PostgresTaskStore::new(url)` for the default 10-connection pool
or `new_with_pool_size(url, size)` to tune pool capacity. Calling
`with_log_notifications` enables partition-scoped 64-shard `LISTEN`/`NOTIFY`
wakeups for `SubscribeToTask` (use `LogListen::Direct(direct_pg_url)` behind a
transaction-mode pooler such as PgBouncer; see
[Event-log notifications](./backends.md#event-log-notifications)).

> **Note:** `InMemoryPushConfigStore`, `SqlitePushConfigStore`, and `PostgresPushConfigStore` all provide matching native tenant isolation for push notification config storage.

### Partitioning a custom store

Tenant isolation uses `tokio::task_local!` via `TenantContext::scope()`, not method parameters. If you implement a custom store that partitions by tenant, key by `TenantContext::partition()` (the tenant, plus the caller when the handler isolates callers), and override `isolates_tenants()` to return `true` on both `TaskRepository` and `PushConfigStore`. A store that leaves it `false` makes the handler refuse every request that names a tenant (unless the builder was told `accept_unisolated_tenants()`), and `build()` refuse the store behind an authenticating interceptor. A wrapper store must forward it.

## Stores shared by replicas

When several replicas share one store, the store does more than hold rows: it keeps a cancelled task cancelled, tells a subscriber which events a stored task already reflects, and lets one replica at a time run a task's turn. The bundled SQL stores provide all three. Read this page to understand them, or to give a custom store the same guarantees. The deployment side is in [Running More Than One Replica](../../deployment/horizontal-scaling.md).

### Terminal states are final

Every store shipped here refuses a write — `save` or any of the delta
methods — that would move a stored `Completed`, `Failed`, `Canceled` or
`Rejected` task to a different state, and applies the check inside the write
itself: a `WHERE` condition on the SQL `UPDATE` or upsert, the write lock for
the in-memory stores. Re-writing the same terminal state is allowed. The
refusal is an `UnsupportedOperation` error carrying a `TerminalStateConflict`,
and the server reacts to it: `CancelTask` answers `TaskNotCancelable`, and the
event processors adopt the stored state and cancel the local executor.

This is what makes a `CancelTask` on one replica stick against an executor
still running on another (see
[Running More Than One Replica](../../deployment/horizontal-scaling.md)). A custom
store does not get it for free. To give the same guarantee, apply
`store::refuses_write(stored, written)` atomically with each write, and report
a refusal with `TerminalStateConflict::into_error`. A read followed by a write
is not enough — that is the race the rule exists to close.

### The log position a stored task reflects

A `SubscribeToTask` on a replica with no live queue for the task starts from
the stored task and replays the task's event log after the position that task
reflects. A processor logs each event before it stores the state the event
leads to, so on another replica the log's end can be one event ahead of the
stored task. Only the store can say which events a stored task already holds:
`TaskStore::get_with_position` returns the task and that position, read
together.

Every store shipped here keeps it. The processors run each event's writes
inside `store::AppliedPosition::scope(seq, …)`; a store reads
`AppliedPosition::current()` in each write method and stores it in the same
atomic write (the SQL stores' `applied_seq` column), keeping the stored value
when it is `None`. A write outside a scope, such as the send path's history
append, changes no logged event's effect, so it keeps the stored position.

Two cases it does not cover. A write that read the task before another
replica's write landed and saved over it keeps that write's position while
losing its effect; that lost update predates the position, and turn claims
(below) are what prevent it. And a replica on
an earlier release does not write the position, so during a rolling upgrade a
subscriber can receive events its snapshot already holds a second time.
Duplicates, not losses, and they stop once every replica runs a release that
writes `applied_seq` (0.16+).

A custom store that keeps a log should do the same, and override
`get_with_position` to read the task and its position together. One that does
not keeps the trait's default, no position, and a subscription falls back to
reading the log's end and then the task, which can lose the one event another
replica has logged and not yet stored, or repeat one it logged and stored
between the two reads.

On PostgreSQL, opt into cross-replica wakeups with
`with_log_notifications(LogListen::Pool | LogListen::Direct(url))`: every
`append_event` and terminal status transition emits `pg_notify` on 64 sharded
channels (`a2a_task_log_0`..`a2a_task_log_63`), and each replica lazily
`LISTEN`s only on shards with active `SubscribeToTask` waiters and debounces
`UNLISTEN` when idle (see
[Event-log notifications](./backends.md#event-log-notifications),
including `LogListen::Direct` behind PgBouncer).

The SQL stores add the column themselves: migration 8 (`SQLite`) and 7
(`PostgreSQL`) for `with_migrations`, and `from_pool` for a database an earlier
version created.

### Turn claims: one replica at a time per task

Several replicas sharing a store must not run one task at once, and a
replica that stalled must not write over the turn that another replica took
over meanwhile ([Running More Than One Replica](../../deployment/horizontal-scaling/turn-claims.md#one-turn-of-a-task-at-a-time-on-whichever-replica)).
The handler handles the first with a claim per turn, taken from
`TaskStore::turn_claims`, and needs the store for the second.

The SQL stores provide both. A custom store that several replicas share
should:

1. **Override `turn_claims`** to return a `store::TurnClaimStore` over storage
   every replica shares, and in the same database as its tasks, since the
   second step reads it. `PostgresTurnClaims::from_pool` and
   `SqliteTurnClaims::from_pool` are there to reuse when the store already
   runs on one of those. One of your own must renew only the tokens
   `renew` names, never every claim of the owner: a claim the handler no
   longer tracks has to expire.
2. **Fence every task write and event-log append.** Read
   `store::claim::current_fence()` at the start of each write method, before
   anything is spawned (it is a task-local, like the tenant). When it is
   `Some(token)`, make the write conditional, in the same atomic step, on that
   token still holding a claim **for that task** (the PostgreSQL stores add
   `EXISTS (SELECT 1 FROM a2a_task_claims c WHERE c.token = $n AND c.task_id = $task FOR KEY SHARE)`
   to the statement; SQLite uses the same `c.token = ?n AND c.task_id = ?task`
   predicate without `FOR KEY SHARE`). Scoping the fence to both `token` and
   `task_id` ensures a claim held for one task can never authorize writes to
   another. When the fence refuses a write, return
   `ClaimLost::new(task_id).into_error()`. A write with no fence (a
   `CancelTask`, which must win wherever the task runs) is not checked. On a
   database whose statements read a snapshot taken when they start
   (PostgreSQL's READ COMMITTED), locking the claim row with `FOR KEY SHARE`
   prevents a write that waited on the task row through a takeover from passing
   on the claim as it was.

#### Scaling turn claims and reaping on PostgreSQL

On PostgreSQL (Migration 13), `PostgresTurnClaims` amortizes liveness renewals
through `a2a_replica_heartbeats` (one row per live replica, marked by
`heartbeat_managed` on `a2a_task_claims`): steady-state renewal costs `O(R)`
writes/sec across the fleet rather than `O(N)` per-task claim updates.
Handed-off tasks are tracked via a stored generated column `hand_off_until`
with a partial index so the reaper never scans or decompresses `TOASTed`
`tasks.data` JSONB blobs. When a replica crashes, the claim reaper claims
abandoned tasks with `FOR UPDATE SKIP LOCKED` in batches of 256 across 32
concurrent workers, draining full batches back-to-back (up to 64 batches per
tick) so thousands of orphaned tasks recover in seconds rather than waiting a
full claim TTL between batches.

A store that takes the default, `None`, gets neither: the handler takes no
claims and refuses a second send to a running task only within its own
process. That is right for a store one process uses; with several replicas,
route every turn of a task to one of them. The guard that keeps a replica of
an earlier release off a task during a rolling upgrade
([Running More Than One Replica](../../deployment/horizontal-scaling.md#upgrading-a-fleet-from-015-to-016))
belongs to the bundled PostgreSQL stores; a custom store's own upgrade is its
own. `with_turn_claims` on the builder
supplies claims for a store that does not provide them, but the fence is still
the store's to apply. A wrapper that forwards to another store must forward
`turn_claims`.

The SQL stores create and evolve the claims tables themselves: migration 9
(`SQLite`) and migrations 8 (claims table) and 13 (replica heartbeats and
`hand_off_until`, `PostgreSQL`) for `with_migrations`, and `from_pool`
otherwise.

## Retention, erasure and audit

What the stores keep, how to delete what you no longer may keep, and what the audit trail records about it.

The in-memory store forgets: terminal tasks expire after `task_ttl` (one hour by
default). The SQL stores keep every task until you say otherwise. Call
`purge_expired(&RetentionPolicy::new(max_age))` on a concrete store from your
own scheduler. By default it deletes only terminal tasks (`Completed`, `Failed`,
`Canceled`, and `Rejected`) and expired idempotency keys
(`RetentionPolicy::with_idempotency_key_max_age`, default 24 h, floored at the
retained task age so keys always outlive their tasks), in batches, and is safe
to run from several replicas
([Running More Than One Replica](../../deployment/horizontal-scaling.md)). To
also delete abandoned parked tasks (`InputRequired` and `AuthRequired` with no
live turn claim), opt in with `RetentionPolicy::with_parked_max_age(max_age)`;
deleted parked tasks are reported in `PurgeReport::parked_tasks_deleted`.

A task that runs for a long time also grows its event log for as long as it
runs: those rows go only when the finished task is purged. With
`.with_max_events_per_live_task(Some(n))` the same sweep compacts each live
task's log to its newest `n` events, dropping only events the stored task
already reflects (ADR 0047). A subscriber that asks to resume from a dropped
position receives the task's snapshot instead, as a subscriber that fell
behind does, never a replay with a silent gap. The in-memory store bounds its
logs itself (`TaskStoreConfig::max_events_per_task`).

The tenant-aware stores also have `erase_caller(identity)`, which removes a
caller's partitions with their tasks, logged events and idempotency keys (the
push-config stores, its webhooks); the SQL stores do it in one transaction.
`migrate_caller_keys(map)` (SQLite and PostgreSQL, task and push-config stores)
moves partitions stored under the bare caller names earlier releases used to
`bearer:<label>`, `api-key:<label>` or `jwt:<issuer>:<sub>`; run it once per
store before serving 0.15
([Upgrading](../../reference/upgrading/0.14-to-0.15.md#authentication-and-caller-isolation)).

With `audit`, a task deleted through the audited task store is recorded in the
hash chain. Multi-replica deployments can avoid cross-replica chain contention
by sharding per replica with `AuditLog::with_replica_id` (verifiable across
replicas via `AuditLog::verify_logical` and summarized with
`merkle_checkpoint`), and can back outages of the primary audit store with a
bounded disk WAL fallback spool (`AuditWalSpool` / `AuditWalConfig`).
`purge_expired` and `erase_caller` are calls you make outside any request, so
you report what they returned yourself
([Audit Trail](../../compliance/audit.md#erasure-of-tasks-is-on-record-too)).
With `encryption`, `store::encrypted::EncryptedTaskStore` seals the parts of a
task's history, status message and artifacts before they reach the wrapped
store, using a `ContentCipher` such as the built-in
`store::encrypted::Aes256GcmCipher` (which also seals SQL push configs and push
outbox payloads).
