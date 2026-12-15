<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="/brand/og-card-editorial-dark.png">
    <img alt="a2a-rust — Agent2Agent (A2A) Protocol SDK for Rust" src="/brand/og-card-editorial-light.png" width="720">
  </picture>
</p>

# Introduction

**a2a-rust** is a Rust (no OpenSSL) implementation of the [Agent2Agent (A2A) protocol](https://a2a-protocol.org/) v1.0.1 for building and orchestrating AI agents.

The SDK implements all eleven A2A methods over four transports (JSON-RPC 2.0, HTTP+JSON REST, WebSocket, and gRPC — wire version `1.0` per §3.6), paired with multi-agent delegation and lease orchestration, fail-closed security defaults, horizontal PostgreSQL scaling, OpenTelemetry observability, and compliance audit trails — with `#![forbid(unsafe_code)]` across every workspace library crate. While still `0.x`, breaking changes follow [Stability](https://github.com/tomtom215/a2a-rust/blob/main/STABILITY.md), and [the readiness bar](https://github.com/tomtom215/a2a-rust/blob/main/docs/readiness-bar.md) tracks what has been measured in production-like tests.

## Who it is for

- **You are building an agent** that other agents or applications call: you write an `AgentExecutor`, and the server crate handles the protocol, the bindings, task storage and streaming.
- **You are calling agents**: the client crate discovers an agent from its card, sends messages, follows streams and manages tasks, with retries, timeouts and authentication.
- **You are building an orchestrator** that does both: an agent whose executor delegates to other agents, and cancels, leases and budgets the work it hands out.
- **You run agents in production**: the deployment chapters cover hardening, multi-tenancy, observability and the compliance records.

## Where to start

Read in this order; each step assumes the one before it.

1. **[Quick Start](./getting-started/quick-start.md)** — run the smallest agent and the full-surface echo agent from a clone of the repository.
2. **[Your First Agent](./getting-started/first-agent.md)** — build a calculator agent and a client for it in a new crate.
3. **[Examples overview](./examples/overview.md)** — pick the example closest to what you are building: model integrations, multi-agent teams, delegation, durability.
4. **[Building Agents](./building-agents/executor.md)** — the executor, the request handler, dispatchers, stores and authentication in depth. Its counterpart for callers is **[Client Usage](./client/builder.md)**.
5. **[Production Hardening](./deployment/production.md)** — what to configure before an agent faces real traffic, then observability and multi-tenancy.

[Installation](./getting-started/installation.md) lists the crates and their feature flags, and [Protocol Overview](./concepts/protocol-overview.md) explains the protocol model the rest of the book assumes.

## What is the A2A Protocol?

The Agent2Agent protocol defines how AI agents discover, communicate with, and delegate work to each other. Think of it as HTTP for AI agents: a shared language that lets any agent talk to any other, regardless of implementation.

The protocol defines:

- **Agent Cards** — Discovery documents describing what an agent can do
- **Tasks** — Units of work with well-defined lifecycle states
- **Messages** — Structured payloads carrying text, data, or binary content
- **Streaming** — Real-time progress via Server-Sent Events (SSE)
- **Push Notifications** — Webhook delivery for async results

## Why Rust?

- **Predictable latency and footprint** — compiled native binaries with no garbage collector or external runtime beyond `tokio`, keeping per-call overhead low and tail latencies steady. Extension points use object-safe traits (`Arc<dyn AgentExecutor>`, boxed futures) so handlers and dispatchers stay non-generic; [Benchmarks](./reference/benchmarks.md) measures the dispatch cost.
- **Memory safety without `unsafe`** — `#![forbid(unsafe_code)]` is enforced at the root of all eight workspace library crates (plus `tools/a2a-cli` and `benches/src`), keeping runtime library code free of `unsafe`. Outside `src/`, `unsafe` is confined to protobuf `build.rs` scripts (`std::env::set_var("PROTOC", …)`), allocation-counting bench/test harnesses, and env-mutating integration tests.
- **Compile-time thread safety** — the borrow checker and `Send + Sync` bounds catch data races across async tasks and multi-threaded executors before code ships, with explicit `Send + Sync` assertions on the core wire and error types.
- **Forward-compatible wire types** — protocol enums and key structs such as `TaskState` and `StreamResponse` are `#[non_exhaustive]`, allowing future spec additions in patch releases without breaking matches that carry a wildcard arm ([Stability](https://github.com/tomtom215/a2a-rust/blob/main/STABILITY.md) §4).
- **Errors, not panics** — fallible paths return `Result`, and CI's `scripts/check_panic_paths.py` freezes runtime library code at `0 unwrap`, `5 expect`, `0 panic!`, and `0 todo!` (plus 3 `unwrap` and 3 `expect` in protobuf `build.rs` scripts; see `scripts/panic_paths_baseline.txt`). The five runtime `expect` calls guard proven internal invariants: a non-zero v4 UUID, the `ring` TLS provider supporting rustls defaults, a DER length-encoding byte, and a span future not polled after completion.

## Architecture at a Glance

a2a-rust is organized into **twelve workspace library crates** (eleven publishable plus local-network `a2a-protocol-discovery`):

<figure class="diagram">
<a href="images/diagrams/gs-crate-map.light.svg"><img class="diagram-light" src="images/diagrams/gs-crate-map.light.svg" alt="Crate dependency map showing a2a-protocol-sdk, a2a-protocol-slimrpc, and a2a-protocol-discovery over client, server, telemetry, extensions, net, and types, with each crate's default features."></a>
<a href="images/diagrams/gs-crate-map.dark.svg"><img class="diagram-dark" src="images/diagrams/gs-crate-map.dark.svg" alt=""></a>
<figcaption>Workspace crate layering, default features, and the out-of-workspace SLIMRPC binding.</figcaption>
</figure>

`a2a-protocol-sdk` re-exports `types`, `extensions`, `client`, and `server` (pulling `client` and `server` with `default-features = false` so the SDK's feature flags alone control what is enabled). `a2a-protocol-client` and `a2a-protocol-server` are siblings — neither depends on the other. [Installation](./getting-started/installation.md#feature-flags) lists every feature flag across the crates.

| Crate | Purpose |
|-------|---------|
| **`a2a-protocol-types`** | Pure A2A v1.0 wire types and `ProtocolVersion` with serde serialization (optional `proto` and `signing`). Pure data — no I/O, no async. |
| **`a2a-protocol-extensions`** | 13+ optional `a2a-rust.com` control-plane extension modules (idempotency, leases, budgets, halts, lineage, steering, provenance, approvals, admin, audit). |
| **`a2a-protocol-net`** | Shared outbound HTTP proxy rules, fail-closed `ProxyConnector`, and rustls root store shared by client, server, and telemetry. |
| **`a2a-protocol-telemetry`** | Standalone OpenTelemetry OTLP traces, metrics, and logs exporter (`hyper` + `rustls`), usable without linking `a2a-protocol-server`. |
| **`a2a-protocol-client`** | Async client for calling remote A2A agents over JSON-RPC, REST, WebSocket (`websocket`), and gRPC (`grpc`), plus `AgentCatalog` with origin-pinned `jku` verification, delegation groups, and load-aware balancing. |
| **`a2a-protocol-server`** | Server framework for *building* A2A agents: pluggable stores, `Plugin` / `ContentInterceptor` / `StreamFilter` hooks, multi-agent `AgentRouter`, dispatchers, and admin control plane. |
| **`a2a-audit`** | Opt-in tamper-evident hash-chain `AuditLog`, encrypted disk WAL, privacy / crypto-shredding, GDPR `CallerDataController`, and `AuditPlugin`. |
| **`a2a-swarm`** | Opt-in distributed SQLite/PostgreSQL lease stores, halt stores, fenced delegation journals, and kill-switch conformance checks. |
| **`a2a-tool-loop`** | Opt-in bounded model/tool execution loop, OpenAI-compatible chat client, step journals, `AuditedPolicy`, and GenAI telemetry. |
| **`a2a-skills`** | Opt-in Agent Skills catalog, frontmatter validation, confined file reader, and `ToolLoopSkillsExt`. |
| **`a2a-protocol-sdk`** | Umbrella crate re-exporting `types`, `extensions`, `client`, `server`, `swarm`, and feature-gated `audit`/`gdpr`/`tool_loop`/`skills` with a convenient `prelude` module. |
| **`a2a-protocol-discovery`** | Local-network mDNS / DNS-SD agent announcement and discovery (currently `publish = false`). |

## Key Features

### Protocol & Transports

- **v1.0.1 wire types & version negotiation** — every A2A wire type in JSON and protobuf (`proto`), checked against golden-byte fixtures and the official TCK/ACTS suites, plus strictly parsed `ProtocolVersion` (`1.0` default; `V1_0`/`V1_1` negotiation via `with_supported_versions`).
- **Quad transport** — JSON-RPC 2.0, HTTP+JSON (REST), and gRPC (`grpc`) from the specification, plus WebSocket (`websocket`, custom spec §12 binding), for both client and server (the experimental [SLIMRPC](./bindings/slimrpc.md) binding has been retired).
- **Forward-compatible SSE streaming** — real-time `SendStreamingMessage` and `SubscribeToTask` with multi-subscriber broadcast, replay cursors (`Last-Event-ID`), and fail-open `EventStream` that skips unrecognized future payload kinds (counted via `skipped_frames()`).
- **Agent cards & push notifications** — static, dynamic, and hot-reloading card handlers with HTTP caching (`ETag`, `Last-Modified`, `304`), RFC 8785 JWS signing (`signing`), local mDNS discovery, and SSRF-hardened webhook push delivery.

### Multi-Agent Orchestration & Control Plane

- **One-call client discovery** — `ClientBuilder::connect(url)` fetches and validates the agent card, chooses the binding, and enables capability checks, security preflight, and idempotency automatically.
- **Delegation, leases & crash recovery** — `DelegationGroup` (`CollectAll`, `FailFast`, `Quorum`, `FirstSuccess`, bounded fan-out, tracked `CancellationDrain`), hierarchical `LeaseGroup` + `RenewalWheel` (O(1) heartbeats per worker across thousands of children), fenced `DelegationJournal` + `SupervisorRecovery`, budget carving, idempotency keys, and in-flight steering (`RequestContext::inbox`).
- **EWMA load-aware balancing** — `ClientBuilder::with_balancing` routes across agent replicas using EWMA latency + server `LOAD_HEADER` P2C selection, outlier ejection, and idempotent hedging.
- **Authenticated admin control plane** — opt-in `/admin/v1/halts` and `/admin/v1/leases` over HTTP (`AdminDispatcher`, `RestDispatcher::with_admin`, `CombinedDispatcher::with_admin`) and gRPC (`GrpcDispatcher::with_admin`), backed by fail-closed `AdminControlPlane` and driven by `a2a halt`, `a2a resume`, and `a2a leases` in the CLI.

### Production Hardening & Scaling

- **Pluggable, horizontally scalable stores** — `TaskStore` and `PushConfigStore` traits with in-memory, SQLite (`sqlite`), and PostgreSQL (`postgres`) backends, normalized SQL message history (`a2a_task_messages`), 64-shard PostgreSQL `LISTEN/NOTIFY` streaming (`a2a_task_log_{0..63}`), replica-heartbeat turn claims, and fail-closed `TenantAware*` multi-tenancy.
- **Fail-closed security & quotas** — `refuse_private_file_urls` on by default, `HttpPushSender::with_tls_config` defaulting `https_only = true`, fail-closed `ProxyConnector`, non-loopback plaintext credential refusal, `RateLimitInterceptor` with configurable fail-closed `RateLimitFailureMode`, `PostgresRateLimitCounter`, and distributed `QuotaBackend` / `QuotaGuard`.
- **Bounded concurrency & clean lifecycle** — sharded per-key concurrency locks (`HandlerLimits::max_context_locks` -> `503 Overloaded`), default 1-hour executor timeout (`with_executor_timeout`), `TaskState::can_transition_to` enforcement, `Server::bind` + `serve_with_shutdown` graceful draining (the free `serve()` is deprecated since 0.16.0), `agent_executor!` / `EventEmitter` ergonomics, CORS, and configurable `RetryPolicy` + `RetryBudget`.
- **Continuous quality gates** — diff-scoped `cargo-mutants` testing on every PR (with weekly full sweeps; [mutation history](./reference/mutation-history.md)), `cargo-semver-checks`, benchmark regression gates, and compiled book doctests.

### Observability & Compliance

- **OpenTelemetry & distributed tracing** — `tracing` and `otel` API instrumentation on by default; opt-in `otlp` export via standalone `a2a-protocol-telemetry` (OTLP/gRPC, OTLP/HTTP, Langfuse) with bounded `_OTHER` metric cardinality, `CallContext::request_id`, and end-to-end W3C `traceparent`/`tracestate` propagation across HTTP, gRPC, WebSocket frames, and JSON-RPC batches.
- **Tamper-evident audit trail (`audit`)** — per-replica sharded SHA-256 hash-chained `AuditLog` with ES256/Ed25519 Merkle checkpoints, optional privacy sealing and erasure (`encryption`), and a bounded disk WAL fallback spool (`AuditWalSpool`).

## All 11 Protocol Methods

| Method | Description |
|--------|-------------|
| `SendMessage` | Synchronous message send; returns the task once it is terminal or interrupted (`INPUT_REQUIRED`, `AUTH_REQUIRED`), or a direct `Message` |
| `SendStreamingMessage` | Streaming send with real-time SSE events |
| `GetTask` | Retrieve a task by ID |
| `ListTasks` | Query tasks with filtering and pagination |
| `CancelTask` | Request cancellation of a running task |
| `SubscribeToTask` | Re-subscribe to an existing task's event stream |
| `CreateTaskPushNotificationConfig` | Register a webhook for push delivery |
| `GetTaskPushNotificationConfig` | Retrieve a push config by ID |
| `ListTaskPushNotificationConfigs` | List all push configs for a task |
| `DeleteTaskPushNotificationConfig` | Remove a push config |
| `GetExtendedAgentCard` | Fetch authenticated agent card |

## What's Next?

Follow [Where to start](#where-to-start), or jump to the part you need:

- **[Installation](./getting-started/installation.md)** — Add a2a-rust to your project
- **[Protocol Overview](./concepts/protocol-overview.md)** — Understand the A2A protocol model
- **[Building a Client](./client/builder.md)** — Call an existing agent
- **[Pitfalls & Lessons Learned](./reference/pitfalls.md)** — Mistakes others have already made
