<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Configuration Reference

Scannable reference of configuration structs, builder options, and defaults across `a2a-rust`. Every defaults table below is verified automatically against the live `Default` implementations by `sdk_e2e::book_defaults`. For feature flags across all crates, see [Installation: Feature Flags](../getting-started/installation.md#feature-flags).

## Server Configuration

### RequestHandlerBuilder

| Option | Type | Default | Description |
|--------|------|---------|-------------|
| `with_agent_card` | `AgentCard` | Required | Public discovery card served at `/.well-known/agent-card.json` |
| `with_extended_agent_card` | `AgentCard` | None | Authenticated extended card for `GetExtendedAgentCard` (§3.1.11, §13.3) |
| `with_extended_card_provider` | `impl ExtendedCardProvider` | None | Per-caller dynamic extended card selector |
| `without_agent_card()` | — | — | Build without a public card (internal/non-public handlers) |
| `with_task_store` | `impl TaskStore` | `InMemoryTaskStore` (tenant-aware under caller isolation) | Custom task storage backend |
| `with_task_store_config` | `TaskStoreConfig` | 1hr TTL, 10k capacity | TTL and capacity for default in-memory store (per caller partition) |
| `with_push_config_store` | `impl PushConfigStore` | `InMemoryPushConfigStore` (tenant-aware when task store is) | Custom push-config storage backend |
| `with_push_sender` | `impl PushSender` | None | Webhook delivery sender (required when card declares `pushNotifications`) |
| `with_interceptor` | `impl ServerInterceptor` | Empty chain | Server middleware chain |
| `isolate_tasks_by_caller()` | — | On with authenticator | Partition tasks per authenticated caller and refuse anonymous calls |
| `share_tasks_across_callers()` | — | Off | Share tasks among callers within a tenant |
| `with_executor_timeout` | `Duration` | 1 hour | Max executor runtime (`DEFAULT_EXECUTOR_TIMEOUT`); disable with `without_executor_timeout()` |
| `with_event_queue_capacity` | `usize` | 256 | Bounded broadcast ring capacity per task queue (lagged readers catch up from log) |
| `with_max_event_size` | `usize` | 16 MiB | Maximum serialized SSE event size |
| `with_max_concurrent_streams` | `usize` | 1,024 | Concurrent active task queues (blocking or streaming); pass `usize::MAX` to disable |
| `with_admission` | `Admission` | None (refuse-only) | Bounded admission queue with per-tenant reservations and priority classes (ADR 0045) |
| `with_load_reporting()` | — | Off | Serve `GET /load` and emit `endpoint-load-metrics` headers (ADR 0046) |
| `with_metrics` | `impl Metrics` | `OtelMetrics` (`otel` default) / `NoopMetrics` | Primary handler metrics observer |
| `with_additional_metrics` | `impl Metrics` | — | Add a secondary metrics observer while keeping the default |
| `with_handler_limits` | `HandlerLimits` | See below | Validation, push-fairness, subscriber, and store-retry bounds |
| `allow_undeclared_input_modes()` | — | Off | Accept part media types not listed in the card's `defaultInputModes` |
| `with_tenant_resolver` | `impl TenantResolver` | None (single-tenant) | Derives request tenant for store partitioning and per-tenant limits |
| `require_resolved_tenant()` | — | Off | Refuse requests with no resolved tenant instead of using `""` |
| `accept_unisolated_tenants()` | — | Off | Allow tenant-bearing requests against stores whose `isolates_tenants()` is `false` |
| `with_tenant_config` | `PerTenantConfig` | None | Per-tenant concurrency, timeout, queue capacity, and rate-limit overrides |
| `allow_unauthenticated_extended_card()` | — | Off | Serve `GetExtendedAgentCard` without an authenticating interceptor |
| `authenticated_upstream()` | — | Off | Accept a card with `securityRequirements` when an upstream gateway authenticates |
| `refuse_private_file_urls()` | — | **On** (`true`) | Block file-part URLs targeting private, loopback, or link-local networks |
| `allow_private_file_urls()` | — | Off | Opt out of private file-URL blocking on trusted private networks |
| `with_profile` | `Profile` | None | Composable startup guardrails (`Production`, `DurableProduction`, `MultiTenant`, `Auditable`, `RegulatedData`, `LocalDevelopment`) |
| `with_steering` | `SteeringConfig` | None (off) | Enable mid-turn task steering (default inbox 16 messages, 64 KiB max; ADR 0036) |
| `with_audit` | `Arc<AuditLog>` | None | Tamper-evident per-tenant SHA-256 hash-chained audit trail (`audit` feature; ADR 0015) |
| `with_approval_gate` | `ApprovalGate` | None | Authenticated human approval gate with optional quorum |
| `with_halt_store` | `impl HaltStore` | None | Persist and propagate `RequestHandler::halt` across replicas (ADR 0019) |
| `with_halt_poll_interval` | `Duration` | 1s | Polling cadence for `HaltStore` (`DEFAULT_HALT_POLL_INTERVAL`; non-zero) |
| `with_lease_store` | `impl LeaseStore` | None | Track and expire delegated task and group leases across replicas (ADR 0020) |
| `with_max_lease_ttl` | `Duration` | 1 hour | Upper bound on client-requested lease TTL (`DEFAULT_MAX_LEASE_TTL`) |
| `with_turn_claims` / `without_turn_claims()` | `impl TurnClaimStore` | From store | Fence multi-replica execution of one task (SQL stores provide claims automatically) |
| `with_turn_claim_timing` | `(Duration, Duration)` | 15s TTL / 1s renewal | Turn-claim lease TTL and renewal cadence |
| `with_replica_name` | `impl Into<String>` | `HOSTNAME` (or `"replica"`) | Replica identifier in turn claims (PID + random suffix appended) |
| `with_push_outbox` | `Arc<dyn PushOutbox>` | None | Durable at-least-once push outbox (ADR 0037) |
| `with_content_signer` | `ContentSigner` | None | Sign served artifacts, status messages, and direct replies (`signing`; ADR 0027) |
| `with_content_keys` / `require_signed_content()` | `Jwks` | None / Off | Verify inbound provenance signatures (`signing`); optionally reject unsigned messages |
| `with_inbound_trace_policy` | `InboundTracePolicy` | `Continue` | Untrusted inbound `traceparent` handling (`Continue`, `Restart`, or `Drop`) |
| `expose_internal_errors()` | — | Off | Send raw internal error messages instead of redacting with a log reference |

**Notes:**
- See [Multi-Tenancy](../deployment/multi-tenancy.md#callers-within-one-tenant) for caller-isolation partition semantics and [Admission Gate](../deployment/multi-tenancy.md#reserving-capacity-queueing-and-priority-the-admission-gate) for `with_admission` constraints (capacity must be `1..=max_concurrent_streams`).
- See [Health Checks](../deployment/health-checks.md#load-for-balancers) for `with_load_reporting()`.

### HandlerLimits

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `max_id_length` | `usize` | 1,024 | Maximum task or context ID length (must be > 0) |
| `max_metadata_size` | `usize` | 1 MiB | Maximum serialized metadata size (must be > 0) |
| `max_cancellation_tokens` | `usize` | 10,000 | Stale cancellation-token sweep threshold (live tokens are never evicted) |
| `max_token_age` | `Duration` | 1 hour | Eviction age for finished cancellation tokens |
| `push_delivery_timeout` | `Duration` | 30s | Per-webhook delivery timeout including retries (must be > 0) |
| `push_delivery_budget` | `Duration` | 30s | Overall event delivery budget across all registered webhooks |
| `push_queue_capacity` | `usize` | 1024 | Queued push deliveries behind the active one per task (`0` → `1`) |
| `push_suspend_after` | `usize` | 5 | Consecutive failures before suspending a webhook (`0` disables) |
| `push_suspend_for` | `Duration` | 30s | Initial webhook suspension backoff (doubles up to 32× on failed probes) |
| `push_remove_gone` | `bool` | `true` | Delete push config automatically when webhook answers `410 Gone` |
| `push_max_in_flight` | `usize` | 512 | Global in-flight webhook delivery semaphore (`0` → `1`) |
| `push_max_in_flight_per_host` | `usize` | 64 | In-flight webhook deliveries per destination host/IP (`0` → `1`) |
| `push_max_in_flight_per_partition` | `usize` | 256 | In-flight webhook deliveries per tenant/caller partition (`0` → `1`) |
| `push_outbox_max_age` | `Duration` | 24 hours | Max age before an undelivered outbox entry expires |
| `push_outbox_backoff_max` | `Duration` | 1 hour | Max retry backoff for durable push outbox deliveries |
| `executor_drain_timeout` | `Duration` | 5s | Wait for queue close after executor return or parked-turn handoff |
| `max_artifacts_per_task` | `usize` | 1,000 | Maximum artifacts per task (prevents O(n²) growth) |
| `max_context_locks` | `usize` | 10,000 | Sharded active per-key lock cap (fails closed with `503 Overloaded`) |
| `max_push_configs_per_task` | `usize` | 100 | Maximum push configs per task across all store backends |
| `max_parts_per_artifact` | `usize` | 10,000 | Maximum parts accumulated in a single artifact |
| `max_total_push_configs` | `usize` | 100,000 | Global push-config ceiling across all tasks |
| `subscribe_reattach_interval` | `Duration` | 250ms | Initial polling interval for idle `SubscribeToTask` streams between turns |
| `subscribe_reattach_max_interval` | `Duration` | 4s | Max backoff interval for idle `SubscribeToTask` polling |
| `subscribe_max_idle` | `Option<Duration>` | none | Optional idle timeout closing a parked `SubscribeToTask` stream |
| `max_subscribers_per_task` | `usize` | 256 | Max concurrent `SubscribeToTask` streams per task (ADR 0044) |
| `max_subscribers` | `usize` | 10,000 | Max concurrent `SubscribeToTask` streams across the handler |
| `hand_off_window` | `Duration` | 600s | Grace window before the reaper fails a turn handed off on shutdown (ADR 0054) |
| `subscribe_replay_limit` | `usize` | 1,000 | Max events per event-log read page during replay or catch-up |
| `final_task_snapshot` | `bool` | `false` | Emit a final `Task` snapshot frame after terminal stream status (§11.7) |
| `subscribe_replay_catchup` | `Duration` | 2s | Wait for event log to catch up with broadcast during resumption (`0` disables) |
| `max_buffered_event_bytes` | `Option<usize>` | `None` | Global byte cap across live event queues; refuses new turns below 10% free (ADR 0047) |
| `saturation_readiness` | `Option<(u8, u8)>` | `None` | `(unready_at, ready_at)` % hysteresis for `/ready` returning `503 saturated` (ADR 0046) |
| `store_write_retry` | `Duration` | 30s | Retry window (50 ms → 1 s backoff) for transient store write errors (`0` writes once) |
| `terminal_confirmation` | `TerminalConfirmation` | `Required` | Require store confirmation before emitting terminal stream events (`Required` vs `BestEffort`) |
| `long_poll_timeout` | `Duration` | 30s | Maximum wait for `GetTask` long-poll (`currentGeneration`) before returning current state |

**Notes:**
- **Build-time validation:** `max_id_length`, `max_metadata_size`, and `push_delivery_timeout` must be non-zero; see [Build-Time Validation](../building-agents/handler/configuration.md#build-time-validation).
- **Push fairness:** `push_max_in_flight`, `push_max_in_flight_per_host`, and `push_max_in_flight_per_partition` queue excess deliveries up to `push_delivery_timeout` (wait time does not consume the HTTP delivery timeout; ungranted deliveries are counted as `throttled`). Terminal or interrupted status deliveries are never dropped from a full `push_queue_capacity` lane and bypass webhook suspension.
- **Stream wakeups & terminal confirmation:** With PostgreSQL `with_log_notifications`, `subscribe_reattach_interval` acts as the minimum interval and `subscribe_reattach_max_interval` as the missed-notify fallback. Under `TerminalConfirmation::Required`, if the store fails to confirm a terminal write, the stream ends with `UNAVAILABLE` so subscribers never observe a terminal state that `GetTask` does not reflect.

### TaskStoreConfig

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `max_capacity` | `Option<usize>` | 10,000 | Max stored tasks (evicts terminal, then working; parked tasks fail `503` unless TTL expires) |
| `task_ttl` | `Option<Duration>` | 1 hour | Eviction TTL for completed/failed/canceled/rejected tasks |
| `parked_task_ttl` | `Option<Duration>` | `None` | Optional expiry TTL for `input-required` / `auth-required` tasks (ADR 0056) |
| `eviction_interval` | `u64` | 64 | Number of writes between automatic eviction sweeps |
| `max_page_size` | `u32` | 1,000 | Direct `TaskStore::list` page cap (`ListTasks` RPC enforces `1..=100`, default 50) |
| `max_events_per_task` | `Option<usize>` | 512 | Events retained per task for `Last-Event-ID` resumption (`None` unbounded) |
| `max_held_events_factor` | `Option<usize>` | 8 | Multiple of `max_events_per_task` retained for lagging streams before `streamLagged` |
| `idempotency_key_ttl` | `Option<Duration>` | 24 hours | Idempotency key retention window (`None` keeps forever) |
| `max_idempotency_keys` | `Option<usize>` | 100,000 | Max cached keys per store partition (overflow refuses `503` without evicting live keys) |

### RetentionPolicy

Controls SQL store cleanup via `purge_expired` (`RetentionPolicy::new(terminal_max_age)` + `with_*` setters; see [Tenants, Replicas & Retention](../building-agents/stores/multi-tenant.md#retention-erasure-and-audit)).

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `terminal_max_age` | `Duration` | — | Delete terminal tasks whose last update is older than this (required by `new`) |
| `batch_size` | `u32` | 1,000 | Rows deleted per `DELETE` statement (`0` → `1`) |
| `idempotency_key_max_age` | `Option<Duration>` | 24 hours | Delete idempotency keys older than this (floored at `terminal_max_age`; `None` keeps) |
| `parked_max_age` | `Option<Duration>` | `None` | Delete unclaimed parked tasks older than this (`None` keeps; ADR 0056) |
| `max_batches` | `Option<u32>` | `None` | Cap batches per sweep (`None` drains all eligible rows) |
| `max_events_per_live_task` | `Option<u64>` | `None` | Compact live task event logs to the newest `N` entries (`0` → `1`; ADR 0047) |

### InMemoryPushConfigStore

| Constructor / Setter | Default | Description |
|----------------------|---------|-------------|
| `::new()` | 100 | Default max push configs per task |
| `::with_max_configs_per_task(N)` | — | Custom per-task push config ceiling |
| `.with_max_total_configs(N)` | 100,000 | Global push config ceiling across all tasks |

### DispatchConfig

Shared configuration for `JsonRpcDispatcher`, `RestDispatcher`, and `RestRouter` (`with_config()`).

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `max_request_body_size` | `usize` | 4 MiB | Max HTTP request body size (oversized returns `413`) |
| `body_read_timeout` | `Duration` | 30s | Body read deadline (Slowloris protection) |
| `max_query_string_length` | `usize` | 4,096 | Max query string bytes in `RestDispatcher` (oversized returns `414`) |
| `sse_keep_alive_interval` | `Duration` | 30s | SSE keep-alive comment interval |
| `sse_channel_capacity` | `usize` | 64 | Outbound SSE response channel buffer size |
| `max_batch_size` | `usize` | 100 | Max requests in a single JSON-RPC batch |
| `batch_timeout` | `Duration` | 60s | Overall deadline for executing a JSON-RPC batch |
| `max_batch_response_bytes` | `usize` | 16 MiB | Max cumulative serialized bytes for a JSON-RPC batch response |
| `require_version_header` | `bool` | true | Refuse requests omitting `A2A-Version` with `VersionNotSupported` (§3.6.2) |
| `agent_card_max_age` | `u32` | 3600 | `Cache-Control: max-age` (seconds) for the public Agent Card (§8.6.1) |
| `base_path` | `Option<String>` | none | Reverse-proxy path prefix stripped before routing (`with_base_path`) |
| `supported_versions` | `Vec<ProtocolVersion>` | `[V1_0]` | Accepted A2A protocol versions threaded into `CallContext::protocol_version` |
| `compression` | `Option<HttpCompressionConfig>` | None (off) | `compression` feature: bounded `gzip`/`zstd`/`br` request decompression and non-SSE response compression |

### GrpcConfig

Configuration for `GrpcDispatcher` (requires `grpc` feature).

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `max_message_size` | `usize` | 4 MiB | Maximum inbound/outbound gRPC message size |
| `concurrency_limit` | `usize` | 256 | Max concurrent gRPC requests per connection |
| `stream_channel_capacity` | `usize` | 64 | Bounded channel capacity for streaming responses |
| `require_version_header` | `bool` | true | Reject calls missing `a2a-version` metadata as `VersionNotSupported` |
| `supported_versions` | `Vec<ProtocolVersion>` | `[V1_0]` | Accepted A2A protocol versions (`with_supported_versions`) |
| `accept_compression` | `Vec<GrpcCompression>` | `[]` | Inbound gRPC frame encodings accepted (`Gzip`, `Zstd`; bounded by `max_message_size`) |
| `send_compression` | `Vec<GrpcCompression>` | `[]` | Outbound gRPC frame encodings offered when advertised by client |

### PushRetryPolicy

Retry policy for `HttpPushSender::with_retry_policy()`.

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `max_attempts` | `usize` | 3 | Maximum delivery attempts |
| `backoff` | `Vec<Duration>` | `[1s, 2s]` | Backoff durations between retries |

### RateLimitConfig

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `requests_per_window` | `u64` | 100 | Max requests per caller per window |
| `window_secs` | `u64` | 60 | Window duration in seconds (set via `with_window(Duration)`) |
| `trusted_proxy_hops` | `usize` | 0 | Number of proxy hops to trust (`0` ignores forwarding headers) |
| `trusted_proxies` | `Vec<TrustedProxy>` | `[]` | CIDR ranges trusted to set forwarding headers |
| `forwarded_header` | `ForwardedHeader` | `XForwardedFor` | Forwarding header parsed (`X-Forwarded-For` or RFC 7239 `Forwarded`) |
| `max_buckets` | `usize` | 10,000 | Max tracked caller buckets (excess callers share one bounded `overflow` bucket) |
| `failure_mode` | `RateLimitFailureMode` | `FallbackLocal` | Behavior on shared counter error (`FallbackLocal` vs `FailClosed`) |

### ServeConfig

Shared listener limits for `Server::with_config`, `WebSocketDispatcher::with_serve_config`, and `GrpcDispatcher::with_serve_config` (ADR 0052). Shutdown phases run in order: `completion_grace` → `task_grace` → `drain_timeout`.

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `max_connections` | `Option<usize>` | None | Concurrent connection ceiling (`None` unbounded) |
| `completion_grace` | `Duration` | 5s | Grace period for in-flight tasks to finish before cancellation |
| `task_grace` | `Duration` | 10s | Grace period for cancelled tasks to settle and cancel children |
| `drain_timeout` | `Duration` | 15s | Grace period for open connections to finish before abandonment |
| `header_read_timeout` | `Option<Duration>` | 30s | Max time to receive complete HTTP headers (`None` disables; HTTP only) |
| `idle_timeout` | `Option<Duration>` | 75s | Idle connection close timeout (`None` disables; WS pings at half) |
| `production` | `bool` | false | Refuse plaintext beyond loopback (without `tls_terminated_in_front`) or undeclared bindings |
| `tls_terminated_in_front` | `bool` | false | Acknowledge upstream TLS termination to lift `production` plaintext refusal |
| `drain_delay` | `Duration` | 0s | Keep accepting during initial shutdown while `/ready` returns unready |
| `host_check` | `bool` | true | DNS-rebinding check on loopback HTTP listeners (`403` on unknown multi-label hosts) |
| `allowed_hosts` | `Vec<String>` | `[]` | Extra `Host` names allowed on loopback when `host_check` is enabled |

### AdminControlPlane

Opt-in authenticated control plane for `/admin/v1/halts`, `/admin/v1/leases`, and gRPC `a2a.admin.v1.AdminService`. `AdminControlPlane::new` fails closed if `ServerInterceptor::authenticates()` returns `false`.

| Setting | Default | Description |
|---------|---------|-------------|
| Authenticator (`new`) | Required (fail-closed) | Must satisfy `ServerInterceptor::authenticates() == true` |
| `max_body_size` (`with_max_body_size`) | 64 KiB (`DEFAULT_ADMIN_MAX_BODY_SIZE`) | Maximum request body size on admin endpoints |
| `body_read_timeout` | 10s | Bound on reading an admin request body |
| `max_leases` (`with_max_leases`) | 1,000 (clamped `1..=10,000`) | Maximum leases returned per `ListLeases` call |
| `require_caller_identity` | `false` | Refuse requests without non-empty `CallContext::caller_identity` (`403`) |

### AuditWalConfig (`audit` feature)

Bounded local disk write-ahead log (`AuditWalSpool`) buffering records during primary `AuditStore` outages.

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `max_records` | `usize` | 10,000 (`DEFAULT_WAL_MAX_RECORDS`) | Max queued records retained in WAL (> 0) |
| `max_bytes` | `usize` | 16 MiB (`DEFAULT_WAL_MAX_BYTES`) | Max WAL file size on disk (> 0) |
| `fsync` | `bool` | `true` | Call `File::sync_data()` after every WAL append and compaction |

### QuotaGuard & InMemoryQuotaBackend

| Setting | Default | Description |
|---------|---------|-------------|
| `failure_mode` (`with_failure_mode`) | `RateLimitFailureMode::FailClosed` | Fail closed on backend errors (`FallbackLocal` degrades to in-memory) |
| `default_retry_after` (`with_default_retry_after`) | 1s | Fallback `Retry-After` hint on denials or backend errors |

### Other Server Components

- **`CorsConfig::new(origin)`:** `allow_methods` `GET, POST, PUT, DELETE, OPTIONS`; `allow_headers` `content-type, authorization, a2a-version, a2a-extensions, last-event-id, x-a2a-notification-token`; `max_age_secs` `86400`.
- **`TenantStoreConfig`:** `max_tenants` `1,000` partitions (caller partitions count under caller isolation); `max_total_tasks` `None`.
- **`WebSocketDispatcher`:** Handshake timeout `10s`, frame write timeout `30s`, idle timeout `75s` (pings at half), `64` concurrent requests per connection, `4 MiB` max frame, unbounded connections unless `ServeConfig::max_connections` is set. Can also share the HTTP port via `CombinedDispatcher::with_websocket` / `RestRouter::with_websocket` (ADR 0055).
- **`GrpcDispatcher`:** HTTP/2 keep-alive PING at `60s` idle with `20s` timeout (`with_http2_keepalive` / `without_http2_keepalive`); `10s` TLS handshake timeout under `with_rustls`; unbounded connections unless `ServeConfig::max_connections` is set.
- **`ReloadingCertResolver`:** Reloads certificates on explicit `reload()` or periodic `watch(interval)`.
- **`HttpPushSender`:** `10s` HTTP attempt timeout, `5s` DNS lookup timeout, SSRF guard + connect-time DNS pinning enabled by default; `with_tls_config` defaults `https_only = true` (`allow_http()` opts out).
- **`OpenAiChatModel` (`a2a-tool-loop`):** `120s` turn timeout, `5s` DNS timeout, `8 MiB` max response body, SSRF guard + DNS pinning enabled by default (`allow_private_urls()` opts out), `close_after_stream = false`.
- **`ProxyConnector` (`a2a-protocol-net`):** Fails closed on unsupported proxy schemes (`https://`, `socks5://`) unless `allow_direct_on_unsupported_proxy()` is explicitly set.
- **`JwtValidator` & `JwtAuthInterceptor`:** `60s` clock-skew leeway; remote JWKS cached `3,600s` and refetched for unknown `kid` at most every `10s`.

### Metric Cardinality Bounds

High-cardinality attributes collapse to `_OTHER` in metrics (spans preserve original values):

| Attribute | Distinct-value cap | Max label length | Overflow behavior |
|-----------|--------------------|------------------|-------------------|
| `server.address` (client `rpc.client.call.duration` & server `gen_ai.*`) | 64 | 128 B | Collapses to `_OTHER` and omits `server.port` |
| `(server.address, server.port)` pairs (client) | 64 | 128 B (address) | Omits `server.port` once pair cap is reached |
| `gen_ai.request.model` | 16 | 128 B | Collapses to `_OTHER` |
| `gen_ai.response.model` | 16 | 128 B | Collapses to `_OTHER` |
| `gen_ai.agent.name` | 64 | 128 B | Collapses to `_OTHER` |

### Internal Limits

| Limit | Value | Description |
|-------|-------|-------------|
| Event queue type | `broadcast` | Fan-out channel with event-log catch-up; unrecoverable lag ends with `streamLagged` |
| Rate limiter cleanup interval | 256 checks | Stale caller buckets evicted every 256 `check()` calls |
| Rate limiter window CAS | Lock-free | Window transitions use `compare_exchange` to avoid TOCTOU races |
| Credential store hygiene | Poison-recovering + zeroizing | `InMemoryCredentialsStore` recovers poisoned locks and wraps secrets in `Zeroizing<String>` |

## Client Configuration

### ClientBuilder

Prefer `ClientBuilder::connect(url).await?` when starting from an agent URL: it fetches and validates the card, selects the binding, and enables capability checks, security preflight, and idempotency automatically.

| Option | Type | Default | Description |
|--------|------|---------|-------------|
| `with_protocol_binding` | `impl Into<String>` | `"JSONRPC"` (`new`); first supported card interface (`from_card`) | Transport binding (`"JSONRPC"`, `"HTTP+JSON"` / `"REST"`, or `"GRPC"` via `build_grpc()`) |
| `with_protocol_version` | `ProtocolVersion` | `V1_0` (`new`); highest mutually supported (`from_card`) | Wire protocol version (`V0_3`/`V0_2`/`V0_1` with `compat-v0`) |
| `with_timeout` | `Duration` | 30s | Per-request timeout for non-blocking RPCs |
| `with_send_timeout` | `Duration` | 600s | Timeout for blocking `SendMessage` turns (`return_immediately = false`) |
| `with_connection_timeout` | `Duration` | 10s | TCP connection timeout |
| `with_stream_connect_timeout` | `Duration` | 30s | Deadline to establish stream headers (or gRPC call acceptance) |
| `with_stream_first_event_timeout` | `Duration` | 5 min | Wait for first event or keep-alive after stream establishment |
| `with_max_event_size` | `usize` | 16 MiB | Largest single stream event accepted |
| `with_stream_idle_timeout` | `Option<Duration>` | 5 min | Max quiet interval between stream events/keep-alives (`None` disables) |
| `with_retry_policy` | `RetryPolicy` | None | Transient-error retry policy with jittered exponential backoff |
| `with_max_in_flight` | `usize` | None (unbounded) | Per-client cap on concurrent calls (`ClientError::TooManyPendingRequests`) |
| `with_refusal_trust` | `RefusalTrust` | `PeerMarked` | Which refusals prove non-execution (`PeerMarked` vs `LocalOnly`) for retries/budgets |
| `with_subscribe_method` | `SubscribeMethod` | `PostWithGetFallback` | REST `SubscribeToTask` verb (`PostWithGetFallback`, `PostOnly`, or `GetOnly`) |
| `with_blocking_over_stream` | `bool` | false | Carry blocking `send_message` over `SendStreamingMessage` + `GetTask` |
| `with_accepted_output_modes` | `Vec<String>` | `["text/plain", "application/json"]` | Accepted output MIME types |
| `with_history_length` | `u32` | None | Requested message history length in task responses |
| `with_return_immediately` | `bool` | false | Return immediately without waiting for terminal/interrupted state |
| `with_tenant` | `impl Into<String>` | None (auto from `AgentCard`) | Default tenant sent on every request (§8.3.2 rule 4) |
| `with_strict_interface_tenant()` | — | Off | Enforce the exact tenant declared by the selected card interface |
| `without_interface_fallback()` | — | Off | Refuse falling back to subsequent card interfaces on build failure |
| `with_grpc_bare_address_scheme` | `GrpcBareAddressScheme` | `HttpsExceptLoopback` | Scheme for bare `host:port` gRPC targets |
| `with_grpc_keep_alive` | `(Duration, Duration)` | None (off) | `(interval, timeout)` for HTTP/2 PING keep-alive on gRPC channels |
| `with_tls_config` | `rustls::ClientConfig` | Mozilla roots + `SSL_CERT_FILE`/`SSL_CERT_DIR` | Custom TLS root/client-cert configuration for HTTP/WS (`tls-rustls`) |
| `with_grpc_tls_config` | `ClientTlsConfig` | Mozilla roots + `SSL_CERT_FILE`/`SSL_CERT_DIR` | Custom TLS configuration for gRPC (`grpc-tls`) |
| `with_grpc_send_compression` | `GrpcCompression` | None (off) | Outbound gRPC frame compression (`Gzip` or `Zstd`) |
| `with_grpc_accept_compression` | `impl IntoIterator<Item = GrpcCompression>` | `[]` | Accepted inbound gRPC response encodings (`Gzip`, `Zstd`) |
| `with_http_compression` | `HttpClientCompressionConfig` | None (off) | `compression` feature: HTTP `gzip`/`zstd`/`br` codecs (SSE never advertises compression) |
| `with_interceptor` | `impl CallInterceptor` | Empty chain | Client middleware chain |
| `with_max_response_size` | `usize` | 32 MiB | Max buffered response body across JSON-RPC, REST, and gRPC |
| `with_custom_transport` | `impl Transport` | None | Replace the built-in transport |
| `with_trace_propagation` | `bool` | true | Inject W3C `traceparent` on outbound calls (`otel`) |
| `with_baggage_propagation` | `BaggagePolicy` | `Off` | Outbound W3C `baggage` propagation (`Off`, `Keys([...])`, or `All`) |
| `with_propagators` | `Propagators` | `OTEL_PROPAGATORS` (`tracecontext,baggage`) | Override active W3C propagators |
| `with_content_keys` / `require_signed_content()` | `Jwks` | None / Off | Verify provenance signatures on responses (`signing`); optionally require signatures |
| `with_peer_honouring_idempotency` | `bool` | `false` (`new`); auto (`connect`/`from_card`) | Declare peer support for `idempotency/v1` retries |
| `require_https_webhooks()` | — | Off | Refuse non-loopback `http://` push webhook URLs (§13.2) |
| `require_https_credentials()` | — | **On** (`true`) | Refuse sending credentials over non-loopback plaintext `http://`/`ws://` (§13.4) |
| `allow_plaintext_credentials()` | — | Off | Explicit opt-out allowing plaintext credentials over non-loopback links |
| `without_tls()` | — | TLS on (`tls-rustls`) | Plaintext HTTP only (`build` refuses `https://`) |
| `without_capability_checks()` | — | Off | Skip pre-send capability validation against the card |
| `with_extensions` / `skip_required_extension_check()` | extension URIs | none | Request extensions via `A2A-Extensions` (or bypass required-extension checks) |

**Notes:**
- `build()` rejects zero values for `request_timeout`, `send_timeout`, `stream_connect_timeout`, or `connection_timeout`.
- All built-in transports honor `HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY` / `NO_PROXY` (WebSocket and gRPC via HTTP `CONNECT`).

### GrpcTransportConfig

Configuration for `GrpcTransport` (`grpc` feature; `#[non_exhaustive]`, built with `Default::default()` + `with_*` setters).

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `timeout` | `Duration` | 30s | Per-request timeout for non-blocking RPCs |
| `send_timeout` | `Duration` | 600s | Timeout for blocking `SendMessage` turns |
| `connect_timeout` | `Duration` | 10s | Connection establishment timeout |
| `max_message_size` | `usize` | 4 MiB | Maximum inbound/outbound message size |
| `stream_channel_capacity` | `usize` | 64 | Streaming response buffer capacity |
| `http2_keep_alive_interval` | `Option<Duration>` | None (off) | Optional HTTP/2 PING interval for long silent streams |
| `http2_keep_alive_timeout` | `Duration` | 20s | HTTP/2 PING response timeout (active when interval is set) |
| `bare_address_scheme` | `GrpcBareAddressScheme` | `HttpsExceptLoopback` | Scheme for bare `host:port` targets |
| `tls_config` | `Option<ClientTlsConfig>` | None (bundled Mozilla roots) | `grpc-tls` feature: custom CA or client certificate |
| `send_compression` | `Option<GrpcCompression>` | None (off) | Outbound gRPC compression (`Gzip` or `Zstd`) |
| `accept_compression` | `Vec<GrpcCompression>` | `[]` | Accepted inbound gRPC encodings (`Gzip`, `Zstd`) |
| `protocol_version` | `ProtocolVersion` | `V1_0` | Wire service version (`V1_0` = `lf.a2a.v1.A2AService`; `V0_3` with `compat-v0`) |

### RetryPolicy

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `max_retries` | `u32` | 3 | Maximum retry attempts |
| `initial_backoff` | `Duration` | 500ms | Backoff before first retry |
| `max_backoff` | `Duration` | 30s | Upper bound on exponential backoff |
| `backoff_multiplier` | `f64` | 2.0 | Backoff multiplier per attempt |
| `budget` | `Option<RetryBudget>` | None (off) | Cap retries as a bounded fraction of total calls (`with_budget`) |
| `max_elapsed` | `Option<Duration>` | None (off) | Max wall-clock elapsed time across all attempts and backoffs (`with_max_elapsed`) |

### HttpPool (`HttpPool::builder()`)

Shared HTTP connection pool across multiple clients (`ClientBuilder::with_pool`; see [Sharing connections](../client/builder/pool.md)). Zero durations are refused.

| Setter | Type | Default | Description |
|--------|------|---------|-------------|
| `with_tls_config` | `ClientConfig` | Mozilla roots + `SSL_CERT_FILE`/`SSL_CERT_DIR` | Shared TLS roots and client cert (conflicts with per-client TLS config) |
| `with_connect_timeout` | `Duration` | 10s | TCP connect timeout (conflicts with per-client `with_connection_timeout`) |
| `with_idle_timeout` | `Duration` | 50s | Background eviction timeout for idle connections |
| `with_max_idle_per_host` | `usize` | no limit | Idle connection cap per host |
| `with_max_connection_lifetime` | `Duration` | not recycled | Soft connection recycling age (±10% jitter; active streams finish) |
| `with_http2_keep_alive` | `(Duration, Duration)` | no PING | `(interval, timeout)` for HTTP/2 PING keep-alive |
| `with_http2_prior_knowledge` | — | negotiate | Speak HTTP/2 without ALPN/Upgrade negotiation |
| `with_ejection` | `Ejection` | off | Shared per-origin circuit breaker (`CircuitOpen` while open) |
| `with_max_in_flight_per_origin` | `usize` | no cap | Shared per-origin concurrency cap (`TooManyPendingRequests`; > 0) |
| `with_retry_budget` | `RetryBudget` | none | Shared per-origin retry budget |

### BalancePolicy (`ClientBuilder::with_balancing`)

See [Behind a load balancer](../client/load-balancers.md#balancing-in-the-client).

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `ejection` | `Option<Ejection>` | `Ejection::default()` (5 failures, 30 s → 300 s) | Outlier ejection policy (inherits pool policy when using `HttpPool`) |
| `max_ejected_percent` | `u8` | 50 | Max percentage of endpoints ejected simultaneously |
| `hedge` | `Option<Hedge>` | None (off) | Hedged retry `{ delay, budget }` for slow idempotent unary calls |

**Notes:** `DnsEndpoints` refreshes every `30s` by default (`with_refresh_every`). When servers enable `with_load_reporting()`, balancing combines in-flight counts with EWMA Power-of-Two-Choices load-aware selection (`DEFAULT_EWMA_DECAY` = `10s`, `30s` staleness window).

### DelegationGroup & SupervisorRecovery

| Constant / Setting | Default | Description |
|--------------------|---------|-------------|
| `DEFAULT_GROUP_CONCURRENCY` | 32 | Concurrent children launched by `DelegationGroup` |
| `DEFAULT_DRAIN_TIMEOUT` | 10s | Wait limit for `CancellationDrain` cancelling siblings |
| `DEFAULT_DRAIN_CONCURRENCY` / `DEFAULT_DRAIN_QUEUE_CAP` | 64 / 4,096 | Concurrent background `CancelTask` RPCs and queue cap |
| `DEFAULT_WHEEL_CONCURRENCY` | 64 | Concurrent lease-renewal RPCs in `RenewalWheel` (±15% jitter) |
| `DEFAULT_CLAIM_LEASE_TTL` | 30s | Ownership lease TTL for journal records in `SupervisorRecovery` |
| `DEFAULT_RECOVERY_BATCH_SIZE` | 32 | Max open journal records claimed per recovery page |
| `DEFAULT_RECOVERY_CONCURRENCY` | 32 | Max concurrent recovered delegations driven simultaneously |
| `DEFAULT_RECOVERY_POLL_INTERVAL` | 2s | Interval between continuous failover recovery scans |

### SSE Parser Limits

| Limit | Value | Description |
|-------|-------|-------------|
| Event size | 16 MiB (`ClientBuilder::with_max_event_size`) | Largest single stream event; oversized frames or lines fail immediately |
| Stream connect timeout | 30s (`with_stream_connect_timeout`) | Deadline for response headers (first event has its own 5-minute bound) |

## HTTP Caching (Agent Card)

| Header | Default | Description |
|--------|---------|-------------|
| `Cache-Control` | `public, max-age=3600` | Configurable via `DispatchConfig::agent_card_max_age` |
| `ETag` | Auto-computed | Content hash of the card JSON |
| `Last-Modified` | Binary mtime (static handler) | Overridable with `with_last_modified`; omitted by dynamic handlers |

## Feature Flags

Feature tables for all eleven publishable crates (`a2a-protocol-types`, `a2a-protocol-extensions`, `a2a-protocol-net`, `a2a-protocol-telemetry`, `a2a-protocol-client`, `a2a-protocol-server`, `a2a-audit`, `a2a-swarm`, `a2a-tool-loop`, `a2a-skills`, `a2a-protocol-sdk`) plus `a2a-protocol-discovery` are maintained in [Installation: Feature Flags](../getting-started/installation.md#feature-flags).

## Environment Variables

| Variable | Description |
|----------|-------------|
| `RUST_LOG` | Log filter when `tracing` is enabled and the application subscriber reads it |
| `A2A_PROXY_LOOPBACK` | Set `1`/`true`/`yes`/`on` to route loopback traffic through configured proxies (off by default) |
| `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY` | Outbound proxy rules for client transports, server push/JWKS/OIDC, and OTLP export |
| `SSL_CERT_FILE`, `SSL_CERT_DIR` | Extra PEM CA certificates appended to bundled Mozilla roots (read once per process) |
| `OTEL_*` | OpenTelemetry exporters, endpoints, headers, compression, TLS, propagators, and resource attributes; see [Observability](../deployment/observability/telemetry.md#environment-variables) |
| `LANGFUSE_PUBLIC_KEY`, `LANGFUSE_SECRET_KEY`, `LANGFUSE_BASE_URL` | Credentials and base URL (default `http://localhost:3000`) for `Langfuse::from_env()` |
| `HOSTNAME` (`COMPUTERNAME` on Windows) | Default replica label in turn claims and telemetry `host.name` |
| `NO_COLOR` | Disables ANSI color output in `Telemetry::install_subscriber()` |
| `A2A_TEST_POSTGRES_URL` | PostgreSQL connection string for `#[ignore]`d live integration tests |

```bash
RUST_LOG=info
RUST_LOG=a2a_protocol_server=debug
RUST_LOG=a2a_protocol_server=trace,a2a_protocol_client=debug
```

### Example & Tool Environment Variables

The library crates read only the variables above. Repository examples and tools read binary-specific variables (ADR 0040); all also read `OTEL_*`. Standalone examples (`deploy-agent`, `genai-agent`, `incident-response`, `mcp-agent`, `mcp-bridge`, `rig-agent`) run via `cargo run --manifest-path examples/<name>/Cargo.toml`.

| Setting | Variable | Read by |
|---|---|---|
| Bind address | `PORT` | `deploy-agent` |
| | `A2A_BIND_ADDR` (`host:port`) | `echo-agent`, `genai-agent`, `rig-agent`, `mcp-agent`, `multi-lang-team` |
| | `RUST_WORKER_ADDR` (default `127.0.0.1:9104`) | `multi-lang-team` (`--bin rust-worker`) |
| | `SUT_HOST` | `tck/sut` |
| Extra listeners | `A2A_GRPC_BIND_ADDR`, `A2A_WS_BIND_ADDR` | `echo-agent` |
| | `A2A_GRPC_ADDR`, `A2A_WS_ADDR` | `genai-agent` |
| | `SUT_GRPC_HOST`, `SUT_WS_HOST` | `tck/sut` |
| Public card URL | `AGENT_URL` | `deploy-agent` |
| | `A2A_PUBLIC_URL` | `A2A_BIND_ADDR` examples |
| | `SUT_ADVERTISE_URL`, `SUT_GRPC_ADVERTISE_URL`, `SUT_WS_ADVERTISE_URL` | `tck/sut` |
| Remote peer | `A2A_AGENT_URL`, `A2A_MCP_BRIDGE_ALLOW_PLAINTEXT` | `mcp-bridge` |
| Database | `A2A_DATABASE_URL` (`DATABASE_URL` fallback), `DATABASE_POOL_SIZE`, `DATABASE_PUSH_POOL_SIZE`, `TASK_RETENTION_HOURS` | `deploy-agent` |
| | `A2A_TEST_POSTGRES_URL` | `resilient-agent`, `incident-response` |
| Shutdown & version | `DRAIN_DELAY_SECONDS`, `AGENT_VERSION` | `deploy-agent` |
| Model endpoints & knobs | `OPENAI_BASE_URL`, `OPENAI_API_KEY`, `TOOL_LOOP_*`, `LIVE_*`, `SWARM_LLM_URL`, `GENAI_*`, `RIG_*`, `INCIDENT_*`, `MCP_*` | Respective LLM / MCP examples |
| Auth, limits & test switches | `A2A_API_KEY`, `A2A_BEARER_TOKEN`, `A2A_JWT_*`, `A2A_MAX_CONCURRENT_TASKS`, `A2A_ALLOW_*`, `A2A_INTEROP_*`, `RESILIENT_REQUIRE_ALL`, `INCIDENT_*`, `SWARM_*`, `SUT_PROFILE` | `genai-agent`, `echo-agent`, `resilient-agent`, `incident-response`, `swarm`, `tck/sut` |

## Next Steps

- **[API Quick Reference](./api-reference.md)** — Curated public types at a glance
- **[Pitfalls & Lessons Learned](./pitfalls.md)** — Common mistakes and how to avoid them
