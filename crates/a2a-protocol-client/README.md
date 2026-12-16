<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# a2a-protocol-client

Async hyper-backed client for the Agent2Agent (A2A) protocol spanning JSON-RPC 2.0, HTTP+JSON (REST), WebSocket, and gRPC.

Part of [a2a-rust](https://github.com/tomtom215/a2a-rust) — an independent Rust SDK for the Agent2Agent (A2A) protocol.
[crates.io](https://crates.io/crates/a2a-protocol-client) · [API Docs](https://docs.rs/a2a-protocol-client) · [Guide](https://a2a-rust.com/client/builder.html)

## Installation

```toml
[dependencies]
a2a-protocol-client = "0.16"
a2a-protocol-types = "0.16"
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
```

*`0.16` is the latest published release on [crates.io](https://crates.io/crates/a2a-protocol-client); `main` prepares `0.17`.*

## Quick Start

```rust,no_run
use a2a_protocol_client::{ClientBuilder, ClientError};
use a2a_protocol_types::{Message, MessageSendParams, StreamResponse};

#[tokio::main]
async fn main() -> Result<(), ClientError> {
    let client = ClientBuilder::new("http://127.0.0.1:3000").build()?;
    let reply = client
        .send_message(MessageSendParams::new(Message::user_text("msg-1", "Hello")))
        .await?;
    println!("{reply:?}");

    let mut stream = client
        .stream_message(MessageSendParams::new(Message::user_text("msg-2", "Stream")))
        .await?;
    while let Some(event) = stream.next().await {
        match event? {
            StreamResponse::StatusUpdate(ev) => println!("status: {:?}", ev.status.state),
            StreamResponse::ArtifactUpdate(ev) => println!("artifact: {}", ev.artifact.id),
            _ => {}
        }
    }
    Ok(())
}
```

### Interceptors & Retry Policy

```rust
use std::sync::Arc;

use a2a_protocol_client::{
    AuthInterceptor, ClientBuilder, ClientError, CredentialsStore, InMemoryCredentialsStore,
    RetryPolicy, SessionId,
};

fn main() -> Result<(), ClientError> {
    let session = SessionId::new("session-1");
    let store = Arc::new(InMemoryCredentialsStore::new());
    store.set(session.clone(), "bearer", "my-token".into());

    let _client = ClientBuilder::new("http://127.0.0.1:3000")
        .with_interceptor(AuthInterceptor::new(store, session))
        .with_retry_policy(RetryPolicy::default())
        .build()?;
    Ok(())
}
```

## Modules

| Module | Purpose |
|---|---|
| `client` / `builder` | `A2aClient` (including `connect` / `from_card`) and `ClientBuilder` |
| `config` / `call_options` | `ClientConfig`, grouped `Timeouts` / `TlsOptions` / `GrpcOptions`, per-call OBO `CallOptions` |
| `methods` | All 11 A2A v1.0 RPCs (`send_message`, `stream_message`, `get_task`, `list_tasks`, `cancel_task`, `subscribe_to_task*`, push configs, extended card) |
| `transport` | JSON-RPC, REST (`HTTP+JSON`), WebSocket (`websocket`), gRPC (`grpc`), and custom `Transport` trait |
| `streaming` | Fail-open `EventStream` with SSE `Last-Event-ID` resumption and `skipped_frames()` |
| `discovery` / `catalog` | `resolve_agent_card*`, `AgentCatalog`, `OriginPinnedJkuResolver`, and `VerifiedAgentCatalog` (`signing`) |
| `balance` | EWMA load-aware balancing, `DnsEndpoints`, outlier ejection, and idempotent hedging |
| `delegation` | `Delegation`, `DelegationGroup`, `LeaseGroup`, `RenewalWheel`, `SupervisorRecovery` |
| `admin` | `AdminClient` (HTTP) and `AdminGrpcClient` (`grpc`) for `/admin/v1/{halts,leases}` |
| `auth` / `interceptor` / `token_provider` / `jwks` | `CallInterceptor`, `AuthInterceptor`, `BearerAuthInterceptor`, `OAuth2ClientCredentials`, DPoP, token exchange |
| `auth_required` | Interactive `TaskState::AuthRequired` step-up handler hook |
| `retry` | `RetryPolicy` (jittered exponential backoff) and `RetryBudget` |
| `tls` / `webhook` | `HttpPool`, `PostQuantumTlsPolicy` (`tls-rustls`), and `WebhookReceiver` (`webhook`) |
| `trace_propagation` / `otel_baggage` / `version_query` | W3C trace context, OpenTelemetry baggage, and `A2A-Version` query helpers |
| `testing` / `error` | Hostile peer test harness (`testing`) and `#[non_exhaustive]` `ClientError` |

## Features

| Feature | Default | Purpose |
|---|---|---|
| `tls-rustls` | Yes | HTTPS via `rustls` (no OpenSSL), `HttpPool`, and `PostQuantumTlsPolicy` |
| `tracing` | Yes | Structured logging and `CLIENT` spans |
| `otel` | Yes | W3C `traceparent` propagation and `rpc.client.call.duration` metrics (implies `tracing`) |
| `webhook` | Yes | `WebhookReceiver` with token/auth verification, duplicate suppression, and rate limiting |
| `crypto-aws-lc-rs` | Yes (via `tls-rustls`/`webhook`) | `aws-lc-rs` backend with post-quantum TLS 1.3 preferred |
| `crypto-ring` | No | Opt-in `ring` fallback cryptographic backend |
| `signing` | No | Agent Card JWS/ML-DSA signature verification and `VerifiedAgentCatalog` |
| `websocket` | No | Custom §12 WebSocket client transport (`WebSocketTransport`) |
| `grpc` | No | Protobuf-native gRPC client transport via `tonic` |
| `grpc-tls` | No | gRPC over TLS via `tonic` + `aws-lc-rs` (implies `grpc`) |
| `compression` | No | Opt-in HTTP wire compression (`gzip`, `zstd`, `br`) |
| `compat-v0` | No | Opt-in A2A `v0.3.0` / `v0.2.x` / `v0.1.0` peer compatibility |
| `testing` | No | `testing::ScriptedPeer` hostile peer for fault-injection testing |

## License

Apache-2.0 — see [LICENSE](https://github.com/tomtom215/a2a-rust/blob/main/LICENSE).
