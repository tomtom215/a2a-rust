<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Push-config stores

A push-config store holds the webhook configurations clients register for their tasks. The SQL variants, and sealing the secrets a config carries, are covered in [Push config storage](../push-notifications/storage.md).

## The `PushConfigStore` trait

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

### The per-task cap with several replicas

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

## `InMemoryPushConfigStore`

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
