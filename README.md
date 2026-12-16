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
[![ACTS & Nightly](https://github.com/tomtom215/a2a-rust/actions/workflows/nightly.yml/badge.svg)](https://github.com/tomtom215/a2a-rust/actions/workflows/nightly.yml)
[![Crates.io](https://img.shields.io/crates/v/a2a-protocol-sdk.svg)](https://crates.io/crates/a2a-protocol-sdk)
[![docs.rs](https://img.shields.io/docsrs/a2a-protocol-sdk)](https://docs.rs/a2a-protocol-sdk)
[![Guide](https://img.shields.io/badge/guide-a2a--rust.com-blue)](https://a2a-rust.com)
[![MSRV](https://img.shields.io/badge/rust-1.94%2B-orange.svg)](https://a2a-rust.com/getting-started/installation.html)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

Pure-Rust (no OpenSSL, `#![forbid(unsafe_code)]`) implementation of the [**Agent2Agent (A2A) protocol**](https://a2a-protocol.org/) v1.0.1 (wire version `1.0`) for building, connecting, and orchestrating AI agents across JSON-RPC 2.0, HTTP+JSON (REST), gRPC, and WebSocket. Pluggable storage, multi-agent delegation, enterprise authentication, OpenTelemetry observability, and tamper-evident audit trails live in modular crates so you link only what you need.

*Independent project — not affiliated with, endorsed by, or governed by the A2A project, the Linux Foundation, or Google (for the A2A project's official Rust SDK, see [`a2aproject/a2a-rs`](https://github.com/a2aproject/a2a-rs)).*

## Quick Start

```toml
[dependencies]
a2a-protocol-sdk = "0.16"
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
```

*`0.16` is the latest published release on [crates.io](https://crates.io/crates/a2a-protocol-sdk); `main` prepares `0.17` (`a2a-protocol-sdk = { git = "https://github.com/tomtom215/a2a-rust" }`).*

```rust,no_run
use std::sync::Arc;

use a2a_protocol_sdk::prelude::*;

struct MyAgent;

agent_executor!(MyAgent, |ctx, queue| async {
    let who = ctx.message.text().unwrap_or("world");
    EventEmitter::new(ctx, queue)
        .complete_with_text(format!("Hello, {who}!"))
        .await
});

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = "http://127.0.0.1:3000";
    let card = AgentCard::new("hello", "1.0.0", AgentInterface::jsonrpc(url))
        .with_description("An example agent")
        .with_skill(AgentSkill::new("greet", "Greet", "Says hello").with_tags(["greeting"]))
        .with_streaming(true);
    let handler = Arc::new(RequestHandlerBuilder::new(MyAgent).with_agent_card(card).build()?);
    let server = Server::bind("127.0.0.1:3000").await?;
    let serving = tokio::spawn(server.serve_with_shutdown(JsonRpcDispatcher::new(handler), shutdown_signal()));

    let client = ClientBuilder::new(url).build()?;
    let reply = client
        .send_message(MessageSendParams::new(Message::user_text("m1", "Tom")))
        .await?;
    if let SendMessageResponse::Task(task) = reply {
        println!("{}", task.text().unwrap_or("(no text)")); // Hello, Tom!
    }

    let mut stream = client
        .stream_message(MessageSendParams::new(Message::user_text("m2", "Ana")))
        .await?;
    while let Some(event) = stream.next().await {
        match event? {
            StreamResponse::StatusUpdate(ev) => println!("status: {:?}", ev.status.state),
            StreamResponse::ArtifactUpdate(ev) => println!("artifact: {}", ev.artifact.id),
            _ => {}
        }
    }
    serving.abort();
    Ok(())
}
```

Compiles on default features alone and is verified as a doctest in workspace CI (`a2a-book-tests`). See the [full guide](https://a2a-rust.com) for REST, gRPC, WebSocket, and production configuration.

## Highlights

- **All 11 A2A methods across 4 transports:** JSON-RPC 2.0, HTTP+JSON (REST), gRPC (`grpc`), and custom §12 WebSocket (`websocket`) for both client and server, with SSE `Last-Event-ID` resumption, opt-in `compat-v0` (`v0.3.0` interop), and early `v1.1` preview types.
- **Production server framework:** Raw `hyper` 1.x core (zero web-framework lock-in) plus optional Axum (`axum`) and Tower `Service` dispatchers, bounded graceful draining (`Server::serve_with_shutdown`), `/health` / `/ready` / `/load`, and in-memory, SQLite (`sqlite`), or horizontally scalable PostgreSQL (`postgres`) stores with fail-closed multi-tenancy.
- **Client & swarm orchestration:** `ClientBuilder::connect` discovery, `AgentCatalog`, jittered retries with retry budgets, EWMA load-aware balancing, `DelegationGroup` fan-out, hierarchical `LeaseGroup` / `RenewalWheel`, hop-shrinking budgets, fenced delegation journals, in-flight task steering, and authenticated `/admin/v1/{halts,leases}` ([extensions](https://a2a-rust.com/reference/swarm-extensions.html)).
- **Security & post-quantum readiness:** `rustls` + `aws-lc-rs` default (`crypto-ring` opt-in), hybrid post-quantum TLS 1.3 (`X25519MLKEM768` / `MLKEM1024`), RFC 8785 JWS and RFC 9964 `ML-DSA` Agent Card signing, bearer / API-key / JWT / OIDC / mTLS / DPoP / SPIFFE auth, SSRF/DNS-pinning guards, and fail-closed plaintext credential protection.
- **Observability, tool loops & compliance:** Default `tracing` + `otel` API instrumentation with opt-in `otlp` export (`a2a-protocol-telemetry`, Prometheus, Langfuse), [Grafana dashboards & Prometheus alerts](https://a2a-rust.com/deployment/observability/dashboards.html), bounded LLM `ToolLoop` + Agent Skills (`a2a-tool-loop`, `a2a-skills`), and tamper-evident hash-chained audit trails + GDPR controller (`a2a-audit`).
- **Safe & hermetic builds:** `#![forbid(unsafe_code)]` across all 12 workspace library crates and `a2a-rust-cli`, offline pure-Rust protobuf codegen (no external `protoc` required), and MSRV **1.94** (edition 2024).

## Crates

| Crate | Role |
|---|---|
| [`a2a-protocol-types`](crates/a2a-protocol-types) | Pure A2A wire types and `ProtocolVersion` (`serde` only; optional `proto`, `signing`, `compat-v0`) |
| [`a2a-protocol-net`](crates/a2a-protocol-net) | Shared outbound HTTP proxy rules, fail-closed `ProxyConnector`, rustls roots, PQ TLS policy, SSRF guards |
| [`a2a-protocol-extensions`](crates/a2a-protocol-extensions) | Optional `a2a-rust.com` control-plane schemas (idempotency, leases, budgets, halts, lineage, steering, provenance, approvals, audit) |
| [`a2a-protocol-telemetry`](crates/a2a-protocol-telemetry) | Standalone OpenTelemetry OTLP / Prometheus / Langfuse exporter (`hyper` + `rustls`, no server dependency) |
| [`a2a-protocol-client`](crates/a2a-protocol-client) | Async client (JSON-RPC, REST, WebSocket, gRPC), discovery, `AgentCatalog`, balancing, delegation, admin clients |
| [`a2a-protocol-server`](crates/a2a-protocol-server) | Server framework: `RequestHandler`, dispatchers, plugins, multi-agent router, stores, auth, push, admin control plane |
| [`a2a-audit`](crates/a2a-audit) | Tamper-evident hash-chained `AuditLog`, encrypted disk WAL, crypto-shredding privacy, GDPR `CallerDataController` |
| [`a2a-swarm`](crates/a2a-swarm) | Multi-agent swarm control plane: SQLite/PostgreSQL lease/halt/delegation stores and kill-switch conformance |
| [`a2a-tool-loop`](crates/a2a-tool-loop) | Bounded LLM tool-calling loop, OpenAI-compatible chat model, durable step journals, GenAI telemetry |
| [`a2a-skills`](crates/a2a-skills) | Agent Skills discovery, lenient YAML frontmatter parser, confined resource reader, tool-loop adapters |
| [`a2a-protocol-sdk`](crates/a2a-protocol-sdk) | Umbrella crate re-exporting core + feature-gated companion crates and `prelude` |

`a2a-protocol-client` and `a2a-protocol-server` are siblings — neither depends on the other. The workspace also includes two unpublished (`publish = false`) crates built from source: [`a2a-protocol-discovery`](crates/a2a-protocol-discovery) (local-network mDNS / DNS-SD) and [`a2a-rust-cli`](tools/a2a-cli) (command-line client and offline card/audit verifier; [CLI reference](https://a2a-rust.com/reference/cli.html)). Full workspace map: [`crates/README.md`](crates/README.md) · [Project Structure](https://a2a-rust.com/getting-started/project-structure.html).

## Flagship Examples

| Example | What it demonstrates | Run |
|---|---|---|
| [`hello-agent`](examples/hello-agent) | Smallest complete agent — one file, prelude-only, default features | `cargo run -p hello-agent` |
| [`echo-agent`](examples/echo-agent) | All 11 A2A methods over all 4 bindings with live 44-cell coverage matrix | `cargo run -p echo-agent` |
| [`incident-response`](examples/incident-response) | 3-agent multi-turn triage (`INPUT_REQUIRED`, delegation, streaming, cancel, 16 hardening checks) | `cargo run --manifest-path examples/incident-response/Cargo.toml` |
| [`deploy-agent`](examples/deploy-agent) | Container/Kubernetes-ready agent (`/health`, `/ready`, `SIGTERM` drain, Dockerfile, manifest) | `cargo run --manifest-path examples/deploy-agent/Cargo.toml` |

Browse all 15 runnable examples in [`examples/README.md`](examples/README.md) and the [Examples Guide](https://a2a-rust.com/examples/overview.html).

## Command Line

`a2a-rust-cli` (`tools/a2a-cli`, unpublished workspace binary) speaks all four bindings, prints raw wire JSON, manages admin halts/leases, and verifies signed Agent Cards and exported audit chains offline:

```bash
cargo run -p a2a-cli -- card http://127.0.0.1:3000
cargo run -p a2a-cli -- send http://127.0.0.1:3000 "hello"
cargo run -p a2a-cli -- stream http://127.0.0.1:3000 "hello"
```

Full flags, admin subcommands, and exit codes: [`tools/a2a-cli/README.md`](tools/a2a-cli/README.md) · [CLI Reference](https://a2a-rust.com/reference/cli.html).

## Architecture

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="book/src/images/diagrams/ba-request-lifecycle.dark.svg">
    <img alt="A2A request lifecycle across Dispatchers, RequestHandler, Interceptors, AgentExecutor, EventQueue, and Stores/Push" src="book/src/images/diagrams/ba-request-lifecycle.light.svg" width="840">
  </picture>
</p>

1. **You implement `AgentExecutor`** — your agent logic, emitting task status and artifact updates via `EventEmitter` / `EventQueueWriter`.
2. **`RequestHandler` orchestrates** — task lifecycle, state transitions, pluggable stores, turn claims, halts, push notifications, audit hooks, and interceptors.
3. **Dispatchers terminate transports** — `JsonRpcDispatcher`, `RestDispatcher`, `CombinedDispatcher`, `AdminDispatcher`, `RestRouter` / `A2aRouter` (`axum`), `WebSocketDispatcher`, and `GrpcDispatcher` ([Transport Layers](https://a2a-rust.com/concepts/transport-layers.html)).

All 11 A2A v1.0 methods are served over JSON-RPC 2.0, HTTP+JSON (REST), gRPC (`lf.a2a.v1.A2AService`), and custom §12 WebSocket (`https://a2a-rust.com/bindings/websocket/v1`):

| Method | HTTP+JSON (REST) | JSON-RPC / gRPC / WS |
|---|---|---|
| `SendMessage` / `SendStreamingMessage` | `POST /message:send` · `POST /message:stream` | Unary / SSE stream |
| `GetTask` / `ListTasks` / `CancelTask` | `GET /tasks/{id}` · `GET /tasks` · `POST /tasks/{id}:cancel` | Unary |
| `SubscribeToTask` | `GET\|POST /tasks/{id}:subscribe` | SSE stream |
| `Create`/`Get`/`List`/`DeleteTaskPushNotificationConfig` | `POST`/`GET`/`DELETE /tasks/{id}/pushNotificationConfigs[/{configId}]` | Unary |
| `GetExtendedAgentCard` | `GET /extendedAgentCard` | Unary |

*(Early `v1.1` preview also includes `SendLiveMessage` and `TaskView`.)*

## Conformance

| Suite | Scope | Measured Result | Evidence |
|---|---|---|---|
| **Official `a2a-tck`** (`5e6f37c`) | Full, minimal, & required-extension profiles (JSON-RPC, HTTP+JSON, gRPC) | **87 / 115 MUST pass, 0 fail** (5 skipped, 7 manual, 16 untested upstream); minimal 65 MUST pass | [`SPEC_COMPLIANCE.md`](SPEC_COMPLIANCE.md), [`.github/workflows/ci.yml`](.github/workflows/ci.yml) |
| **Go `a2a-inspector`** (`v1.0.0-alpha.2`) | Live SUT inspection across JSON-RPC, HTTP+JSON, and gRPC | **0 findings** across all 3 bindings | [`.github/workflows/ci.yml`](.github/workflows/ci.yml) |
| **Official `a2a-itk` ACTS** (`604239c6`) | JSON-RPC, gRPC, HTTP+JSON (v1.0) | **v1.0 conformant:** JSON-RPC 101/101, gRPC 88/88, HTTP+JSON 94/94 *(draft v1.1 not claimed complete)* | [`SPEC_COMPLIANCE.md`](SPEC_COMPLIANCE.md), [`.github/workflows/nightly.yml`](.github/workflows/nightly.yml) |
| **4-Binding Equivalence & Interop** | JSON-RPC, REST, gRPC, and custom §12 WebSocket (`BIND-EQUIV-*`) + Go/Python interop | Gated in CI & nightly interop | [`crates/a2a-protocol-sdk/tests/binding_equivalence/`](crates/a2a-protocol-sdk/tests/binding_equivalence/) |

Full conformance boundaries and claims live in the [Conformance Statement](https://a2a-rust.com/reference/conformance-statement.html) and [`SPEC_COMPLIANCE.md`](SPEC_COMPLIANCE.md). Verification gaps and `1.0` graduation criteria are tracked in [`ROADMAP.md`](ROADMAP.md) and [`STABILITY.md`](STABILITY.md).

## Development & Verification

```bash
cargo test --workspace --all-features                       # Unit, integration, and doctests
cargo clippy --workspace --all-targets --all-features -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features
```

## Contributing & License

Contributions are welcome — see [`CONTRIBUTING.md`](CONTRIBUTING.md) (all commits require DCO sign-off via `git commit -s`), [`GOVERNANCE.md`](GOVERNANCE.md), [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md), and [`PROVENANCE.md`](PROVENANCE.md). Report security vulnerabilities privately per [`SECURITY.md`](SECURITY.md).

Licensed under the **Apache License 2.0** — see [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).
