# Installation

## Requirements

- **Rust 1.94+** (stable; edition 2024; CI tests the MSRV and current stable)
- **No external `protoc` required:** protobuf and gRPC bindings are pre-generated in pure Rust (`tools/a2a-codegen`), so `cargo build -p a2a-protocol-sdk --features grpc` works offline without installing `protoc`.

## Adding to Your Project

The easiest way to use a2a-rust is through the umbrella SDK crate, which re-exports core types, client, server, extensions, and optional companion crates behind feature flags:

```toml
[dependencies]
a2a-protocol-sdk = "0.17"
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
```

## Individual Crates

a2a-rust is split into **eleven publishable crates** plus one unpublished local-network discovery crate (`a2a-protocol-discovery`). Depend on individual crates when you want a smaller compile graph (for example, a client-only CLI or a standalone audit consumer):

| Crate | Published | Default features | Role |
|---|---|---|---|
| `a2a-protocol-types` | Yes | *(none)* | Pure A2A v1.0 wire types and `ProtocolVersion` (`serde` only; optional `proto`, `signing`, `compat-v0`) |
| `a2a-protocol-extensions` | Yes | *(none)* | Optional `a2a-rust.com` control-plane schemas (idempotency, leases, budgets, halts, lineage, steering, provenance, approvals, audit) |
| `a2a-protocol-net` | Yes | `tls-rustls`, `tracing` | Shared outbound HTTP proxy rules, fail-closed `ProxyConnector`, rustls roots, PQ TLS policy, SSRF/DNS guards |
| `a2a-protocol-telemetry` | Yes | `crypto-aws-lc-rs` | Standalone OpenTelemetry OTLP / Prometheus / Langfuse exporter (`hyper` + `rustls`, no server dependency) |
| `a2a-protocol-client` | Yes | `tls-rustls`, `tracing`, `otel`, `webhook` | Async client (JSON-RPC, REST, WebSocket, gRPC), discovery, `AgentCatalog`, balancing, delegation, admin clients |
| `a2a-protocol-server` | Yes | `tracing`, `otel`, `tls-rustls` | Server framework: `RequestHandler`, dispatchers, plugins, multi-agent router, stores, auth, push, admin control plane |
| `a2a-audit` | Yes | `crypto-aws-lc-rs`, `tracing` | Tamper-evident hash-chained `AuditLog`, encrypted disk WAL, crypto-shredding privacy, GDPR `CallerDataController`, `AuditPlugin` |
| `a2a-swarm` | Yes | `tracing` | Multi-agent swarm control plane: SQLite/PostgreSQL lease, halt, and delegation-journal stores plus kill-switch conformance |
| `a2a-tool-loop` | Yes | `crypto-aws-lc-rs`, `tls-rustls`, `tracing`, `otel` | Bounded LLM tool-calling loop, OpenAI-compatible chat model, durable step journals, `AuditedPolicy`, GenAI telemetry |
| `a2a-skills` | Yes | `tool-loop`, `tracing` | Agent Skills catalog, frontmatter validation, confined resource reader, and tool-loop activation adapters |
| `a2a-protocol-sdk` | Yes | `tls-rustls`, `tracing`, `otel`, `webhook` | Umbrella crate re-exporting core + feature-gated companion crates and `prelude` |
| `a2a-protocol-discovery` | No (`publish = false`) | `tls-rustls` | Local-network mDNS / DNS-SD agent announcement and browsing (depend via git or path) |

```toml
# Pure A2A v1.0 wire types (no I/O, no async runtime)
a2a-protocol-types = "0.17"

# Client + standalone OTLP export (no server dependency)
a2a-protocol-client = "0.17"
a2a-protocol-telemetry = "0.17"

# Server + opt-in audit and tool-loop crates
a2a-protocol-server = "0.17"
a2a-audit = "0.17"
a2a-tool-loop = "0.17"
```

## Feature Flags

