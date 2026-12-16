<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# a2a-protocol-server

Server framework for the Agent2Agent (A2A) protocol — build, serve, harden, and horizontally scale AI agents on `hyper` 1.x.

Part of [a2a-rust](https://github.com/tomtom215/a2a-rust) — an independent Rust SDK for the Agent2Agent (A2A) protocol.
[crates.io](https://crates.io/crates/a2a-protocol-server) · [API Docs](https://docs.rs/a2a-protocol-server) · [Guide](https://a2a-rust.com/building-agents/executor.html)

## Installation

```toml
[dependencies]
a2a-protocol-server = "0.16"
a2a-protocol-types = "0.16"
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
```

*`0.16` is the latest published release on [crates.io](https://crates.io/crates/a2a-protocol-server); `main` prepares `0.17`. Optional audit, swarm, tool-loop, and skills extensions live in standalone crates (`a2a-audit`, `a2a-swarm`, `a2a-tool-loop`, `a2a-skills`) and are also re-exported by `a2a-protocol-sdk`.*

## Quick Start

```rust,no_run
use std::sync::Arc;

use a2a_protocol_server::{
    EventEmitter, JsonRpcDispatcher, RequestHandlerBuilder, ServeConfig, Server, agent_executor,
    shutdown_signal,
};
use a2a_protocol_types::{AgentCard, AgentInterface, AgentSkill};

struct MyAgent;

agent_executor!(MyAgent, |ctx, queue| async {
    let who = ctx.message.text().unwrap_or("world");
    EventEmitter::new(ctx, queue)
        .complete_with_text(format!("Hello, {who}!"))
        .await
});

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let card = AgentCard::new("my-agent", "1.0.0", AgentInterface::jsonrpc("http://127.0.0.1:3000"))
        .with_description("An example agent")
        .with_skill(AgentSkill::new("greet", "Greet", "Greets callers").with_tags(["greeting"]));
    let handler = Arc::new(RequestHandlerBuilder::new(MyAgent).with_agent_card(card).build()?);
    let report = Server::bind("127.0.0.1:3000")
        .await?
        .with_config(ServeConfig::default().with_max_connections(10_000))
        .serve_with_shutdown(JsonRpcDispatcher::new(handler), shutdown_signal())
        .await;
    if let Some(reason) = report.refused {
        return Err(reason.into());
    }
    Ok(())
}
```

## Modules

| Module | Purpose |
|---|---|
| `executor` / `executor_helpers` | Object-safe `AgentExecutor` trait, `agent_executor!`, `EventEmitter`, `ArtifactChunk`, `boxed_future` |
| `handler` / `builder` | `RequestHandler`, `RequestHandlerBuilder`, `GovernanceConfig`, `MultiTenantConfig`, `HandlerLimits` |
| `dispatch` | `JsonRpcDispatcher`, `RestDispatcher`, `CombinedDispatcher`, `AdminDispatcher`, `MultiAgentDispatcher`, `AgentRouter`, Tower services, plus `axum`, `websocket`, and `grpc` dispatchers |
| `serve` / `tls` | `Server`, `ServeConfig`, `ServeReport`, `shutdown_signal`, TLS listener (`tls-rustls`), `ReloadingCertResolver` |
| `store` | `TaskStore`, `PushConfigStore`, in-memory, SQLite (`sqlite`), PostgreSQL (`postgres`), encrypted (`encryption`), and tenant-aware stores |
| `streaming` | Event queues, broadcast fan-out, replay buffers, and 64-shard PostgreSQL `LISTEN/NOTIFY` streaming |
| `agent_card` | Static, dynamic, and hot-reloading `/.well-known/agent-card.json` handlers with `ETag` / `304` caching |
| `auth` / `interceptor` | `ServerInterceptor`, API-key, bearer, JWT/JWKS/OIDC (`auth-jwt`), DPoP, mTLS, SPIFFE, and AuthN-before-tenant pipeline |
| `rate_limit` / `admission` | `RateLimitInterceptor`, `PostgresRateLimitCounter`, `QuotaBackend`, EWMA `/load` admission control |
| `push` | `PushSender`, `HttpPushSender` (SSRF-hardened, HTTPS-only by default), durable `PushOutbox` |
| `tenant_config` / `tenant_resolver` | Fail-closed multi-tenancy (`HeaderTenantResolver`, `BearerTokenTenantResolver`, `PathSegmentTenantResolver`, `PerTenantConfig`) |
| `plugin` / `audit_hook` / `profile` | `Plugin`, `ContentInterceptor`, `StreamFilter`, `AuditSink`, deployment `Profile` verification |
| `approval` / `steering` | Human-in-the-loop approval helpers and in-flight task steering inbox |
| `metrics` / `otel` | `Metrics` trait, `OtelMetrics` (`otel`), and `otel::Telemetry` (`otlp`) |
| `call_context` / `request_context` / `url_guard` / `error` | Per-call context, SSRF file-URL guard, and `ServerError` |
| `conformance` | In-process `AgentExecutor` conformance test harness (`conformance` feature) |

## Features

| Feature | Default | Purpose |
|---|---|---|
| `tracing` | Yes | Structured logging via `tracing` (`default-features = false` compiles it out) |
| `otel` | Yes | `OtelMetrics` and OpenTelemetry span bridge (implies `tracing`; API only, no exporter) |
| `tls-rustls` | Yes | HTTPS for push webhooks/JWKS and TLS on `Server::with_tls` / `with_tls_pem` |
| `crypto-aws-lc-rs` | Yes (via `tls-rustls`) | Default `aws-lc-rs` backend with post-quantum TLS 1.3 preferred |
| `crypto-ring` | No | Opt-in `ring` fallback cryptographic backend |
| `signing` | No | Forwards `a2a-protocol-types/signing` and `a2a-protocol-extensions/signing` |
| `sqlite` | No | SQLite-backed task and push-config stores (SQLite driver only) |
| `postgres` | No | PostgreSQL-backed stores, 64-shard `LISTEN/NOTIFY`, turn claims, and shared rate limits (Postgres driver only) |
| `websocket` | No | Custom §12 WebSocket dispatcher (`WebSocketDispatcher`) |
| `grpc` | No | Protobuf-native gRPC dispatcher (`GrpcDispatcher`, `lf.a2a.v1.A2AService`) and `AdminService` |
| `grpc-tls` | No | TLS / mTLS on `GrpcDispatcher::with_tls` (implies `grpc`) |
| `axum` | No | Axum framework routers (`RestRouter` / `A2aRouter`) |
| `compression` | No | Opt-in HTTP wire compression (`gzip`, `zstd`, `br`) with bounded streaming decompression |
| `otlp` | No | OTLP export (`otel::Telemetry`) via `a2a-protocol-telemetry` (implies `otel`) |
| `otlp-json` | No | OTLP/HTTP JSON encoding (`OtlpProtocol::HttpJson`; implies `otlp`) |
| `otel-prometheus` | No | Prometheus `/metrics` scrape endpoint (`OTEL_METRICS_EXPORTER=prometheus`; implies `otlp`) |
| `auth-jwt` | No | JWT/JWKS/OIDC, DPoP, and `private_key_jwt` authentication |
| `encryption` | No | Encryption at rest (`EncryptedTaskStore`) using AES-256-GCM |
| `compat-v0` | No | Opt-in A2A `v0.3.0` server compatibility (JSON-RPC, REST `/v1/...`, gRPC `a2a.v1.A2AService`, dual cards) |
| `conformance` | No | In-process `AgentExecutor` conformance harness |

## License

Apache-2.0 — see [LICENSE](https://github.com/tomtom215/a2a-rust/blob/main/LICENSE).
