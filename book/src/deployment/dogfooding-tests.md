# Dogfooding: Test Coverage Matrix

The agent team runs **100 E2E tests** across seven test modules (`coverage_gaps` splits into eight files). A plain `cargo run -p agent-team` reports 102 results — the 100 tests plus the two results of the method × binding surface sweep (`surface-counter` and `surface-sweep`) — because WebSocket, gRPC, Axum, SQLite, signing and OTel are the example's `default` features. `--no-default-features` compiles all six out and runs 87, with no sweep. All pass in ~6 seconds. The Test column is the name the run prints for each result.

## Tests 1-10: Core Paths (`basic.rs`)

| # | Test | Transport | What it exercises |
|---|------|-----------|-------------------|
| 1 | sync-jsonrpc-send | JSON-RPC | Synchronous `SendMessage`, artifact count |
| 2 | streaming-jsonrpc | JSON-RPC | SSE streaming, event ordering, artifact metadata |
| 3 | sync-rest-send | REST | REST synchronous path |
| 4 | streaming-rest | REST | REST SSE streaming |
| 5 | build-failure-path | REST | `TaskState::Failed` lifecycle |
| 6 | get-task | JSON-RPC | `GetTask` retrieval by ID |
| 7 | list-tasks | JSON-RPC | `ListTasks` with `page_size`=2 and `include_artifacts` (no page token passed); passes when the call succeeds |
| 8 | push-config-crud | REST | Push config create/get/list/delete/verify lifecycle |
| 9 | multi-part-message | JSON-RPC | Text + data parts, HealthMonitor agent-to-agent |
| 10 | agent-to-agent | REST | Coordinator delegates to CodeAnalyzer |

## Tests 11-20: Lifecycle (`lifecycle.rs`)