Features are off by default to minimize compile times and dependency trees, with
these exceptions. **`tls-rustls` is on by default** for `a2a-protocol-client`,
`a2a-protocol-server` and `a2a-protocol-sdk`, because the A2A spec serves agents
over HTTPS and the client, the bundled push sender and the server's JWKS, OIDC
and model-endpoint fetches must reach them out of the box.
**`tracing` and `otel` are on by default** for `a2a-protocol-client`,
`a2a-protocol-server` and `a2a-protocol-sdk`, so a default build logs through,
and records OpenTelemetry spans and metrics with, whatever `tracing` subscriber
and provider the application installs. **`webhook` is on by default** for the
client and the SDK. `otlp` (`Telemetry` and OTLP export) is opt-in everywhere so
minimal builds do not link tonic and the OTLP exporters.
`default-features = false` removes a crate's defaults — on the SDK too, which
takes the client and server without theirs: an SDK built that way has no rustls,
no logging, no OpenTelemetry and no webhook receiver.

Some features turn on others. The two diagrams below summarize feature
forwarding across the SDK's defaults, transports, telemetry, and opt-in add-on
crates:

<figure class="diagram">
<a href="../images/diagrams/gs-feature-map-core.light.svg"><img class="diagram-light" src="../images/diagrams/gs-feature-map-core.light.svg" alt="Core feature implications: otel-prometheus and otlp-json turn on otlp, otlp turns on otel, otel turns on tracing; grpc-tls turns on grpc and tls-rustls, and grpc turns on types proto. SDK defaults are otel, tracing, tls-rustls, and webhook."></a>
<a href="../images/diagrams/gs-feature-map-core.dark.svg"><img class="diagram-dark" src="../images/diagrams/gs-feature-map-core.dark.svg" alt=""></a>
<figcaption>Core transport and telemetry feature implications. The SDK's default set is <code>otel</code>, <code>tracing</code>, <code>tls-rustls</code>, and <code>webhook</code> (<code>otlp</code> is opt-in).</figcaption>
</figure>

<figure class="diagram">
<a href="../images/diagrams/gs-feature-map-addons.light.svg"><img class="diagram-light" src="../images/diagrams/gs-feature-map-addons.light.svg" alt="Add-on feature implications: audit enables a2a-audit and extensions audit which implies signing; skills enables a2a-skills and tool-loop which enables a2a-tool-loop; sqlite and postgres enable SQL backends across server, swarm, audit, and tool-loop."></a>
<a href="../images/diagrams/gs-feature-map-addons.dark.svg"><img class="diagram-dark" src="../images/diagrams/gs-feature-map-addons.dark.svg" alt=""></a>
<figcaption>Opt-in compliance, storage, and agent add-on feature forwarding.</figcaption>
</figure>

### `a2a-protocol-types`

| Feature | Description |
|---------|-------------|
| `crypto-aws-lc-rs` | Default cryptographic backend (`aws-lc-rs`) for signing |
| `crypto-ring` | Alternative `ring` cryptographic backend (zero `aws-lc-rs` dependency) |
| `signing` | JWS and RFC 9964 `ML-DSA` agent card signing with RFC 8785 canonicalization (`aws-lc-rs`) |
| `signing-ring` | JWS agent card signing backed by `ring` (`crypto-ring`) |
| `proto` | Canonical protobuf message types and JSON⇄proto conversions (turned on by `grpc`) |
| `compat-v0` | Opt-in A2A `v0.3.0` wire compatibility layer (fail-closed when disabled) |

### `a2a-protocol-net`

| Feature | Description |
|---------|-------------|
| `tls-rustls` | Shared outbound HTTPS proxy connector and rustls root store (`aws-lc-rs`, on by default) |
| `tls-rustls-ring` | Shared outbound HTTPS connector backed by `ring` (`crypto-ring`) |
| `tls-rustls-custom` | Shared rustls connector accepting a caller-supplied `CryptoProvider` |
| `crypto-aws-lc-rs` / `crypto-ring` | Select the underlying TLS cryptographic provider |
| `tracing` | Structured diagnostics for outbound proxy and DNS checks (on by default) |
| `compression` | HTTP `gzip`, `zstd`, and `brotli` body codecs |

### `a2a-protocol-extensions`

