<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# a2a-protocol-sdk

Umbrella re-export crate and `prelude` for the Agent2Agent (A2A) protocol Rust SDK.

Part of [a2a-rust](https://github.com/tomtom215/a2a-rust) — an independent Rust SDK for the Agent2Agent (A2A) protocol.
[crates.io](https://crates.io/crates/a2a-protocol-sdk) · [API Docs](https://docs.rs/a2a-protocol-sdk) · [Guide](https://a2a-rust.com)

## Installation

```toml
[dependencies]
a2a-protocol-sdk = "0.16"
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
```

*`0.16` is the latest published release on [crates.io](https://crates.io/crates/a2a-protocol-sdk); `main` prepares `0.17`. Local-network mDNS discovery (`a2a-protocol-discovery`) is unpublished and not re-exported here.*

## Quick Start

```rust
use std::sync::Arc;

use a2a_protocol_sdk::prelude::*;

struct Echo;

agent_executor!(Echo, |ctx, queue| async {
    let who = ctx.message.text().unwrap_or("world");
    EventEmitter::new(ctx, queue)
        .complete_with_text(format!("Hello, {who}!"))
        .await
});

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let card = AgentCard::new("echo", "1.0.0", AgentInterface::jsonrpc("http://127.0.0.1:3000"))
        .with_description("An example agent")
        .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]));
    let handler = RequestHandlerBuilder::new(Echo).with_agent_card(card).build()?;
    let _dispatcher = JsonRpcDispatcher::new(Arc::new(handler));
    let _client = ClientBuilder::new("http://127.0.0.1:3000").build()?;
    Ok(())
}
```

## Modules

| Module | Source Crate | Purpose |
|---|---|---|
| `types` | `a2a-protocol-types` | Pure A2A wire types and `ProtocolVersion` |
| `extensions` | `a2a-protocol-extensions` | Optional `a2a-rust.com` control-plane extension schemas |
| `client` | `a2a-protocol-client` | Async client, `AgentCatalog`, balancing, delegation, admin clients |
| `server` | `a2a-protocol-server` | Server framework, dispatchers, plugins, stores, auth, push |
| `swarm` | `a2a-swarm` | Distributed lease/halt/delegation stores and fan-out helpers |
| `audit` / `gdpr` | `a2a-audit` | Hash-chained audit log, WAL, crypto-shredding, GDPR controller (`audit` / `audit-ring`) |
| `tool_loop` | `a2a-tool-loop` | Bounded LLM tool-calling loop and GenAI telemetry (`tool-loop`) |
| `skills` | `a2a-skills` | Agent Skills catalog and tool-loop adapters (`skills`) |
| `prelude` | *(umbrella)* | Curated re-exports for building agents and clients |

## Features

| Feature | Default | Forwards to |
|---|---|---|
| `tls-rustls` | Yes | `crypto-aws-lc-rs`, `client`, `server`, `swarm`, `tool-loop?` |
| `tracing` | Yes | `client`, `server`, `swarm`, `audit?`, `tool-loop?`, `skills?` |
| `otel` | Yes | `client`, `server`, `tool-loop?`, `skills?` |
| `webhook` | Yes | `client/webhook` |
| `crypto-aws-lc-rs` | Yes (via `tls-rustls`) | `types`, `extensions`, `client`, `server`, `audit?`, `tool-loop?` |
| `crypto-ring` | No | `ring` fallback backend across `types`, `extensions`, `client`, `server`, `audit?`, `tool-loop?` |
| `signing` | No | `types`, `extensions`, `client`, `server`, `audit?` |
| `proto` | No | `types/proto` |
| `websocket` | No | `client/websocket`, `server/websocket` |
| `grpc` | No | `client/grpc`, `server/grpc` |
| `grpc-tls` | No | `grpc`, `tls-rustls`, `client/grpc-tls`, `server/grpc-tls` |
| `compression` | No | `client/compression`, `server/compression` |
| `otlp` | No | `otel`, `server/otlp` |
| `otlp-json` | No | `otlp`, `server/otlp-json` |
| `otel-prometheus` | No | `otlp`, `server/otel-prometheus` |
| `sqlite` | No | `server`, `swarm`, `audit?`, `tool-loop?` |
| `postgres` | No | `server`, `swarm`, `audit?`, `tool-loop?` |
| `axum` | No | `server/axum` |
| `auth-jwt` | No | `server/auth-jwt` |
| `encryption` | No | `server`, `audit?`, `tool-loop?` |
| `audit` | No | `extensions/audit`, `a2a-audit` (`aws-lc-rs`), `tool-loop?/audit` |
| `audit-ring` | No | `crypto-ring`, `extensions/audit-ring`, `a2a-audit` (`ring`), `tool-loop?/audit-ring` |
| `tool-loop` | No | `a2a-tool-loop` |
| `skills` | No | `tool-loop`, `a2a-skills/tool-loop` |
| `compat-v0` | No | `types/compat-v0`, `client/compat-v0`, `server/compat-v0` |
| `testing` | No | `client/testing` |
| `conformance` | No | `server/conformance`, `swarm/conformance` |

## License

Apache-2.0 — see [LICENSE](https://github.com/tomtom215/a2a-rust/blob/main/LICENSE).
