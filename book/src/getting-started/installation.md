# Installation

## Requirements

- **Rust 1.94+** (stable; CI tests the MSRV and current stable)
- A working internet connection for downloading crates
- **`protoc`** (Protocol Buffers compiler) — bundled automatically: the `grpc`/`proto` build scripts use a vendored `protoc` (`protoc-bin-vendored`), so a clean `cargo build -p a2a-protocol-sdk --features grpc` works with no system install. Set the `PROTOC` environment variable only to override with your own binary (or on a platform the vendored binaries don't cover).

## Adding to Your Project

The easiest way to use a2a-rust is through the umbrella SDK crate, which re-exports everything you need:

```toml
[dependencies]
a2a-protocol-sdk = "0.17"
tokio = { version = "1", features = ["full"] }
```

The SDK crate re-exports `a2a-protocol-types`, `a2a-protocol-extensions`, `a2a-protocol-client`, and `a2a-protocol-server` so you only need one dependency.

## Individual Crates

If you prefer fine-grained control, depend on individual crates:

```toml
# Pure A2A v1.0 wire types (no I/O, no async runtime)
a2a-protocol-types = "0.17"

# Optional a2a-rust.com control-plane extensions (idempotency, leases, budgets, halts, audit, ...)
a2a-protocol-extensions = "0.17"

# Client only
a2a-protocol-client = "0.17"

# Server only
a2a-protocol-server = "0.17"

# Standalone OTLP exporter (usable from client-only apps or CLIs without the server crate)
a2a-protocol-telemetry = "0.17"
```

This is useful when:
- You're building a **client or CLI only** and don't need server types (pair `a2a-protocol-client` with `a2a-protocol-telemetry` if you want OTLP export)
- You're building a **server only** and don't need client types
- You want to minimize compile times and dependency trees

(`a2a-protocol-net` provides the shared outbound HTTP proxy and TLS root store used internally by client, server, and telemetry; `a2a-protocol-discovery` provides local mDNS/DNS-SD discovery as an unpublished workspace crate.)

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

Some features turn on others. The diagram below summarizes feature forwarding
across the core crates (`a2a-protocol-types`, `a2a-protocol-client`,
`a2a-protocol-server`, and `a2a-protocol-sdk`); `a2a-protocol-extensions` and
`a2a-protocol-telemetry` are tabulated below as well. `websocket`, `sqlite`,
`postgres`, `axum`, `tool-loop`, `auth-jwt` and `encryption` turn on no other
feature, and are left out. `skills` turns on `tool-loop` and is not drawn:

<figure class="diagram">
<a href="../images/diagrams/gs-feature-map.light.svg"><img class="diagram-light" src="../images/diagrams/gs-feature-map.light.svg" alt="Feature implications: otel-prometheus and otlp-json each turn on otlp, otlp turns on otel, otel turns on tracing; grpc-tls turns on grpc and tls-rustls, grpc turns on the types crate's proto; audit turns on signing via a2a-protocol-extensions. The SDK's defaults are otel, tracing, tls-rustls and webhook; otlp is opt-in."></a>
<a href="../images/diagrams/gs-feature-map.dark.svg"><img class="diagram-dark" src="../images/diagrams/gs-feature-map.dark.svg" alt=""></a>
<figcaption>Which feature turns on which. The SDK's default set is <code>otel</code>, <code>tracing</code>, <code>tls-rustls</code>, and <code>webhook</code> (<code>otlp</code> is opt-in).</figcaption>
</figure>

### `a2a-protocol-types`

| Feature | Description |
|---------|-------------|
| `signing` | JWS agent card signing, ES256 or EdDSA (Ed25519), with RFC 8785 canonicalization |
| `proto` | Canonical protobuf message types and the JSON⇄proto conversions (turned on by `grpc`) |

### `a2a-protocol-client`

| Feature | Description |
|---------|-------------|
| `tls-rustls` | HTTPS via rustls (no OpenSSL required); on by default |
| `signing` | Forwards `a2a-protocol-types/signing`, and lets card discovery verify signatures: pass the keys you trust to `CardFetchOptions::with_signature_keys` and a `_with_options` fetch verifies the card, refusing an unsigned one unless `with_require_signature(false)`; `fetch_jwks` fetches a key set. Nothing is verified by default, and the client never signs. `verify_agent_card` checks a card you already hold |
| `tracing` | Structured logging via the `tracing` crate, and a `CLIENT` span per call; on by default |
| `otel` | Each call's `traceparent` names the call's own span when a `tracing-opentelemetry` layer records it (implies `tracing`); on by default |
| `websocket` | WebSocket transport via `tokio-tungstenite` |
| `grpc` | gRPC transport via `tonic` (plaintext) |
| `grpc-tls` | gRPC over TLS — `grpc` + tonic's rustls connector (independent of `tls-rustls`); needed for `https://` gRPC endpoints and for the default dialling of a bare non-loopback `host:port` target |
| `testing` | A scripted hostile peer (`testing::ScriptedPeer`) that stalls, cuts off, mis-frames or refuses on each binding, for testing code that calls agents |
| `webhook` | The push-notification webhook receiver (`webhook::WebhookReceiver`): token and `Authorization` checks, task-id check, duplicate suppression, optional rate limit (spec §4.3.3, §13.2); on by default |

### `a2a-protocol-server`

| Feature | Description |
|---------|-------------|
| `signing` | Forwards `a2a-protocol-types/signing`; adds `RequestHandlerBuilder::with_content_signer`, which signs every artifact, status message and direct reply the server sends, not a task's history (ADR 0027). The server never signs or verifies the card it serves: sign it with `sign_card_es256` before handing it to the builder |
| `tracing` | Structured logging via the `tracing` crate (on by default) |
| `tls-rustls` | HTTPS delivery for the bundled push-notification sender; HTTPS on the server's own listener (`Server::with_tls`, `Server::with_tls_pem`); `MutualTlsAuthInterceptor`, which names a caller from its client certificate (also available with `grpc-tls`); on by default since 0.16.0 |
| `sqlite` | SQLite-backed task and push config stores via `sqlx` |
| `postgres` | PostgreSQL-backed task and push config stores via `sqlx` |
| `websocket` | WebSocket transport via `tokio-tungstenite` |
| `grpc` | gRPC transport via `tonic` |
| `grpc-tls` | TLS on the gRPC listener (`GrpcDispatcher::with_tls`); implies `grpc` |
| `otel` | `OtelMetrics` and the spans' OpenTelemetry bridge, through the API only (on by default) |
| `otlp` | `Telemetry` (backed by the standalone `a2a-protocol-telemetry` crate): OTLP export of traces, metrics and logs, gRPC or HTTP/protobuf, with a Langfuse preset (implies `otel`) |
| `otlp-json` | OTLP/HTTP with JSON bodies (`OtlpProtocol::HttpJson`); off by default because it would also make JSON the default of an application's own `opentelemetry-otlp` exporters (implies `otlp`) |
| `otel-prometheus` | `OTEL_METRICS_EXPORTER=prometheus`: serve the metrics at `/metrics` for a Prometheus that scrapes, with no collector in between; off by default because it adds `opentelemetry-prometheus` and a listener (implies `otlp`) |
| `conformance` | A harness that grades an `AgentExecutor` against the protocol's invariants |
| `axum` | Axum framework integration (`RestRouter`) |
| `tool-loop` | Tool calling inside a task: `tool_loop::ToolLoop`, `ToolLoopExecutor` and the chat-completions client `OpenAiChatModel` |
| `skills` | Agent Skills in the tool loop, scripts never run: `skills::SkillCatalog` and `ToolLoopExecutor::with_skills` (ADR 0035; implies `tool-loop`) |
| `auth-jwt` | JWT bearer-token authentication (`JwtAuthInterceptor`) |
| `encryption` | Encryption at rest for task content (`EncryptedTaskStore`) |
| `audit` | Tamper-evident audit trail (`RequestHandlerBuilder::with_audit`, ADR 0015): calls, runs, task events and cancel requests in a SHA-256 hash chain per tenant, signed checkpoints, legal holds, a six-month retention floor; SQLite/PostgreSQL audit stores with those features |

### `a2a-protocol-sdk` (umbrella)

| Feature | Description |
|---------|-------------|
| `signing` | Enables signing across types, extensions, client, and server |
| `proto` | Enables canonical protobuf message types and conversions in `a2a-protocol-types` |
| `tracing` | Enables tracing across client and server (on by default) |
| `tls-rustls` | Enables HTTPS in the client, TLS push delivery in the server, and `Server::with_tls` on the server's own listener (on by default) |
| `grpc` | Enables gRPC across client and server |
| `grpc-tls` | Enables gRPC over TLS in the client and on the server's gRPC listener |
| `websocket` | Enables WebSocket across client and server |
| `sqlite` | Enables SQLite stores in the server |
| `postgres` | Enables PostgreSQL stores in the server |
| `otel` | Enables `otel` in the server and the client (on by default) |
| `otlp` | Enables the server's `otlp`: `Telemetry` (via `a2a-protocol-telemetry`) and OTLP export (opt-in) |
| `otlp-json` | Enables the server's `otlp-json`: OTLP/HTTP with JSON bodies (off by default) |
| `otel-prometheus` | Enables the server's `otel-prometheus`: `OTEL_METRICS_EXPORTER=prometheus` serves `/metrics` (off by default; implies `otlp`) |
| `axum` | Enables Axum integration in the server |
| `tool-loop` | Enables `tool-loop` in the server (`server::tool_loop`) |
| `skills` | Enables `skills` in the server (`server::skills`; implies `tool-loop`) |
| `auth-jwt` | Enables JWT bearer-token authentication in the server |
| `encryption` | Enables encryption at rest for task content in the server |
| `audit` | Enables the audit trail in the server and its record types in `a2a-protocol-extensions` |
| `webhook` | Enables the webhook receiver in the client (on by default) |
| `testing` | Enables `client::testing::ScriptedPeer` fault-injecting loopback peer |
| `conformance` | Enables `server::conformance` executor invariant harness |

### `a2a-protocol-extensions`

| Feature | Description |
|---------|-------------|
| `signing` | Enables JWS signing and digest helpers for approval actions and content provenance (forwards `a2a-protocol-types/signing`) |
| `audit` | Enables tamper-evident audit record schemas, SHA-256 hash chains, ES256/Ed25519-signed checkpoints, and chain verification (implies `signing`) |

### `a2a-protocol-telemetry`

| Feature | Description |
|---------|-------------|
| `prometheus` | Enables `OTEL_METRICS_EXPORTER=prometheus` to serve `/metrics` in Prometheus text format or expose `PrometheusScrape` |
| `otlp-json` | Enables OTLP/HTTP with JSON bodies (`OtlpProtocol::HttpJson`) |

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

- **[Quick Start](./quick-start.md)** — Run the echo agent example in 5 minutes
- **[Your First Agent](./first-agent.md)** — Build an agent from scratch
