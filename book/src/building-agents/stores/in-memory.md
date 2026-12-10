<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# In-memory task store

`InMemoryTaskStore` is the default task store: nothing to set up, gone when the process exits. Use it for development, tests, and agents whose tasks need not outlive the process. This page covers its limits, eviction and the `TaskStoreConfig` that tunes it. For one partition per tenant or caller, see [Tenant-aware stores](./tenants.md).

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

### What capacity eviction will and will not take

In order: terminal tasks, oldest first; then, if that is not enough, the oldest tasks that are **working**. A task in `input-required` or `auth-required` is a person's pending decision and is **never** evicted by default, however old. Two things follow, and the second is the one to plan for:

- A working task evicted for room answers `GetTask` with task-not-found until its next event is saved. Each such eviction logs a warning (with the `tracing` feature) and is counted by `InMemoryTaskStore::live_evictions()`; a non-zero count means `max_capacity` is below the number of tasks in flight at once.
- When the store is at `max_capacity` and **every** task in it is parked, a new task is refused with a temporary error (HTTP `503`, gRPC `UNAVAILABLE`, "task store full: every task is waiting for input or authorization") instead of an old one being evicted. `task_ttl` expires only terminal tasks, so by default a parked task whose client never comes back stays until it is answered, cancelled or deleted, and enough of them stop the store taking work until they are. If you prefer expiring abandoned parked tasks over refusing new work, opt in with `TaskStoreConfig::with_parked_task_ttl(ttl)`: once a parked task's last write is older than `ttl`, TTL sweeps remove it (and capacity eviction treats it like an expired terminal task), counting each removal in `InMemoryTaskStore::parked_evictions()`. Otherwise size `max_capacity` above the number of tasks that can be parked at once, cancel or delete abandoned tasks explicitly, or use `SqliteTaskStore` or `PostgresTaskStore`, which hold what is written to them.

## `TaskStoreConfig` fields

**`TaskStoreConfig` configures `InMemoryTaskStore` only.** The SQL stores take
a connection URL, not a config — `max_capacity`, `task_ttl`, `parked_task_ttl`
and `eviction_interval` have no meaning for them (the database holds the rows,
and retention is `purge_expired`; see
[Retention, Erasure and Audit](./retention.md)). Each SQL store configures its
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

### `eviction_interval` is a tail-latency knob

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
