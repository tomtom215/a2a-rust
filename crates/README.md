<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Crates

The a2a-rust SDK is split into published crates with clear dependency boundaries (`a2a-protocol-discovery`, also in this directory, is not published).
Use the umbrella crate (`a2a-protocol-sdk`) for full applications, or depend
on individual crates when you only need a subset.

## Crate Map

```text
a2a-protocol-sdk            ← umbrella re-export + prelude
  ├── a2a-protocol-server    ← server framework (agents)
  │     ├── a2a-protocol-net
  │     └── a2a-protocol-types
  ├── a2a-protocol-client    ← HTTP client (orchestrators)
  │     ├── a2a-protocol-net  ← outbound HTTP the two share (proxy, TLS roots)
  │     └── a2a-protocol-types
  └── a2a-protocol-types     ← wire types (serde only, no I/O)
```

## Overview

| Crate | Published Name | Purpose | When to Use |
|-------|---------------|---------|-------------|
| [a2a-protocol-types](a2a-protocol-types/) | `a2a-protocol-types` | Pure A2A v1.0 data types -- serde only, no I/O. Includes `serde_helpers` module with `SerBuffer` (thread-local buffer reuse) and `deser_from_str`/`deser_from_slice` (borrowed deserialization) for optimized serialization paths. | You need typed protocol definitions without HTTP dependencies |
| [a2a-protocol-net](a2a-protocol-net/) | `a2a-protocol-net` | The outbound-HTTP primitives the client and the server share: proxy rules, the proxy connector and the TLS root store | Rarely directly: the client and the server depend on it |
| [a2a-protocol-client](a2a-protocol-client/) | `a2a-protocol-client` | Async HTTP client (hyper 1.x) with pluggable transports | Building orchestrators, gateways, or test harnesses |
| [a2a-protocol-server](a2a-protocol-server/) | `a2a-protocol-server` | Server framework with dispatchers, stores, and streaming | Building A2A-compliant agents |
| [a2a-protocol-sdk](a2a-protocol-sdk/) | `a2a-protocol-sdk` | Umbrella re-export + `prelude` module | Full applications that need client + server + types |

## Quick Start

**Full SDK (most users):**

```toml
[dependencies]
a2a-protocol-sdk = "0.17"
```

```rust
use a2a_protocol_sdk::prelude::*;
```

**Types only (custom integrations):**

```toml
[dependencies]
a2a-protocol-types = "0.17"
```

**Client only (orchestrators):**

```toml
[dependencies]
a2a-protocol-client = "0.17"
```

**Server only (agents):**

```toml
[dependencies]
a2a-protocol-server = "0.17"
```

## Feature Flags

Features are defined on individual crates. The SDK umbrella forwards all of them
except `proto`, `conformance` and `testing`; depend on those crates directly to
enable them:

| Feature | Crate(s) | Purpose |
|---------|----------|---------|
| `signing` | types, client, server | Agent card signing and verification (JWS with ES256 or EdDSA/Ed25519) |
| `tls-rustls` | client, server | HTTPS via rustls, no OpenSSL (default in client, server and sdk; on the server, HTTPS push delivery and TLS on `Server`'s own listener) |
| `tracing` | client, server | Structured logging (compiled out when off; default in client, server and sdk; the cost of the default instrumentation with nothing installed is in `docs/readiness-bar.md`) |
| `sqlite` | server | SQLite-backed task and push config stores |
| `postgres` | server | PostgreSQL-backed stores |
| `websocket` | client, server | WebSocket transport |
| `grpc` | client, server | Protobuf-native gRPC (canonical `lf.a2a.v1.A2AService`) via tonic |
| `grpc-tls` | client, server | gRPC over TLS. Client: tonic's rustls connector with the bundled Mozilla roots, or a pinned CA / client certificate. Server: TLS on its own gRPC listener via `GrpcDispatcher::with_tls` (server certificate and key, optional client CA for mutual TLS); the listener then speaks TLS only. Implies `grpc` |
| `proto` | types | Canonical protobuf message types + JSON⇄proto conversion layer (enabled transitively by `grpc`) |
| `audit` | types, server | Tamper-evident audit trail: hash-chained, checkpoint-signed records of every call, run, task event and cancel request, per tenant (ADR 0015) |
| `otel` | client, server | On by default. Server: `OtelMetrics` and the spans' OpenTelemetry bridge. Client: each call's `traceparent` names the call's own span. The OpenTelemetry API only |
| `otlp` | server | `Telemetry`, OTLP export of traces, metrics and logs over gRPC or HTTP/protobuf, with a Langfuse preset; on by default in the SDK only |
| `otlp-json` | server | OTLP/HTTP with JSON bodies (`OtlpProtocol::HttpJson`); off by default everywhere (implies `otlp`) |
| `otel-prometheus` | server | `OTEL_METRICS_EXPORTER=prometheus`: serve the metrics at `/metrics` for a Prometheus that scrapes; off by default everywhere (implies `otlp`) |
| `axum` | server | Axum framework integration |
| `tool-loop` | server | Tool calling inside a task: `tool_loop::ToolLoop`, `ToolLoopExecutor`, `OpenAiChatModel` (ADR 0022) |
| `skills` | server | Agent Skills in the tool loop, scripts never run: `skills::SkillCatalog`, `ToolLoopExecutor::with_skills` (ADR 0035; implies `tool-loop`) |
| `auth-jwt` | server | JWT bearer-token authentication (HS256/RS256/ES256, static or remote JWKS with OIDC discovery) via `ring`; the header/token interceptors (`ApiKeyAuthInterceptor`, `BearerTokenAuthInterceptor`) need no feature |
| `encryption` | server | Encryption at rest for task content (`EncryptedTaskStore`): every part sealed with AES-256-GCM via `ring`, or a cipher of your own |
| `conformance` | server | Harness that grades an `AgentExecutor` against the protocol invariants that hold for any agent — terminal states, legal transitions, cooperative cancellation, parking. Intended as a dev-dependency; pulls in no extra dependencies |
| `testing` | client | A scripted hostile peer (`testing::ScriptedPeer`) that stalls, cuts off, mis-frames or refuses on each binding, for testing code that calls agents; not for production builds |
| `webhook` | client | The push-notification webhook receiver (`webhook::WebhookReceiver`): token and `Authorization` checks, task-id check, duplicate suppression, optional rate limit (spec §4.3.3, §13.2); on by default |

## Design Decisions

See [ADR-0001: Workspace Crate Structure](../docs/adr/0001-workspace-crate-structure.md)
for the rationale behind splitting into several published crates instead of a monolith.

## License

Apache-2.0