| # | Test | Transport | What it exercises |
|---|------|-----------|-------------------|
| 11 | full-orchestration | REST | Coordinator -> CodeAnalyzer + BuildMonitor fan-out |
| 12 | health-orchestration | REST | Coordinator -> HealthMonitor -> all agents (3-level) |
| 13 | message-metadata | JSON-RPC | Request metadata passthrough |
| 14 | cancel-task | REST | Mid-stream cancellation via `CancelTask` |
| 15 | get-nonexistent-task | JSON-RPC | `GetTask` for an unknown ID is an error (the test does not check the code; the spec's is `TaskNotFound`, -32001) |
| 16 | pagination-walk | JSON-RPC | `ListTasks` page_size=1, no duplicates |
| 17 | agent-card-discovery | REST | `resolve_agent_card` on REST endpoint |
| 18 | agent-card-jsonrpc | JSON-RPC | `resolve_agent_card` on JSON-RPC endpoint |
| 19 | push-not-supported | JSON-RPC | `create_push_config` on an agent with no push sender is rejected (spec: `PushNotificationNotSupported`, -32003; code not checked) |
| 20 | cancel-completed | REST | `CancelTask` on a completed task is rejected (spec: `TaskNotCancelable`, -32002; code not checked) |

## Tests 21-30: Edge Cases (`edge_cases.rs`)

| # | Test | Transport | What it exercises |
|---|------|-----------|-------------------|
| 21 | cancel-nonexistent | REST | `CancelTask` for a fake ID is an error (spec: `TaskNotFound`, -32001; code not checked) |
| 22 | return-immediately | REST | `return_immediately` client config propagation |
| 23 | concurrent-requests | JSON-RPC | 5 parallel requests to same agent |
| 24 | empty-parts-rejected | JSON-RPC | Validation: empty message parts |
| 25 | get-task-rest | REST | `GetTask` via REST transport |
| 26 | list-tasks-rest | REST | `ListTasks` via REST transport |
| 27 | push-crud-jsonrpc | JSON-RPC | Push config CRUD via JSON-RPC (HealthMonitor) |
| 28 | resubscribe-rest | REST | `SubscribeToTask` concurrent resubscription |
| 29 | metrics-nonzero | — | All 4 agents have non-zero request counts |
| 30 | error-metrics-tracked | JSON-RPC | Error metric increments on invalid request |

## Tests 31-40: Stress & Durability (`stress.rs`)

| # | Test | Transport | What it exercises |
|---|------|-----------|-------------------|
| 31 | high-concurrency | JSON-RPC | 20 parallel requests to same agent |
| 32 | mixed-transport | Both | REST + JSON-RPC simultaneously |
| 33 | context-continuation | JSON-RPC | Two messages with same `context_id` |
| 34 | large-payload | JSON-RPC | 64KB text payload processing |
| 35 | stream-with-get-task | REST | `GetTask` during active SSE stream |
| 36 | push-delivery-e2e | REST | Push config set during streaming task |
| 37 | list-status-filter | JSON-RPC | `ListTasks` with `TaskState::Completed` filter |
| 38 | store-durability | JSON-RPC | Create 5 tasks, retrieve all 5 |
| 39 | queue-depth-metrics | — | Cumulative metrics tracking (>20 total requests) |
| 40 | event-ordering | JSON-RPC | Working -> artifacts -> Completed sequence |

## Tests 41-50: SDK Dogfood Regressions (`dogfood.rs`)

| # | Test | Transport | What it exercises |
|---|------|-----------|-------------------|
| 41 | card-url-correct | JSON-RPC | Agent card URL matches actual bound address |
| 42 | card-skills-valid | Both | All 4 agent cards have name, description, version, skills, interface |
| 43 | push-list-regression | JSON-RPC | `ListTaskPushNotificationConfigs` via JSON-RPC (regression for bug 11) |
| 44 | push-event-classify | REST | Webhook classifier uses the camelCase variant names; passes, noted "best-effort", if no push event arrives |
| 45 | resubscribe-jsonrpc | JSON-RPC | `SubscribeToTask` via JSON-RPC transport |
| 46 | multiple-artifacts | JSON-RPC | Multiple artifacts per task (>=2) |
| 47 | concurrent-streams | REST | 5 parallel SSE streams on same agent |
| 48 | list-context-filter | JSON-RPC | `ListTasks` with `context_id` filter |
| 49 | file-parts | JSON-RPC | `Part::file_bytes` with base64 content |
| 50 | history-length | JSON-RPC | `history_length` configuration via builder |

## Tests 51-58: WebSocket, Multi-Tenancy & gRPC (`transport.rs`)

| # | Test | Transport | What it exercises |
|---|------|-----------|-------------------|
| 51 | 51-ws-send-message | WebSocket | JSON-RPC `SendMessage` over WebSocket (feature-gated) |
| 52 | 52-ws-streaming | WebSocket | `SendStreamingMessage` with multi-frame streaming (feature-gated) |
| 53 | 53-tenant-isolation | JSON-RPC | Different tenants cannot see each other's tasks |
| 54 | 54-tenant-id-independence | Direct store | Same task ID in different tenants doesn't collide |
| 55 | 55-tenant-count | Direct store | `TenantAwareInMemoryTaskStore::tenant_count()` tracking |
| 56 | 56-grpc-send-message | gRPC | `SendMessage` over the gRPC transport (feature-gated) |
| 57 | 57-grpc-streaming | gRPC | `SendStreamingMessage` over gRPC transport (feature-gated) |
| 58 | 58-grpc-get-task | gRPC | `GetTask` after `SendMessage` over gRPC (feature-gated) |

> **Note:** Tests 51-52 need the `websocket` feature and tests 56-58 the `grpc` feature — both
> on by default. With `--no-default-features`, add `--features websocket` / `--features grpc`.

## Tests 61-80: E2E Coverage Gaps (`coverage_gaps/`)

| # | Test | Category | What it exercises |
|---|------|----------|-------------------|
| 61 | batch-single-element | Batch JSON-RPC | Single-element batch `[{...}]` with `SendMessage` |
| 62 | batch-multi-request | Batch JSON-RPC | Multi-request batch: `SendMessage` + `GetTask` |
| 63 | batch-empty | Batch JSON-RPC | Empty batch `[]` is answered Invalid Request (-32600) |
| 64 | batch-mixed | Batch JSON-RPC | Mixed valid/invalid requests in batch |
| 65 | batch-streaming-rejected | Batch JSON-RPC | `SendStreamingMessage` in batch returns error |
| 66 | batch-subscribe-rejected | Batch JSON-RPC | `SubscribeToTask` in batch returns error |
| 67 | real-auth-rejection | Auth | Interceptor rejects unauthenticated requests |
| 68 | extended-agent-card | Cards | `GetExtendedAgentCard` via JSON-RPC |
| 68b | extended-card-requires-auth | Cards | Extended card refused without an authenticating interceptor (spec §13.3) |
| 69 | dynamic-agent-card | Cards | `DynamicAgentCardHandler` runtime card generation |
| 70 | agent-card-caching | Caching | ETag, `If-None-Match`, 304 Not Modified |
| 71 | backpressure-lagged | Streaming | With a capacity-2 queue the reader either gets the terminal status, or gets `stream_lagged` signal(s) and `GetTask` still reports `Completed`; a stream that ends with neither fails |
| 72 | push-global-limit | Push config | Global push config limit enforcement (DoS prevention) |
| 73 | webhook-url-scheme | Push config | Rejects a non-HTTP webhook URL scheme (`ftp://`) with an "unsupported scheme" error |
| 74 | combined-filter | ListTasks | Combined status + context_id filtering |
| 75 | latency-metrics | Metrics | Verifies `on_request()` callback fires |
| 76 | timeout-retryable | Retry | Timeout errors are classified as retryable |
| 77 | concurrent-cancels | Stress | 10 parallel cancels of non-existent tasks |
| 78 | stale-page-token | Pagination | Graceful handling of invalid page tokens |
| 79 | 79_signing_e2e | Signing | ES256 key generation, JWS sign/verify, tamper detection (`signing` feature) |
| 80 | 80_otel_metrics | Metrics | `OtelMetrics` wired into a handler as its metrics observer, then a JSON-RPC request (noop meter provider; `otel` feature) |

## Coverage by SDK Feature

| SDK Feature | Tests exercising it |
|---|---|
| `AgentExecutor` trait | 1-5, 9-14, 22, 31-36, 38, 40, 46, 49, 51-52 |
| JSON-RPC dispatch | 1-2, 6-7, 9, 13, 15-16, 18-19, 23-24, 27, 29-34, 37-43, 45-46, 48-50, 53 |
| REST dispatch | 3-5, 8, 10-12, 14, 17, 20-22, 25-26, 28, 32, 35-36, 44, 47 |
| WebSocket dispatch | 51, 52 |
| SSE streaming | 2, 4, 14, 28, 35-36, 40, 44, 45, 47 |
| WebSocket streaming | 52 |
| `GetTask` | 6, 14, 25, 35 |
| `ListTasks` + pagination | 7, 16, 26, 37, 48, 50 |
| `CancelTask` | 14, 20, 21 |
| Push config CRUD | 8, 19, 27, 36, 43 |
| Agent card discovery | 17, 18, 41, 42 |
| `ServerInterceptor` | Every request to the team agents (audit interceptor); 67 adds a rejecting one |
| `Metrics` hooks | 29, 30, 39 |
| `return_immediately` | 22 |
| `CancellationToken` | 14 |
| Error handling | 15, 19, 20, 21, 24, 30 |
| Multi-agent orchestration | 10, 11, 12 |
| Concurrent requests | 23, 31, 32, 47 |
| `SubscribeToTask` resubscribe | 28, 45 |
| Multiple artifacts | 46 |
| File parts (binary) | 49 |
| History length config | 50 |
| Context ID filtering | 33, 48 |
| Multi-tenancy | 53, 54, 55 |
| `TenantAwareInMemoryTaskStore` | 53, 54, 55 |
| `TenantContext::scope` | 54, 55 |
| Batch JSON-RPC | 61, 62, 63, 64, 65, 66 |
| Auth rejection (interceptor) | 67 |
| `GetExtendedAgentCard` | 68 |
| `DynamicAgentCardHandler` | 69 |
| Agent card HTTP caching (ETag/304) | 70 |
| Agent card signing (JWS/ES256) | 79 |
| Backpressure / `Lagged` events | 71 |
| Push config global limit | 72 |
| Webhook URL scheme validation | 73 |
| Combined status+context filter | 74 |
| `Metrics` callbacks | 29, 30, 39, 75 |
| Timeout retryability (Bug #32) | 76 |
| Concurrent cancel stress | 77 |
| Stale page token handling | 78 |
| State transition validation | 81 |
| Executor error propagation | 82 |
| Streaming event completeness | 83 |
| Oversized metadata rejection | 84 |
| Artifact content correctness | 85 |
| Rapid sequential throughput | 87 |
| Cancel terminal-state task | 88 |
| Agent card semantic validation | 89 |
| `A2aRouter` (Axum adapter) | 93, 94, 95, 98 |
| `SqliteTaskStore` | 96, 98 |
| `SqlitePushConfigStore` | 97 |
| Axum + SQLite combined stack | 98 |
| gRPC transport | 56, 57, 58 |
| `OtelMetrics` | 80 |
| Wire format (`TASK_STATE_*`, flat `Part`, tagged `SendMessageResponse`, AIP-193 errors) | `wire-task-state-format`, `wire-part-flat-oneof`, `wire-response-tagged`, `wire-aip193-error` |
| `ListTasks` `includeArtifacts` | `include-artifacts` |
| Every method over every binding; the refusals the spec requires | `surface-sweep`, `surface-counter` |

## Tests 81-90 and the Wire-Format Probes: Deep Dogfood (`deep_dogfood.rs`)

| # | Test | Transport | What it exercises |
|---|------|-----------|-------------------|
| 81 | state-transition-order | JSON-RPC | Validates streaming state transitions are monotonically forward |
| 82 | executor-error-failed | REST | Executor error produces a `Failed` stream end (error metadata is reported, not asserted) |
| 83 | stream-completeness | JSON-RPC | Working→Artifact→Completed event sequence verified completely |
| 84 | oversized-metadata | JSON-RPC | Rejects messages with metadata exceeding 1 MiB limit |
| 85 | artifact-content | JSON-RPC | Artifact text contains actual analysis, not just present |
| 86 | get-task-history | JSON-RPC | GetTask with `history_length` returns history data |
| 87 | rapid-sequential | JSON-RPC | 30 sequential requests without degradation |
| 88 | cancel-already-failed | REST | Cancel on terminal-state task handled gracefully |
| 89 | card-semantic-valid | JSON-RPC | Agent card fields (name, version, skills, interfaces) validated |
| 90 | get-after-stream | JSON-RPC | After a stream, `GetTask` is polled for up to ~2.75 s for a terminal state. A still-non-terminal state is reported as a pass ("not yet terminal; does not guard Bug#38"), so this does not guard Bug 38, which is fixed (see [Bugs Found & Fixed](./dogfooding-bugs.md)) |
| — | wire-task-state-format | JSON-RPC | Raw response carries `TASK_STATE_*` names |
| — | wire-part-flat-oneof | JSON-RPC | `Part` is a flat oneof with no `type` wrapper (a text part must be present) |
| — | wire-response-tagged | JSON-RPC | `SendMessageResponse` is externally tagged (`{"task":...}` or `{"message":...}`) |
| — | wire-aip193-error | REST | A `GetTask` miss answers 404 with the AIP-193 error shape (`error.code`, `status`, `message`, `details` with an `ErrorInfo`) |
| — | include-artifacts | JSON-RPC | `ListTasks` omits artifacts by default and returns them with `includeArtifacts` |

These five have no number in the source; the run prints the names shown. The method × binding sweep has two results of its own:

| # | Test | Transport | What it exercises |
|---|------|-----------|-------------------|
| — | surface-counter | JSON-RPC | Five calls that must be refused are refused: `GetTask` and `CancelTask` on an unknown ID, a push config, an extended card and a stream against a card that does not advertise them |
| — | surface-sweep | All four | Every method over every binding (11 methods × 4 bindings = 44 cells; `surface.rs`) |

## Tests 93-98: Axum & SQLite (`axum_sqlite.rs`)

| # | Test | Feature | What it exercises |
|---|------|---------|-------------------|
| 93 | axum-send-message | `axum` | `A2aRouter` → SendMessage → Completed task |
| 94 | axum-streaming | `axum` | `A2aRouter` SSE streaming with event completeness |
| 95 | axum-agent-card | `axum` | Agent card discovery via `/.well-known/agent-card.json` through Axum |
| 96 | sqlite-task-store | `sqlite` | `SqliteTaskStore` full lifecycle: send→get→list persistence |
| 97 | sqlite-push-config | `sqlite` | `SqlitePushConfigStore` CRUD: set→list→delete |
| 98 | axum-sqlite-combo | `axum`+`sqlite` | Combined production stack: Axum server + SQLite stores |

## Dedicated Integration Tests (Outside Agent-Team)

In addition to the 100 agent-team E2E tests (87 with `--no-default-features`), the SDK includes dedicated integration test suites:

| Suite | Location | Tests | What it covers |
|---|---|---|---|
| **TLS/mTLS** | `crates/a2a-protocol-client/tests/transports_and_delegation/tls_integration_tests.rs` | 7 | Client cert validation, SNI hostname verification, unknown CA rejection, mutual TLS |
| **WebSocket server** | `crates/a2a-protocol-server/tests/http_and_transports/websocket_tests.rs` | 10 | Send/stream, error handling, ping/pong, connection reuse, close frames |
| **Memory & load stress** | `crates/a2a-protocol-server/tests/observability_and_ops/stress_tests.rs` | 5 | 200 concurrent requests, sustained load (500 requests/10 waves), eviction under load, multi-tenant isolation (10×50), rapid connect/disconnect |

## Features NOT Covered by E2E Tests

Every item from the original `agent-team` dogfood checklist now has E2E coverage (including agent card signing in test 79 under `#[cfg(feature = "signing")]`).

Because `agent-team` only enables `websocket`, `grpc`, `axum`, `sqlite`, `signing`, and `otel`, capabilities added since v0.3 are exercised in dedicated crate integration suites and specialized end-to-end examples rather than in `agent-team`:

- **JWT/OIDC auth, PostgreSQL, OTLP telemetry, and TLS push notifications** — [Incident-Response Act 5](../examples/incident-response/hardening.md) and the live PostgreSQL integration suites
- **Multi-replica durability, leases, and failover** — [Resilient Agent](../examples/resilient-agent.md)
- **Multi-hop delegation (`DelegationGroup`) and cascading cancellation** — [Swarm](../examples/swarm.md)
- **`ToolLoopExecutor`, token budgets, halts, and approval quorums** — [Live Model](../examples/live-model.md)
- **Skills, audit trails, store encryption, and admin control plane** — covered by crate-level integration tests across `a2a-protocol-server` and `a2a-protocol-client`