| Feature | Description |
|---------|-------------|
| `crypto-aws-lc-rs` / `crypto-ring` | Cryptographic backend selection (`aws-lc-rs` or `ring`) |
| `signing` / `signing-ring` | JWS signing and digest helpers for approval actions and content provenance |
| `audit` / `audit-ring` | Tamper-evident audit record schemas, SHA-256 hash chains, signed checkpoints, and chain verification (implies `signing` / `signing-ring`) |

### `a2a-protocol-telemetry`

| Feature | Description |
|---------|-------------|
| `crypto-aws-lc-rs` | Default TLS backend for OTLP exporters (on by default) |
| `crypto-ring` | Alternative `ring` TLS backend for OTLP exporters |
| `prometheus` | Enables `OTEL_METRICS_EXPORTER=prometheus` to serve `/metrics` or expose `PrometheusScrape` |
| `otlp-json` | Enables OTLP/HTTP with JSON bodies (`OtlpProtocol::HttpJson`) |

### `a2a-protocol-client`

| Feature | Description |
|---------|-------------|
| `crypto-aws-lc-rs` | Default `aws-lc-rs` cryptographic backend with post-quantum TLS 1.3 preference (enabled by `tls-rustls`/`grpc-tls`/`webhook`) |
| `crypto-ring` | Alternative `ring` cryptographic backend (zero `aws-lc-rs` dependency when used with `default-features = false`) |
| `tls-rustls` | HTTPS via rustls (no OpenSSL required); on by default |
| `signing` | Forwards `a2a-protocol-types/signing`, and lets card discovery verify signatures: pass the keys you trust to `CardFetchOptions::with_signature_keys` and a `_with_options` fetch verifies the card, refusing an unsigned one unless `with_require_signature(false)`; `fetch_jwks` fetches a key set. Nothing is verified by default, and the client never signs. `verify_agent_card` checks a card you already hold |
| `tracing` | Structured logging via the `tracing` crate, and a `CLIENT` span per call; on by default |
| `otel` | Each call's `traceparent` names the call's own span when a `tracing-opentelemetry` layer records it (implies `tracing`); on by default |
| `websocket` | WebSocket transport via `tokio-tungstenite` |
| `grpc` | gRPC transport via `tonic` (plaintext) |
| `grpc-tls` | gRPC over TLS — `grpc` + tonic's rustls connector (independent of `tls-rustls`); needed for `https://` gRPC endpoints and for the default dialling of a bare non-loopback `host:port` target |
| `compression` | Opt-in HTTP wire compression (`gzip`, `zstd`, `br`) with bounded streaming decompression |
| `compat-v0` | Opt-in A2A `v0.3.0` (plus `v0.2.x` / `v0.1.0` JSON-RPC) wire compatibility and version negotiation |
| `testing` | A scripted hostile peer (`testing::ScriptedPeer`) that stalls, cuts off, mis-frames or refuses on each binding, for testing code that calls agents |
| `webhook` | The push-notification webhook receiver (`webhook::WebhookReceiver`): token and `Authorization` checks, task-id check, duplicate suppression, optional rate limit (spec §4.3.3, §13.2); on by default |

### `a2a-protocol-server`

