<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

<p align="center">
  <a href="https://a2a-rust.com">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="book/static/brand/og-card-editorial-dark.png">
      <img alt="a2a-rust — Agent2Agent (A2A) Protocol SDK for Rust" src="book/static/brand/og-card-editorial-light.png" width="840">
    </picture>
  </a>
</p>

# a2a-rust — Agent2Agent (A2A) Protocol SDK for Rust

[![CI](https://github.com/tomtom215/a2a-rust/actions/workflows/ci.yml/badge.svg)](https://github.com/tomtom215/a2a-rust/actions/workflows/ci.yml)
[![in-repo TCK](https://github.com/tomtom215/a2a-rust/actions/workflows/tck.yml/badge.svg)](https://github.com/tomtom215/a2a-rust/actions/workflows/tck.yml)
[![codecov](https://codecov.io/gh/tomtom215/a2a-rust/graph/badge.svg)](https://codecov.io/gh/tomtom215/a2a-rust)
[![Crates.io](https://img.shields.io/crates/v/a2a-protocol-sdk.svg)](https://crates.io/crates/a2a-protocol-sdk)
[![docs.rs](https://img.shields.io/docsrs/a2a-protocol-sdk)](https://docs.rs/a2a-protocol-sdk)
[![Guide](https://img.shields.io/badge/guide-a2a--rust.com-blue)](https://a2a-rust.com)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![MSRV](https://img.shields.io/badge/rust-1.94%2B-orange.svg)](https://www.rust-lang.org)
[![A2A Conformance](https://img.shields.io/badge/official%20TCK-87%2F115%20MUST%2C%200%20failing-blue)](docs/official-tck-findings.md)
[![OpenSSF Scorecard](https://api.scorecard.dev/projects/github.com/tomtom215/a2a-rust/badge)](https://scorecard.dev/viewer/?uri=github.com/tomtom215/a2a-rust)
[![OpenSSF Best Practices](https://www.bestpractices.dev/projects/15899/badge)](https://www.bestpractices.dev/projects/15899)

A Rust implementation (no OpenSSL) of the [**Agent2Agent (A2A) protocol**](https://a2a-protocol.org/), written against the **v1.0.1** wire specification — the open, vendor-neutral standard for AI-agent interoperability.

Build, connect, and orchestrate AI agents with a type-safe, async-first SDK spanning four transports — JSON-RPC 2.0, REST, WebSocket, and gRPC — for both client and server.

## About

The A2A protocol was originally developed by Google and [donated to the Linux Foundation](https://developers.googleblog.com/en/google-cloud-donates-a2a-to-linux-foundation/) in June 2025. The A2A project maintains its own [official SDKs](https://a2a-protocol.org/latest/sdk/), including a Rust one ([`a2aproject/a2a-rs`](https://github.com/a2aproject/a2a-rs)), and publishes the specification and conformance suite this implementation is measured against.

**This is an independent project.** It is not affiliated with, endorsed by, or governed by the A2A project, the Linux Foundation, or Google, and it is not an official SDK. It tracks the published v1.0.1 specification (released 2026-05-28); the protocol version on the wire remains `1.0`, because §3.6 keeps patch numbers out of requests, responses and Agent Cards. It is graded against the A2A project's two official conformance suites, the Technology Compatibility Kit and ACTS; where it falls short of either, this repository records exactly where and why (see [Project Status](#project-status)).

**Which Rust SDK?** If you want the A2A project's own implementation, use [`a2aproject/a2a-rs`](https://github.com/a2aproject/a2a-rs): it is the official SDK. This is an independent implementation with a different emphasis: its conformance evidence is kept in the repository, its default in-memory task store is bounded, and it carries controls for delegation trees (a cancel that cascades, leases, deadlines and budgets, a halt) as [extensions of its own](https://a2a-rust.com/reference/swarm-extensions.html), which other SDKs do not implement. The two speak the same protocol, and this repository's interop suite runs against a2a-rs among its peers.

## Features

### Protocol & Transport

| | |
|---|---|
| **A2A v1.0.1 wire types** | The spec's structs, enums, and fields with serde annotations matched to the wire format, plus strictly parsed `ProtocolVersion` (`1.0` default; `V1_0`/`V1_1` negotiation via `with_supported_versions`) |
| **Quad transport** | JSON-RPC 2.0, REST, WebSocket (`websocket`; a custom binding this project defines), and gRPC (`grpc`) — client and server |
| **SLIMRPC binding** | A2A over the [AGNTCY SLIM](https://github.com/agntcy/slim) fabric via [`a2a-protocol-slimrpc`](bindings/a2a-protocol-slimrpc) — all eleven methods plus multicast. Community-contributed binding, **not** part of the ratified v1.0 spec, and outside the TCK conformance claim |
| **SSE streaming** | Real-time `SendStreamingMessage` / `SubscribeToTask` with broadcast multi-subscriber event streams |
| **Push notifications** | Pluggable `PushSender` trait with HTTP webhook implementation |
| **Agent card discovery** | `/.well-known/agent-card.json` serving + client-side resolution; hot-reload via file polling or SIGHUP (Unix) |
| **Agent card signing** | JWS (ES256, or EdDSA with Ed25519) with RFC 8785 JSON canonicalization (`signing` feature) |
| **HTTP caching** | `ETag`, `Last-Modified`, `304 Not Modified` for agent card endpoints |

### Server Framework

| | |
|---|---|
| **Pluggable stores** | `TaskStore` / `PushConfigStore` traits; in-memory defaults + SQLite (`sqlite`) + PostgreSQL (`postgres`) with migrations, normalized SQL message history (`a2a_task_messages`, O(1) appends), 64-shard Postgres `LISTEN/NOTIFY` streaming (`a2a_task_log_{0..63}`), replica-heartbeat turn claims (`a2a_replica_heartbeats`), and durable push-outbox leases with dead-letter quarantine |
| **Multi-tenancy** | Tenant-aware stores (`TenantAware*`), `PerTenantConfig` for per-tenant limits, and `TenantResolver` strategies (header, bearer, path). Isolation is fail-closed: a server whose stores cannot isolate refuses any request naming a tenant rather than serving shared records |
| **Concurrency & load telemetry** | Sharded per-key concurrency locks (bounded via `HandlerLimits::max_context_locks`, returning `503 Overloaded` under saturation) and opt-in EWMA load reporting (`/load` and `LOAD_HEADER`) |
| **Executor ergonomics** | `agent_executor!` macro, `EventEmitter`, `ArtifactChunk`, `boxed_future` — no manual `Pin<Box<dyn Future>>` |
| **Interceptors** | Client `CallInterceptor` + server `ServerInterceptor` chains for auth, logging, etc.; `ServerInterceptor::on_complete` runs once per call with its outcome (succeeded, failed, or cancelled) so cleanup cannot be skipped by errors or client disconnects |
| **State validation** | `TaskState::can_transition_to()` enforces valid state machine transitions |
| **Rate limiting & quotas** | `RateLimitInterceptor` with configurable fail-closed `RateLimitFailureMode`, `PostgresRateLimitCounter` for multi-replica fleets, and distributed `QuotaBackend` / `QuotaGuard` enforcement |
| **Admin control plane** | Opt-in authenticated `/admin/v1/halts` and `/admin/v1/leases` over HTTP (`AdminDispatcher`, `RestDispatcher::with_admin`, `CombinedDispatcher::with_admin`) and gRPC (`GrpcDispatcher::with_admin`, `a2a.admin.v1.AdminService`), backed by `AdminControlPlane` (fail-closed: refuses non-authenticating interceptors) |
| **Graceful shutdown** | Ends work instead of orphaning it, and reports what it could not end. `Server::serve_with_shutdown()` stops accepting, lets in-flight tasks finish for up to `completion_grace`, cancels the rest and gives their executors `task_grace` to write a terminal event, then drains connections; its `ServeReport` counts tasks that ignored cancellation and connections abandoned at the deadline. The gRPC and WebSocket dispatchers' `serve_with_shutdown()` do the same, and behind Axum `RequestHandler::finish_in_flight()` runs the task phases directly. `RequestHandler::shutdown()` then runs executor cleanup and returns a `ShutdownReport` |
| **Server startup** | `Server::bind()` binds the listener and returns; `serve_with_shutdown()` serves until a shutdown signal, with header-read and idle timeouts on, an optional `max_connections` ceiling (`ServeConfig::with_max_connections`; unbounded by default), TLS on its own listener (`with_tls`, `tls-rustls`), and traced connection errors. The free `serve()` / `serve_with_addr()` are deprecated since 0.16.0: neither can be stopped |
| **Axum integration** | Feature-gated `RestRouter` / `A2aRouter` for idiomatic Axum servers (`axum` feature) |
| **Zero framework lock-in** | Core built on raw `hyper` 1.x; Axum optional, or bring your own |

### Client

| | |
|---|---|
| **One-call discovery** | `ClientBuilder::connect(url)` fetches and validates the agent card, selects a binding, and automatically configures capability checks, security preflight, and idempotency support |
| **Multi-agent orchestration** | `DelegationGroup` (`CollectAll`, `FailFast`, `Quorum`, `FirstSuccess`, bounded fan-out, tracked `CancellationDrain`), hierarchical `LeaseGroup` + `RenewalWheel` (O(1) heartbeats per worker across thousands of children), fenced `DelegationJournal` + `SupervisorRecovery`, and budget carving |
| **Load-aware balancing** | `ClientBuilder::with_balancing` spreads calls across endpoints using EWMA latency + server `LOAD_HEADER` P2C selection, outlier ejection, and idempotent hedging |
| **Retry policy** | Configurable `RetryPolicy` with jittered exponential backoff and `RetryBudget` (connection errors, timeouts, 429/502/503/504) |
| **Idempotency keys** | A client-supplied key on `SendMessage` that the server deduplicates on, so an ambiguous failure can be retried without starting a second task. Extension (`https://a2a-rust.com/extensions/idempotency/v1`), advertised on the agent card exactly when the configured `TaskStore` supports it |
| **Steering a running task** | A message to a `working` task is delivered into the running turn's inbox (`RequestContext::inbox`) instead of being refused: `Delegation::steer` and `steer_all` on the client, across replicas through the turn-claim store. Extension (`https://a2a-rust.com/extensions/steering/v1`), opt-in via `RequestHandlerBuilder::with_steering` |
| **Forward-compatible streaming** | Fail-open `EventStream` skips unrecognized future `StreamResponse` payload kinds (tracked via `skipped_frames()`) while advancing `last_event_id()`, without ever silently skipping malformed envelopes or explicit error frames |
| **TLS support** | HTTPS via `rustls`, no OpenSSL dependency — on by default in the client, server, and SDK (`tls-rustls`; `default-features = false` opts any of them out), also powering server HTTPS push webhooks and `Server::with_tls` / `with_tls_pem` |

### Observability & Operations

| | |
|---|---|
| **OpenTelemetry** | `tracing` and `otel` (OpenTelemetry API instrumentation: spans, `OtelMetrics`, DB client spans, bounded `_OTHER` metric cardinality) are on by default in the client, server, and SDK; `otlp` (`Telemetry`, Langfuse preset, and OTLP/gRPC or OTLP/HTTP export backed by the standalone `a2a-protocol-telemetry` crate) is opt-in via `features = ["otlp"]` so minimal builds do not pull in `tonic` and the OTLP exporters. W3C `traceparent`/`tracestate` propagates end-to-end across HTTP, gRPC, WebSocket frames (`params._meta`), and JSON-RPC batch items |
| **Langfuse** | `Telemetry::builder().with_langfuse(Langfuse::from_env()?)` (`otlp` feature) — uses the standard `LANGFUSE_*` environment variables; each agent run maps to an AGENT observation and each A2A context to a session ([book](book/src/deployment/langfuse.md), [`examples/langfuse-agent`](examples/langfuse-agent/)) |
| **Metrics trait** | Pluggable callbacks for requests, responses, errors, latency, connection pool statistics, background persistence failures, and push-delivery outcomes (with bounded `_OTHER` cardinality on high-cardinality dimensions) |
| **Tracing** | Structured logging via the `tracing` crate; compiled out with `default-features = false`. With the default `tracing` and `otel` and no exporter installed, a blocking send costs ~5% CPU overhead ([`docs/readiness-bar.md`](docs/readiness-bar.md)) |
| **Request ID propagation** | `CallContext::request_id` auto-extracted from `X-Request-ID` header |
| **Dashboards** | Prometheus recording/alerting rules and three Grafana dashboards (server, client, GenAI) in [`deploy/observability/`](deploy/observability/), verified against a live Prometheus + Grafana stack |

The three bundled dashboards under 15 minutes of load from the repository's test harness (tool-loop agents against a local model plus the `a2a` CLI across all four bindings). The [book](book/src/deployment/observability.md#the-dashboards) explains each panel.

<details>
<summary><b>A2A server</b>: calls, failures and duration by binding and method; event queues, push deliveries, task-store operations</summary>

![The A2A server dashboard](book/src/images/dashboards/a2a-server.png)

</details>

<details>
<summary><b>A2A client</b>: calls, failures and duration by agent and binding</summary>

![The A2A client dashboard](book/src/images/dashboards/a2a-client.png)

</details>

<details>
<summary><b>GenAI</b>: model calls, tokens, tool calls and agent runs from the tool loop</summary>

![The GenAI dashboard](book/src/images/dashboards/a2a-genai.png)

</details>

### Security & Hardening

| | |
|---|---|
| **Authentication** | Bearer-token, API-key and JWT/OIDC interceptors. A refused credential answers each binding's own status — HTTP `401` with `WWW-Authenticate`, or `403`; gRPC `UNAUTHENTICATED` / `PERMISSION_DENIED` — so a client knows to refresh its token ([ADR 0014](docs/adr/0014-auth-rejection-status.md)) |
| **Request hardening** | Body size limits, `Content-Type` validation, path traversal protection, query length limits, refusal of message parts whose media type is not declared on the agent card (`allow_undeclared_input_modes()` opts out), and built-in `/health`, `/ready` (probes the task store), and `/load` (when load reporting is enabled) endpoints across `RestDispatcher`, `JsonRpcDispatcher`, `CombinedDispatcher`, and Axum `RestRouter`/`A2aRouter` |
| **SSRF & fail-closed defaults** | `refuse_private_file_urls` on by default, `HttpPushSender::with_tls_config` defaulting `https_only = true`, `ProxyConnector` failing closed on unsupported proxy schemes, `OpenAiChatModel` SSRF guard, client refusal of non-loopback plaintext credentials by default, zeroized `InMemoryCredentialsStore`, push webhook URL validation, header injection prevention, and SSE memory limits |
| **Audit trail** | Tamper-evident, per-replica sharded SHA-256 hash-chained `AuditLog` (`audit` feature) with ES256/Ed25519 Merkle checkpoints, optional privacy sealing/erasure (`encryption` feature), and bounded disk WAL fallback spool (`AuditWalSpool`) |
| **CORS support** | `CorsConfig` for browser-based clients with preflight handling |
| **Executor timeout** | Bounded by default (1 hour) so a hung executor cannot pin a task, its queue and its cancellation token forever; tune with `with_executor_timeout()` or opt out explicitly with `without_executor_timeout()` |
| **Task eviction** | TTL-based eviction, capacity limits, amortized sweeps, cursor-based pagination |

### Quality

| | |
|---|---|
| **Mutation-tested** | `cargo-mutants` runs on a pull request labelled `mutation-test`, on the lines it changes (`--in-diff`), and fails the gate if any mutant goes undetected by the test suite or times out; an unlabelled pull request's gate fails, saying it has not run (a skipped required check would pass). A full sweep runs weekly and on demand |
| **No `unsafe`** | `#![forbid(unsafe_code)]` at the root of all eight workspace library crates (the seven publishable crates plus `a2a-protocol-discovery`), `tools/a2a-cli`, `benches/src`, and `tck/src`; zero `unsafe` in runtime library code. Outside `src/`, `unsafe` is confined to five protobuf `build.rs` scripts (`std::env::set_var("PROTOC", …)`), allocation-counting bench/test harnesses (`GlobalAlloc`), and env-mutating integration tests under `crates/*/tests/`. The out-of-workspace `a2a-protocol-slimrpc` binding contains no `unsafe` |
| **Regression-gated benchmarks** | Pull requests run `transport_throughput` and `protocol_overhead` twice (base branch vs PR) and fail when the 95 %-CI lower bound of a benchmark's median regression exceeds 50 % (default; `from_str/16384` is excluded from the gate outright, with the measurements that justified it in `benchmarks.yml`, because a 75 % override was tried and was not enough) — only statistically confident, substantial regressions trip the gate. See [`book/src/reference/regression-gate.md`](book/src/reference/regression-gate.md) for the threshold's derivation and the runner-noise limitations behind it |
| **Conformance-gated** | The in-repo conformance runner grades all four bindings — JSON-RPC, REST, WebSocket, and gRPC — plus cross-binding equivalence, on every push to `main` and every pull request. Measurement against the A2A project's *official* TCK is reported separately under [Project Status](#project-status), including what that suite does not cover |

## Crate Structure

| Crate | Purpose | When to Use |
|---|---|---|
| [`a2a-protocol-types`](crates/a2a-protocol-types) | Pure A2A v1.0 wire types — `serde` only, no I/O | You need protocol types without the HTTP stack |
| [`a2a-protocol-extensions`](crates/a2a-protocol-extensions) | 13+ optional `a2a-rust.com` control-plane extension modules (idempotency, leases, budgets, halts, lineage, steering, provenance, approvals, admin, audit) | Using or integrating `a2a-rust.com` orchestration/governance extensions |
| [`a2a-protocol-net`](crates/a2a-protocol-net) | Shared outbound HTTP proxy rules, fail-closed `ProxyConnector`, and rustls root store | Shared networking foundation for client, server, and telemetry |
| [`a2a-protocol-telemetry`](crates/a2a-protocol-telemetry) | Standalone OTLP traces, metrics, and logs exporter (`hyper` + `rustls`) | Exporting OTLP from client-only apps or CLIs without linking `a2a-protocol-server` |
| [`a2a-protocol-client`](crates/a2a-protocol-client) | Async client (JSON-RPC, REST, WebSocket, gRPC), delegation groups, load balancing | Building an orchestrator, gateway, CLI, or test harness |
| [`a2a-protocol-server`](crates/a2a-protocol-server) | Server framework, pluggable stores, dispatchers, admin control plane, audit, tool loop | Building an agent that handles A2A requests |
| [`a2a-protocol-sdk`](crates/a2a-protocol-sdk) | Umbrella re-export (`types`, `extensions`, `client`, `server`) + `prelude` | Quick-start / full-stack usage |
| [`a2a-protocol-discovery`](crates/a2a-protocol-discovery) | Local-network mDNS / DNS-SD agent announcement and discovery (currently `publish = false`) | LAN discovery during development or local clusters |
| [`a2a-protocol-slimrpc`](bindings/a2a-protocol-slimrpc) | A2A over the AGNTCY SLIM fabric (out of workspace, independent lockfile) | Your agents already live on SLIM |

`a2a-protocol-client` and `a2a-protocol-server` are **siblings** — neither depends on the other. Use only the crates you need.

`a2a-protocol-slimrpc` sits outside the workspace with its own lockfile because
`agntcy-slim-rpc` brings 387 transitive dependencies (including a native C
crypto build) compared to 11 for `a2a-protocol-types`. None of that reaches the
workspace crates above, which do not depend on it. It is versioned independently
on the `0.7` line —
[`bindings/a2a-protocol-slimrpc/Cargo.toml`](bindings/a2a-protocol-slimrpc/Cargo.toml)
is authoritative for its exact version — see
[the book chapter](https://a2a-rust.com/bindings/slimrpc.html) for details.

## Quick Start

### Add the dependency

```toml
[dependencies]
a2a-protocol-sdk = "0.17"
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
```

This README is the one on `main`, and its snippets name the release line `main`
is preparing. If [crates.io](https://crates.io/crates/a2a-protocol-sdk) does not
have that line yet (cargo says `failed to select a version`), read the README
at the [latest release tag](https://github.com/tomtom215/a2a-rust/releases), or
build against `main` with
`a2a-protocol-sdk = { git = "https://github.com/tomtom215/a2a-rust" }`.

### A complete agent, and a client that calls it

One file, `src/main.rs`. It starts the agent on port 3000 with the agent card
it publishes, then sends it a message and streams a second one. `cargo run` prints `Hello, Tom!`
and then the streamed events.

```rust,no_run
use std::sync::Arc;

use a2a_protocol_sdk::prelude::*;

struct MyAgent;

// `agent_executor!` writes the `AgentExecutor` impl: no `Pin<Box<dyn Future>>`
// by hand.
agent_executor!(MyAgent, |ctx, queue| async {
    let who = ctx.message.text().unwrap_or("world");
    // The answer as the task's artifact, then the terminal `Completed` status.
    EventEmitter::new(ctx, queue)
        .complete_with_text(format!("Hello, {who}!"))
        .await
});

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The agent card: what clients discover at /.well-known/agent-card.json,
    // and what the server holds requests to. This agent streams.
    let url = "http://127.0.0.1:3000";
    let card = AgentCard::new("hello", "1.0.0", AgentInterface::jsonrpc(url))
        .with_description("An example agent")
        .with_skill(AgentSkill::new("greet", "Greet", "Says hello").with_tags(["greeting"]))
        .with_streaming(true);
    let handler = Arc::new(RequestHandlerBuilder::new(MyAgent).with_agent_card(card).build()?);
    let server = Server::bind("127.0.0.1:3000").await?;
    let serving = tokio::spawn(server.serve_with_shutdown(JsonRpcDispatcher::new(handler), shutdown_signal()));

    // A client for it.
    let client = ClientBuilder::new(url).build()?;
    let reply = client
        .send_message(MessageSendParams::new(Message::user_text("m1", "Tom")))
        .await?;
    if let SendMessageResponse::Task(task) = reply {
        println!("{}", task.text().unwrap_or("(no text)")); // Hello, Tom!
    }

    // The same call, streamed: each event as the agent emits it.
    let mut stream = client
        .stream_message(MessageSendParams::new(Message::user_text("m2", "Ana")))
        .await?;
    while let Some(event) = stream.next().await {
        match event? {
            StreamResponse::StatusUpdate(ev) => println!("status: {:?}", ev.status.state),
            StreamResponse::ArtifactUpdate(ev) => println!("artifact: {}", ev.artifact.id),
            // `StreamResponse` is `#[non_exhaustive]`: keep a catch-all.
            _ => {}
        }
    }
    // A server that refused to start returned at once, saying why.
    if serving.is_finished() {
        serving.await?.into_result()?;
    }
    Ok(())
}
```

`AgentExecutor` is object-safe — its methods return `Pin<Box<dyn Future>>` —
so `RequestHandler` and the dispatchers are not generic over your agent; they
hold it as `Arc<dyn AgentExecutor>`. `Server::bind` returns once the
listener is bound, and `serve_with_shutdown` serves until its signal (here
SIGTERM or Ctrl-C), then lets the tasks in flight end and drains; await it
instead of spawning it for a standalone server. `RestDispatcher` serves the HTTP+JSON binding the same way, and the
[book](https://a2a-rust.com/) covers the gRPC and WebSocket
ones.

This Quick Start compiles on the SDK's default features alone and is verified as a doctest on every `cargo test --workspace` run (`a2a-book-tests`).

## Examples

### Hello Agent (smallest complete agent)

The smallest complete agent: about 50 lines of application code (including
OpenTelemetry setup, server binding, and graceful shutdown), using
`a2a-protocol-sdk` with the opt-in `otlp` feature (for `Telemetry::builder()`)
plus `tokio`. It greets whoever sends it a message:

```bash
cargo run -p hello-agent

curl -X POST http://127.0.0.1:3000 \
  -H 'content-type: application/json' -H 'A2A-Version: 1.0' \
  -d '{"jsonrpc":"2.0","id":1,"method":"SendMessage","params":{
        "message":{"messageId":"m1","role":"ROLE_USER","parts":[{"text":"Tom"}]}}}'
```

Without `Telemetry::builder()`, the agent requires only the SDK's default features, matching the Quick Start above.

### Deploy Agent (the other end of the funnel)

`deploy-agent`, `incident-response`, and `genai-agent` carry standalone Cargo manifests outside the root workspace so their optional dependencies do not unify into workspace builds; pass `--manifest-path` when running them from the repository root:

```sh
cargo run --manifest-path examples/deploy-agent/Cargo.toml
docker build -f examples/deploy-agent/Dockerfile -t deploy-agent .
# Kubernetes: create the database Secret, then apply the manifest, which names
# the published, signed image. Steps: examples/deploy-agent/README.md#kubernetes
kubectl create secret generic deploy-agent-db --from-literal=url='postgres://USER:PASSWORD@HOST:5432/DB?sslmode=verify-full&sslrootcert=/path/ca.pem'
kubectl apply -f examples/deploy-agent/deployment.yaml
```

`hello-agent` is the smallest agent that answers A2A; this is the smallest one
you can ship. Environment configuration, `/health` and `/ready`, `SIGTERM`
draining, a dual-stack bind (`[::]`, or `0.0.0.0` where the host has no IPv6),
hourly retention of finished tasks, a multi-stage container (`cargo-chef` build
stages plus Debian-slim runtime), and a Kubernetes manifest whose probes point
at those endpoints. Its sharpest test asserts the agent card advertises the
**public** URL and never leaks the bind address — the deployment bug whose only
symptom is clients failing to call back. See
[`examples/deploy-agent`](examples/deploy-agent).

The published image is the ready-to-run server: it runs that trivial agent, and
what is ready is the wrapper around it. There is no configurable gateway
binary; an agent of your own is a crate built with the same Dockerfile
(`--build-arg PACKAGE=`), as the book's
[Docker and Kubernetes](https://a2a-rust.com/deployment/containers.html) page
lists ([ADR 0040](docs/adr/0040-first-run-configuration-and-scope.md)).

### Echo Agent

Serves all four bindings behind one handler, drives all eleven methods over each and prints the coverage matrix (exit `2` on a gap), then runs counter-tests against an agent that declares no optional capabilities:

```bash
cargo run -p echo-agent
```

### Incident-Response Agent Team (the multi-agent tour)

The hands-on answer to "how is an agent different from a wrapped prompt?":
three cooperating agents triage a production incident — a vague alert parks
the task in `INPUT_REQUIRED`, the operator's answer resumes the *same task*,
the orchestrator delegates to a deterministic log-search agent and an
LLM-backed runbook agent over real A2A calls, progress streams live, the
incident report lands as an artifact, and a parked task can be cancelled.
Runs fully local with Qwen3.5-0.8B (a ~500 MB Apache-2.0 model, via llama-server or Ollama) or
with no model at all:

```bash
cargo run --manifest-path examples/incident-response/Cargo.toml
```

### Agent Team (Full Dogfood)

An end-to-end multi-agent testbed exercising all four transports (JSON-RPC, REST, WebSocket, gRPC), streaming, push notifications, orchestration, cancellation, concurrency stress, multi-tenancy, batch JSON-RPC, auth rejection, dynamic/signed agent cards, HTTP caching, backpressure, Axum integration, and SQLite stores. Runs 100 end-to-end tests plus a method × binding sweep on its default features (or 87 core tests under `--no-default-features`):

```bash
cargo run -p agent-team

# The same, with every feature (the defaults already cover the list above)
cargo run -p agent-team --all-features
```

### Multi-Language Agent Team

A Rust coordinator agent that delegates to worker agents written in Python, JavaScript, Go, and Java. It shows the shape of cross-language delegation; it does not prove it on its own — CI runs it with every worker unreachable, so a green job there means the coordinator's A2A surface works, not that four languages round-tripped. Cross-SDK interoperability is measured by `tck.yml`'s cross-language jobs and `scripts/go_sdk_interop.sh` instead:

```bash
# Start the ITK worker agents first (see itk/README.md), then:
cargo run -p multi-lang-team
```

### AI Framework Integrations

Real LLM agents behind the A2A protocol — both pass the in-repo TCK (JSON-RPC
binding: 21/21 graded, 1 N/A, gated on every push and pull request by
`tck.yml`'s `tck-example-agents` job) and run against hosted providers or any
local OpenAI-compatible server. Each defaults to a small local model name
(genai sends it to `localhost:11434`; rig also needs `OPENAI_BASE_URL` pointed
at your local server — see each example's page), so name a hosted model to use
a key:

```bash
# rig AI framework (https://github.com/0xPlaygrounds/rig)
OPENAI_API_KEY=sk-... RIG_MODEL=gpt-4o-mini cargo run -p rig-a2a-agent

# genai multi-provider LLM client (https://crates.io/crates/genai; standalone manifest)
OPENAI_API_KEY=sk-... GENAI_MODEL=gpt-4o-mini cargo run --manifest-path examples/genai-agent/Cargo.toml
```

A plain `cargo run` is a self-driving demo: it drives every method over every
binding, prints whether the model answered, and exits; an answer given without
a model is labelled as a mechanical fallback, never passed off as the model's.
Set `A2A_BIND_ADDR` to serve instead, where a provider error fails the task.

### Technology Compatibility Kit (TCK)

A standalone conformance test runner that grades an A2A server over any of
the four bindings — JSON-RPC, REST, WebSocket and gRPC — and `tck.yml` runs
it against this repository's server on all four:

```bash
# Test a local server
cargo run -p a2a-tck -- --url http://localhost:8080 --binding jsonrpc

# Run the full cross-language ITK (requires Docker)
docker compose -f itk/docker-compose.yml up --build --abort-on-container-exit
```

Every example, with its run command and what it needs: [examples/README.md](examples/README.md).

## Command line

`a2a` is a command-line client built on `a2a-protocol-client` and standalone `a2a-protocol-telemetry` (with zero dependency on `a2a-protocol-server`): fetch a card, send or stream a message, get, cancel, list, or subscribe to tasks (`task subscribe --from <event-id>`), and manage authenticated admin control-plane operations (`halt`, `resume`, `leases` targeting `/admin/v1/halts` and `/admin/v1/leases`), all as JSON over any of the four bindings; offline, sign and verify cards (`card sign`, `card verify`) and verify exported audit chains (`audit verify`). It is **unpublished** (`publish = false` workspace member, built from source):

```bash
# An agent to talk to: echo-agent in server-only mode, on the port the lines below use
A2A_BIND_ADDR=127.0.0.1:3111 cargo run -p echo-agent &

cargo run -p a2a-cli -- card http://127.0.0.1:3111
cargo run -p a2a-cli -- send http://127.0.0.1:3111 "hello"
cargo run -p a2a-cli -- stream http://127.0.0.1:3111 "hello"
cargo run -p a2a-cli -- task subscribe http://127.0.0.1:3111 <task-id>
```

Commands, flags, admin control-plane examples, and exit codes are documented in [`tools/a2a-cli/README.md`](tools/a2a-cli/README.md).

## Architecture

```text
┌──────────────────────────────────────────────────────────┐
│  Your Application                                        │
│  implements AgentExecutor · calls A2aClient / Delegation │
└────────────────────────────┬─────────────────────────────┘
                             │
┌────────────────────────────▼─────────────────────────────┐
│  a2a-protocol-server  ·  a2a-protocol-client             │
│  RequestHandler · Stores · Audit · ToolLoop              │
│  A2aClient · DelegationGroup · LeaseGroup · Balancing    │
└────────────────────────────┬─────────────────────────────┘
                             │
┌────────────────────────────▼─────────────────────────────┐
│  Transport & Control-Plane Layer                         │
│  Server: JsonRpcDispatcher · RestDispatcher · Combined   │
│          AdminDispatcher · RestRouter (axum)             │
│          WebSocketDispatcher · GrpcDispatcher (ws, grpc) │
│  Client: JsonRpcTransport · RestTransport · Balancing    │
│          WebSocketTransport · GrpcTransport (ws, grpc)   │
└────────────────────────────┬─────────────────────────────┘
                             │
┌────────────────────────────▼─────────────────────────────┐
│  Shared Foundations                                      │
│  a2a-protocol-types · a2a-protocol-extensions            │
│  a2a-protocol-net (proxy/TLS) · a2a-protocol-telemetry   │
│  hyper 1.x (HTTP/1.1 + HTTP/2) · rustls · tonic          │
└──────────────────────────────────────────────────────────┘
```

The server uses a 3-layer architecture:
1. **You implement `AgentExecutor`** — your agent logic, emitting events via `EventQueueWriter` / `EventEmitter`
2. **`RequestHandler` orchestrates** — manages tasks, stores, turn claims, halts, leases, push notifications, audit, and interceptors
3. **Dispatchers handle HTTP/gRPC/WS** — `JsonRpcDispatcher`, `RestDispatcher`, `CombinedDispatcher`, `AdminDispatcher`, `RestRouter` / `A2aRouter` (Axum), `WebSocketDispatcher`, and `GrpcDispatcher` wire hyper/tonic/axum to the handler

## Supported Methods

| Method | JSON-RPC | REST |
|---|---|---|
| `SendMessage` | POST | `POST /message:send` |
| `SendStreamingMessage` | POST → SSE | `POST /message:stream` |
| `GetTask` | POST | `GET /tasks/{id}` |
| `ListTasks` | POST | `GET /tasks` |
| `CancelTask` | POST | `POST /tasks/{id}:cancel` |
| `SubscribeToTask` | POST → SSE | `GET\|POST /tasks/{id}:subscribe` |
| `CreateTaskPushNotificationConfig` | POST | `POST /tasks/{id}/pushNotificationConfigs` |
| `GetTaskPushNotificationConfig` | POST | `GET /tasks/{id}/pushNotificationConfigs/{configId}` |
| `ListTaskPushNotificationConfigs` | POST | `GET /tasks/{id}/pushNotificationConfigs` |
| `DeleteTaskPushNotificationConfig` | POST | `DELETE /tasks/{id}/pushNotificationConfigs/{configId}` |
| `GetExtendedAgentCard` | POST | `GET /extendedAgentCard` |

gRPC serves the same eleven methods as `lf.a2a.v1.A2AService`, and WebSocket
carries them as JSON-RPC messages over one connection. WebSocket is a custom
binding in the sense of A2A §12, defined by this project
(`https://a2a-rust.com/bindings/websocket/v1`); the official SDKs do not speak
it.

## Testing

```bash
# Run the test suite. Tests that need a live PostgreSQL are #[ignore]d here
# and run in CI's postgres job; CI's `test` job runs 16 feature combinations
# on Linux (`default`, 13 isolated feature/pair legs, `all-features`,
# `no-default-features`) and 3 (`default`, `all-features`,
# `no-default-features`) on macOS and Windows
cargo test --workspace --all-features

# Run the end-to-end example
cargo run -p echo-agent

# Lint and format checks
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check

# Build documentation
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps

# Run benchmarks (Criterion suites ×15 — transport, protocol,
# lifecycle, concurrency, cross-language, realistic, error paths, backpressure,
# data volume, memory, enterprise, production, advanced scenarios,
# coordinator chain under fault, and send latency breakdown — the coordinator
# chain is the only agent-level one,
# see book/src/reference/benchmarks.md for caveats on how to read it)
cargo bench -p a2a-benchmarks

# Mutation testing (requires cargo-mutants and cargo-nextest).
# --test-tool=nextest is not optional: .config/nextest.toml supplies the
# per-test kill that stops a hung mutant reporting TIMEOUT instead of caught.
# See book/src/deployment/testing.md for the full CI invocation.
cargo mutants --workspace --test-tool=nextest --all-features

# Fuzz JSON deserialization (requires nightly)
cd fuzz && cargo +nightly fuzz run json_deser
```

## Project Status

Published as `0.x`. All 11 A2A methods are implemented across the four transports, alongside HTTP caching, agent-card signing, multi-agent orchestration, opt-in admin control plane, audit logging, optional OTLP telemetry, TLS, and request hardening. The API is stabilizing — minor versions may carry breaking changes governed by [STABILITY.md](STABILITY.md). Optional `a2a-rust.com` extensions are specified in [`book/src/reference/swarm-extensions.md`](book/src/reference/swarm-extensions.md) and implemented in [`crates/a2a-protocol-extensions`](crates/a2a-protocol-extensions).

### Conformance Summary

Against the A2A project's official Technology Compatibility Kit (`a2a-tck@5e6f37c`), **87 of 115 MUST requirements pass and 0 fail** on the full profile (5 skipped, 7 manual, 16 not tested by the upstream suite; capability-negotiation requirements `CORE-CAP-*` are graded by CI's minimal and required-extension profiles). The 22 MUST requirements left ungraded by the upstream suite are mapped requirement-by-requirement to in-repo tests (including 4-binding equivalence tests for `BIND-EQUIV-*`) in [`tck/untested-musts.toml`](tck/untested-musts.toml), gated in CI so no cited test can drift or be ignored.

| Suite | Scope | Latest Result | Evidence |
|---|---|---|---|
| **Official TCK** (`a2a-tck`) | Full profile + minimal/extension profiles | 87 / 115 MUST pass, **0 fail** (28 ungraded upstream) | [`docs/official-tck-findings.md`](docs/official-tck-findings.md), [`tck/untested-musts.toml`](tck/untested-musts.toml) |
| **ACTS** (`a2a-itk`) | JSON-RPC, gRPC, HTTP+JSON | **Conformant on all 3 bindings**: JSON-RPC 101/101, gRPC 88/88, HTTP+JSON 94/94 | [`acts/reports/2026-10-08/`](acts/reports/2026-10-08/) |
| **In-Repo TCK** (`a2a-tck`) | JSON-RPC, REST, WebSocket, gRPC + cross-binding equivalence | Gated on every push and pull request | [`.github/workflows/tck.yml`](.github/workflows/tck.yml) |

[ROADMAP.md](ROADMAP.md) is the honest counterpart to this section: it tracks verification gaps, open design decisions, and items remaining before `1.0`.

## Stability

All crates follow [Semantic Versioning 2.0.0](https://semver.org/). During `0.x`, breaking changes follow [STABILITY.md](STABILITY.md): deprecate for at least one minor release before removing, batch breaking changes into at most one minor release per month, document migrations under `### Breaking Changes` and observable shifts under `### Behaviour Changes`, and verify API compatibility with `cargo-semver-checks` on every pull request.

All public extension-point traits in `a2a-protocol-server` — including `AgentExecutor`, `TaskStore`, `PushConfigStore`, `PushSender`, `PushOutbox`, `ServerInterceptor`, `TenantResolver`, `Metrics`, `Dispatcher`, `AgentCardProducer`, `ExtendedCardProvider`, `PushConfigCipher`, `ContentCipher` (`encryption`), `RateLimitCounter`, `QuotaBackend`, `LeaseStore`, `TurnClaimStore`, `HaltStore`, `AuditStore` (`audit`), `Tool`/`ToolModel`/`StepJournal`/`ToolPolicy` (`tool-loop`), and the event-queue traits — are **unsealed and will stay that way**: they are the seams where deployments plug in custom infrastructure, and the out-of-workspace [`a2a-protocol-slimrpc`](bindings/a2a-protocol-slimrpc) binding builds directly on them. New trait methods are always added with defaults so external implementations keep compiling ([CONTRIBUTING.md](CONTRIBUTING.md#extending-a-public-trait)). Protocol enums and key structs that can grow with the specification are marked `#[non_exhaustive]` (with three closed JSON-RPC/OpenAPI exceptions: `ApiKeyLocation`, `JsonRpcResponse`, and `JsonRpcRequestId`).

## Minimum Supported Rust Version

Rust **1.94** or later (stable), edition 2024.

The MSRV is treated as part of the public API: raising it requires a **minor** version bump, never a patch, and only happens for a justified language/stdlib capability or direct dependency major version — never a transitive dependency. The edition-2024 resolver (`resolver = "3"`) selects MSRV-compatible dependency versions, and CI builds and tests the workspace on Rust 1.94. When depending directly on the git repository, use Rust 1.94+ (edition-2024-aware Cargo) and prefer pinning by full 40-character commit SHA. Full policy in [STABILITY.md](STABILITY.md#5-minimum-supported-rust-version).

## Contributing

Contributions are welcome — see [CONTRIBUTING.md](CONTRIBUTING.md) for coding
standards, testing requirements, and quality gates, and
[GOVERNANCE.md](GOVERNANCE.md) for how decisions get made. Participation is
governed by the [Code of Conduct](CODE_OF_CONDUCT.md) (Contributor Covenant
2.1).

[ROADMAP.md](ROADMAP.md) lists what is committed for upcoming releases,
alongside the verification gaps and open questions noted under
[Project Status](#project-status).

Every commit must be signed off under the
[Developer Certificate of Origin](DCO) (`git commit -s`) by a human git author;
CI enforces this. [PROVENANCE.md](PROVENANCE.md) documents this project's use
of AI coding assistants, the provenance of third-party material in the tree,
and the blanket DCO certification covering commits made before the DCO was
adopted.

To report a security vulnerability, follow [SECURITY.md](SECURITY.md) — not the
public issue tracker.

## License

Apache-2.0 — see [LICENSE](LICENSE), and [NOTICE](NOTICE) for the project's
copyright notice and third-party attributions.
