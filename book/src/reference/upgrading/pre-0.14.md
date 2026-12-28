<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Earlier Releases (0.3 to 0.14)

Part of [Upgrading Between Minor Versions](../upgrading.md). Condensed migration notes for historical minor boundaries prior to 0.14. For detailed commit-by-commit entries, see [Changelog](../changelog.md) and [Releases 0.2 to 0.6](../changelog/older.md).

## 0.13 → 0.14

- **`tracing` is a default feature:** Enabled by default on `a2a-protocol-client`, `a2a-protocol-server`, and `a2a-protocol-sdk` (opt out with `default-features = false`).
- **`default-features = false` on `a2a-protocol-sdk`:** No longer activates `tls-rustls`; opt back in explicitly if you disable default features.
- **Uniform disconnect & auth error mapping:** Dropped peers map consistently across bindings, and gRPC `UNAUTHENTICATED` / `PERMISSION_DENIED` align with HTTP `401` / `403`.
- **Card interface selection:** `ClientBuilder::from_card` refuses cards with no interface for protocol major version `1`.
- **Graceful shutdown ordering:** Shutdown cancels and drains in-flight tasks before draining open HTTP connections.
- **Terminal task immutability:** Shipped `TaskStore` implementations refuse transitions out of terminal states (`Completed`, `Failed`, `Canceled`, `Rejected`).

## 0.12 → 0.13

- **`RequestContext` is `#[non_exhaustive]` and gains `call_context`:** Avoid exhaustive pattern matches or struct literals on `RequestContext`; inspect request metadata through `ctx.call_context`.
- **`EventQueueReader::read` yields `StreamEvent`:** Unwrap or match `StreamEvent` instead of a bare `StreamResponse` to access log sequence IDs for `Last-Event-ID` resumption.
- **Field and type adjustments:**
  - `PurgeReport::journal_orphans_deleted` renamed to `orphan_rows_deleted`.
  - `IdempotencyClaim`, `KeyError`, `RetentionPolicy`, and `PurgeReport` marked `#[non_exhaustive]`.
  - `FailureClass::ALL` changed to a slice (`&[FailureClass]`).
- **Signed card & ingress rules:** `RequestHandlerBuilder::build()` refuses a pre-signed card it would have to edit; keyed `SendMessage` retries only run when the peer advertises `IDEMPOTENCY_EXTENSION_URI`; `message.id` is validated at ingress.

## 0.11 → 0.12

- **Configuration structs marked `#[non_exhaustive]`:** Fifteen configuration structs (including `HandlerLimits`, `TaskStoreConfig`, `DispatchConfig`, `GrpcConfig`, `GrpcTransportConfig`, `RetryPolicy`, `RateLimitConfig`, and `PushRetryPolicy`) became `#[non_exhaustive]`. Construct them with `::default()` / `::new(...)` and `with_*` setters rather than struct literals.
- **`HandlerLimits` & client WebSocket limits:** `HandlerLimits` gained per-artifact and push-config ceilings; `WebSocketTransportConfig` gained `max_pending_requests`; `ClientError` gained `TooManyPendingRequests { limit }`.
- **`InMemoryQueueWriter`:** No longer implements `UnwindSafe` / `RefUnwindSafe`.

```rust
use a2a_protocol_server::HandlerLimits;

let limits = HandlerLimits::default()
    .with_max_artifacts_per_task(500)
    .with_max_metadata_size(512 * 1024);
# let _ = limits;
```

## 0.10 → 0.11

- **Six §5.4 error mappings corrected:** HTTP status codes and gRPC codes for A2A error variants were aligned to A2A v1.0.1 §5.4 (update any gateway rules or tests asserting earlier status codes).
- **Push notification `Content-Type`:** Outbound webhook deliveries send `application/a2a+json`.
- **WebSocket binding URI:** Advertise the custom WebSocket binding using `WEBSOCKET_BINDING_URI` (`https://a2a-rust.com/bindings/websocket/v1`).

## 0.9 → 0.10

- **`TenantLimits::max_stored_tasks` deprecated** (and removed in 0.15): configure per-tenant limits via `TenantAwareInMemoryTaskStore::with_tenant_override`.

## 0.8 → 0.9

- **`executor_timeout` defaults to 1 hour:** Long-running executors that previously ran unbounded now time out after `DEFAULT_EXECUTOR_TIMEOUT` (3,600 s); override with `with_executor_timeout` or opt out with `without_executor_timeout()`.
- **`shutdown()` / `shutdown_with_timeout()` return `ShutdownReport`:** Inspect or bind the returned `ShutdownReport` instead of `()`.

## 0.7 → 0.8

- **Legacy gRPC JSON tunnel removed:** `grpc-legacy-json` feature and the JSON-tunnel gRPC service were removed; upgrade servers to canonical `lf.a2a.v1.A2AService` protobuf gRPC before upgrading 0.6 clients.
- **Removed deprecated setters & CORS header:** `with_event_queue_write_timeout`, `with_write_timeout`, and the bare `a2a-notification-token` default CORS header were removed.
- **v1.0 Agent Card wire shape:** `AgentCard.url` is no longer emitted (use `supportedInterfaces`), and `AgentCard.securitySchemes` uses the v1.0 oneof wire shape.

## 0.6 → 0.7

- **`JsonRpcRequest.id` is `JsonRpcRequestId`:** Three-state enum (`String`, `Number`, `Null`) replacing `Option<Value>`.
- **Optional fields:** `AuthenticationInfo.credentials` and `TaskPushNotificationConfig::task_id` became `Option<String>`.
- **Stricter parsing:** Malformed JSON-RPC IDs, unknown enum values, and missing required fields are rejected at deserialization.

## Before 0.7

For `0.3 → 0.4`, `0.4 → 0.5`, and `0.5 → 0.6`, the `### Breaking Changes` sections in [Releases 0.2 to 0.6](../changelog/older.md) are the migration reference:

- **0.5 → 0.6:** Adopted A2A v1.0 wire field renames (`supportedInterfaces`, `protocolBinding`, `SendMessage` method names, `ROLE_USER` / `TASK_STATE_*` SCREAMING_SNAKE_CASE enums) and replaced ad-hoc transport builders with `ClientBuilder` / `RequestHandlerBuilder`.
- **0.4 → 0.5:** Raised default event queue capacity from 64 to 256 and tightened task state transition checks.
- **0.3 → 0.4:** Split wire types, client, and server into separate workspace crates beneath `a2a-protocol-sdk`.