| Feature | Description |
|---------|-------------|
| `crypto-aws-lc-rs` | Default `aws-lc-rs` cryptographic backend with post-quantum TLS 1.3 preference (enabled by TLS, signing, auth, and encryption features) |
| `crypto-ring` | Alternative `ring` cryptographic backend |
| `signing` | Forwards `a2a-protocol-types/signing`; adds `RequestHandlerBuilder::with_content_signer`, which signs every artifact, status message and direct reply the server sends, not a task's history (ADR 0027). The server never signs or verifies the card it serves: sign it with `sign_card_es256` before handing it to the builder |
| `tracing` | Structured logging via the `tracing` crate (on by default) |
| `tls-rustls` | HTTPS delivery for the bundled push-notification sender; HTTPS on the server's own listener (`Server::with_tls`, `Server::with_tls_pem`); `MutualTlsAuthInterceptor`, which names a caller from its client certificate (also available with `grpc-tls`); on by default since 0.16.0 |
| `sqlite` | SQLite-backed task and push config stores via `sqlx` |
| `postgres` | PostgreSQL-backed task and push config stores via `sqlx` |
| `websocket` | WebSocket transport via `tokio-tungstenite` |
| `grpc` | gRPC transport via `tonic` |
| `grpc-tls` | TLS on the gRPC listener (`GrpcDispatcher::with_tls`); implies `grpc` |
| `compression` | Opt-in HTTP wire compression (`gzip`, `zstd`, `br`) with bounded streaming decompression |
| `compat-v0` | Opt-in A2A `v0.3.0` server wire compatibility across JSON-RPC, REST `/v1/...`, gRPC `a2a.v1.A2AService`, and dual-version cards |
| `otel` | `OtelMetrics` and the spans' OpenTelemetry bridge, through the API only (on by default) |
| `otlp` | `Telemetry` (backed by the standalone `a2a-protocol-telemetry` crate): OTLP export of traces, metrics and logs, gRPC or HTTP/protobuf, with a Langfuse preset (implies `otel`) |
| `otlp-json` | OTLP/HTTP with JSON bodies (`OtlpProtocol::HttpJson`); off by default because it would also make JSON the default of an application's own `opentelemetry-otlp` exporters (implies `otlp`) |
| `otel-prometheus` | `OTEL_METRICS_EXPORTER=prometheus`: serve the metrics at `/metrics` for a Prometheus that scrapes, with no collector in between; off by default because it adds `opentelemetry-prometheus` and a listener (implies `otlp`) |
| `conformance` | A harness that grades an `AgentExecutor` against the protocol's invariants |
| `axum` | Axum framework integration (`RestRouter`) |
| `auth-jwt` | JWT bearer-token authentication (`JwtAuthInterceptor`) |
| `encryption` | Encryption at rest for task content (`EncryptedTaskStore`) |

### `a2a-protocol-sdk` (umbrella)

| Feature | Description |
|---------|-------------|
| `signing` | Enables signing across types, extensions, client, server, and (when enabled) `a2a-audit` |
| `proto` | Enables canonical protobuf message types and conversions in `a2a-protocol-types` |
| `tracing` | Enables tracing across client, server, swarm, and enabled companion crates (on by default) |
| `tls-rustls` | Enables HTTPS in the client, TLS push delivery and `Server::with_tls` in the server, swarm, and (when enabled) `a2a-tool-loop` (on by default) |
| `grpc` | Enables gRPC across client and server |
| `grpc-tls` | Enables gRPC over TLS in the client and on the server's gRPC listener |
| `websocket` | Enables WebSocket across client and server |
| `sqlite` | Enables SQLite stores across server, swarm, and (when enabled) `a2a-audit` and `a2a-tool-loop` |
| `postgres` | Enables PostgreSQL stores across server, swarm, and (when enabled) `a2a-audit` and `a2a-tool-loop` |
| `otel` | Enables `otel` across server, client, and (when enabled) `a2a-tool-loop` and `a2a-skills` (on by default) |
| `otlp` | Enables the server's `otlp`: `Telemetry` (via `a2a-protocol-telemetry`) and OTLP export (opt-in) |
| `otlp-json` | Enables the server's `otlp-json`: OTLP/HTTP with JSON bodies (off by default) |
| `otel-prometheus` | Enables the server's `otel-prometheus`: `OTEL_METRICS_EXPORTER=prometheus` serves `/metrics` (off by default; implies `otlp`) |
| `axum` | Enables Axum integration in the server |
| `tool-loop` | Enables `a2a-tool-loop` (re-exported at `a2a_protocol_sdk::tool_loop`) |
| `skills` | Enables `a2a-skills` (re-exported at `a2a_protocol_sdk::skills`; implies `tool-loop`) |
| `auth-jwt` | Enables JWT bearer-token authentication in the server |
| `encryption` | Enables encryption at rest across server task stores, `a2a-audit` privacy/WALs, and `a2a-tool-loop` step journals |
| `audit` | Enables `a2a-audit` (re-exported at `a2a_protocol_sdk::audit` and `a2a_protocol_sdk::gdpr`), `a2a-protocol-extensions/audit`, and `a2a-tool-loop?/audit` using `aws-lc-rs` |
| `webhook` | Enables the webhook receiver in the client (on by default) |
| `compression` | Enables HTTP/gRPC payload compression across client and server |
| `audit-ring` | Enables `a2a-audit` and `a2a-protocol-extensions/audit-ring` using `ring` instead of `aws-lc-rs` |
| `crypto-aws-lc-rs` / `crypto-ring` | Selects the cryptographic backend across the workspace |
| `compat-v0` | Enables opt-in A2A `v0.3.0` wire compatibility across types, client, and server |
| `testing` | Enables `client::testing::ScriptedPeer` fault-injecting loopback peer |
| `conformance` | Enables `server::conformance` executor invariant harness and `a2a-swarm` kill-switch checks |

