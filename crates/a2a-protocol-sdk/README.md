<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# a2a-protocol-sdk

Umbrella re-export crate for the A2A protocol v1.0 Rust SDK.

Part of [a2a-rust](https://github.com/tomtom215/a2a-rust), an independent
(not official) A2A SDK written against specification release 1.0.1. Guide:
<https://a2a-rust.com> · API: <https://docs.rs/a2a-protocol-sdk>.

## Overview

- Re-exports `a2a-protocol-types`, `a2a-protocol-client`, and `a2a-protocol-server`,
  three of the four library crates; `a2a-protocol-discovery` (mDNS / DNS-SD
  discovery on the local network) is not re-exported, so depend on it directly
- Provides a `prelude` module with the most commonly used types
- Single dependency for applications that need the full SDK

## Quick Start

Every Rust block in this README is compiled as a doctest of the crate.

```rust
use std::sync::Arc;

use a2a_protocol_sdk::prelude::*;

struct Echo;

agent_executor!(Echo, |ctx, queue| async {
    let emit = EventEmitter::new(ctx, queue);
    emit.status(TaskState::Completed).await
});

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // A published card needs at least one skill, each with a tag (spec §5.7).
    let card = AgentCard::new("echo", "1.0.0", AgentInterface::jsonrpc("http://localhost:3000"))
        .with_description("An example agent")
        .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]));
    let handler = RequestHandlerBuilder::new(Echo).with_agent_card(card).build()?;
    let _dispatcher = JsonRpcDispatcher::new(Arc::new(handler));

    let _client = ClientBuilder::new("http://localhost:3000").build()?;
    Ok(())
}
```

## Modules

| Module | Re-exports |
|--------|------------|
| `types` | All A2A wire types (`a2a-protocol-types`) |
| `client` | HTTP client (`a2a-protocol-client`) |
| `server` | Server framework (`a2a-protocol-server`) |
| `prelude` | Most common types from all three |

## Prelude Contents

- **Wire types**: `Task`, `TaskState`, `Message`, `Part`, `AgentCard`, `AgentInterface`, `StreamResponse`, and the params and responses
- **ID types**: `TaskId`, `ContextId`, `MessageId`, `ArtifactId`
- **Client**: `A2aClient`, `ClientBuilder`, `EventStream`, `RetryPolicy`, the token providers
- **Server**: `AgentExecutor`, `RequestHandler`, `RequestHandlerBuilder`, `EventEmitter`, `JsonRpcDispatcher`, `RestDispatcher`, `Server`, `ServeConfig`, `shutdown_signal`, the auth and rate-limit interceptors
- **Errors**: `A2aError`, `ClientError`, `ServerError`

A summary: the `pub use` lines of `prelude` in `src/lib.rs` are the complete list.

## Features

Each feature forwards to the constituent crates named; `tls-rustls`,
`tracing`, `otel` and `webhook` are the defaults (`otlp` is opt-in so minimal
SDK builds do not link tonic and the OTLP exporters). The SDK takes those
crates without their own defaults, so `default-features = false` here removes
all four.

| Feature | Default | Forwards to |
|---------|---------|-------------|
| `tls-rustls` | Yes | `a2a-protocol-client`, `a2a-protocol-server` |
| `signing` | No | `a2a-protocol-types`, `a2a-protocol-extensions`, `a2a-protocol-client`, `a2a-protocol-server` |
| `proto` | No | `a2a-protocol-types` |
| `tracing` | Yes | `a2a-protocol-client`, `a2a-protocol-server` |
| `grpc` | No | `a2a-protocol-client`, `a2a-protocol-server` |
| `grpc-tls` | No | `a2a-protocol-client`, `a2a-protocol-server` (and turns on `grpc`, `tls-rustls`) |
| `otel` | Yes | `a2a-protocol-server`, `a2a-protocol-client` |
| `otlp` | No | `a2a-protocol-server` (implies `otel`) |
| `otlp-json` | No | `a2a-protocol-server` (implies `otlp`) |
| `otel-prometheus` | No | `a2a-protocol-server` (implies `otlp`) |
| `websocket` | No | `a2a-protocol-client`, `a2a-protocol-server` |
| `sqlite` | No | `a2a-protocol-server` |
| `postgres` | No | `a2a-protocol-server` |
| `axum` | No | `a2a-protocol-server` |
| `tool-loop` | No | `a2a-protocol-server` |
| `skills` | No | `a2a-protocol-server` (implies `tool-loop`) |
| `auth-jwt` | No | `a2a-protocol-server` |
| `encryption` | No | `a2a-protocol-server` |
| `audit` | No | `a2a-protocol-extensions`, `a2a-protocol-server` |
| `webhook` | Yes | `a2a-protocol-client` |
| `testing` | No | `a2a-protocol-client` |
| `conformance` | No | `a2a-protocol-server` |

## When to Use

- **Use `a2a-protocol-sdk`** when building a full application (agent + client)
- **Use individual crates** when you need only types, or only client, or only server

## License

Apache-2.0