### `a2a-audit`

| Feature | Description |
|---------|-------------|
| `crypto-aws-lc-rs` | Default `aws-lc-rs` cryptographic backend (on by default) |
| `crypto-ring` | Opt-in `ring` backend (zero `aws-lc-rs` dependency) |
| `tracing` | Structured logging via `tracing` (on by default) |
| `signing` | Signed audit checkpoints (ES256, Ed25519, RFC 9964 `ML-DSA`, and async KMS) |
| `encryption` | Subject crypto-shredding (`AuditPrivacy`) and encrypted disk WAL spool |
| `sqlite` | SQLite-backed `SqliteAuditStore` |
| `postgres` | PostgreSQL-backed `PostgresAuditStore` |

### `a2a-swarm`

| Feature | Description |
|---------|-------------|
| `tracing` | Structured logging via `tracing` (on by default) |
| `tls-rustls` | TLS-enabled client/server re-exports for swarm orchestration |
| `sqlite` | SQLite-backed lease, halt, and delegation-journal stores |
| `postgres` | PostgreSQL-backed lease, halt, and delegation-journal stores |
| `conformance` | Kill-switch and distributed lease conformance checks |

### `a2a-tool-loop`

| Feature | Description |
|---------|-------------|
| `crypto-aws-lc-rs` / `crypto-ring` | Cryptographic backend selection (`crypto-aws-lc-rs` on by default) |
| `tls-rustls` | HTTPS connections to model endpoints via rustls (on by default) |
| `tracing` | Structured logging (on by default) |
| `otel` | OpenTelemetry GenAI spans and metrics (on by default) |
| `encryption` | AES-256-GCM step-journal checkpoint sealing (`ToolLoop::with_journal_cipher`) |
| `audit` / `audit-ring` | `AuditedPolicy` integration with `a2a-audit` |
| `sqlite` / `postgres` | Durable SQL step journals |

### `a2a-skills`

| Feature | Description |
|---------|-------------|
| `tool-loop` | `ToolLoopSkillsExt` adapter for `a2a-tool-loop` (on by default) |
| `tracing` | Structured logging (on by default) |
| `otel` | OpenTelemetry skill activation metrics (implies `tool-loop`) |

### `a2a-protocol-discovery` (`publish = false`)

| Feature | Description |
|---------|-------------|
| `tls-rustls` | Fetch discovered cards over `https://` when an agent announces `scheme=https` (on by default) |

Enable features in your `Cargo.toml`:

```toml
[dependencies]
a2a-protocol-sdk = { version = "0.17", features = ["signing", "sqlite"] }

# Or with individual crates:
a2a-protocol-server = { version = "0.17", features = ["sqlite", "axum"] }
a2a-protocol-client = { version = "0.17", features = ["websocket"] }
```

## Verifying the Installation

Create a simple `main.rs` to verify everything compiles:

```rust,no_run
use a2a_protocol_sdk::prelude::*;

fn main() {
    // Create a task status
    let status = TaskStatus::new(TaskState::Submitted);
    println!("Task state: {:?}", status.state);

    // Create a message with a text part
    let part = Part::text("Hello, A2A!");
    println!("Part: {:?}", part);

    // Verify agent capabilities builder
    let caps = AgentCapabilities::none()
        .with_streaming(true)
        .with_push_notifications(false);
    println!("Capabilities: {:?}", caps);
}
```

Run it:

```bash
cargo run
```

If this compiles and runs, you're ready to go.

## Next Steps

- **[Quick Start](./quick-start.md)** — Build and run your first A2A agent from crates.io in under two minutes
- **[Your First Agent](./first-agent.md)** — Build a calculator agent and client from scratch
