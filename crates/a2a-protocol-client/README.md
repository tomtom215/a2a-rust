<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# a2a-protocol-client

HTTP client for the A2A protocol v1.0 -- async, hyper-backed, with pluggable transports.

Part of [a2a-rust](https://github.com/tomtom215/a2a-rust), an independent
(not official) A2A SDK written against specification release 1.0.1. Guide:
<https://a2a-rust.com> · API: <https://docs.rs/a2a-protocol-client>.

## Overview

- An async client for A2A v1.0 agents over all four bindings (v0.3-only agents are not reached; see below)
- Built on hyper 1.x with tokio
- Pluggable transport bindings: JSON-RPC 2.0 (default), REST, WebSocket, gRPC
- Interceptor chain for auth, logging, custom middleware
- Opt-in retry (`ClientBuilder::with_retry_policy`) with jittered exponential backoff
- SSE streaming for real-time events

## Quick Start

Every Rust block in this README is compiled as a doctest of the crate; the
ones that need a live agent are compiled but not run.

```rust,no_run
use a2a_protocol_client::{ClientBuilder, ClientError};
use a2a_protocol_types::{Message, MessageRole, MessageSendParams, Part};

#[tokio::main]
async fn main() -> Result<(), ClientError> {
    let client = ClientBuilder::new("http://localhost:3000").build()?;
    let message = Message::new("msg-1", MessageRole::User, vec![Part::text("Hello")]);
    let response = client.send_message(MessageSendParams::new(message)).await?;
    println!("{response:?}");
    Ok(())
}
```

## Key Types

| Type | Purpose |
|------|---------|
| `A2aClient` | Main entry point -- all A2A methods |
| `ClientBuilder` | Fluent builder for client construction |
| `EventStream` | Async iterator over streaming events |
| `RetryPolicy` | Configurable jittered exponential backoff |
| `CallInterceptor` | Trait for request/response middleware |
| `AuthInterceptor` | Built-in auth header injection from a `CredentialsStore` |
| `BearerAuthInterceptor` | Bearer tokens from a `TokenProvider` (static, or OAuth2 client credentials) |
| `ClientError` | The error type; `#[non_exhaustive]`, so matches need a wildcard arm |

## A2A Methods

All 11 A2A v1.0 methods are methods of `A2aClient`:

- `send_message()` / `stream_message()` -- send, and stream the responses
- `get_task()` / `list_tasks()` / `cancel_task()` -- task management
- `subscribe_to_task()` / `subscribe_to_task_from()` -- real-time task updates, the second resuming after a known event
- `create_push_config()` / `get_push_config()` / `list_push_configs()` / `delete_push_config()` -- push notifications
- `get_extended_agent_card()` -- the authenticated extended agent card

## Features

| Feature | Default | Purpose |
|---------|---------|---------|
| `tls-rustls` | Yes | HTTPS via rustls (no OpenSSL) |
| `signing` | No | Makes `a2a_protocol_types::signing` available, and lets card discovery verify signatures when you pass trusted keys (`CardFetchOptions::with_signature_keys`, `with_require_signature`, to the `_with_options` fetchers); nothing is verified by default |
| `tracing` | Yes | Structured logging and a `CLIENT` span per call; `default-features = false` compiles both out |
| `otel` | Yes | Each call's `traceparent` names the call's own span, recorded by a `tracing-opentelemetry` layer (implies `tracing`; no exporter) |
| `websocket` | No | WebSocket transport |
| `grpc` | No | gRPC transport via tonic (plaintext) |
| `grpc-tls` | No | gRPC over TLS (implies `grpc`; independent of `tls-rustls`); bundled roots or a pinned `ClientTlsConfig`, re-exported from `transport::grpc` |
| `testing` | No | A scripted hostile peer (`testing::ScriptedPeer`) that stalls, cuts off, mis-frames or refuses on each binding, for testing code that calls agents |
| `webhook` | Yes | The push-notification webhook receiver (`webhook::WebhookReceiver`): token and `Authorization` checks, task-id check, duplicate suppression, optional rate limit (spec §4.3.3, §13.2) |

## Agent Discovery

```rust,no_run
use a2a_protocol_client::{A2aClient, ClientBuilder, ClientError, resolve_agent_card};

#[tokio::main]
async fn main() -> Result<(), ClientError> {
    let card = resolve_agent_card("http://localhost:3000").await?;
    let _configured = ClientBuilder::from_card(&card)?.build()?;
    // Or, with no further configuration:
    let _client = A2aClient::from_card(&card)?;
    Ok(())
}
```

`from_card` considers only interfaces for this SDK's protocol major (an agent
that also serves v0.3 is not connected to on that endpoint), in the card's
own order, as spec §8.3.2 requires; `ClientBuilder::from_card_preferring`
takes a binding order of your own.

A client built from a card also checks the card's optional capabilities
before each call that needs one (spec §3.3.4): streaming, push-notification
config and the extended card are refused with
`ClientError::CapabilityNotDeclared`, before anything is sent, unless the card
sets `capabilities.streaming`, `pushNotifications` or `extendedAgentCard` to
`true`. `ClientBuilder::without_capability_checks` turns this off.

## Streaming

```rust,no_run
use a2a_protocol_client::{ClientBuilder, ClientError};
use a2a_protocol_types::{Message, MessageRole, MessageSendParams, Part, StreamResponse};

#[tokio::main]
async fn main() -> Result<(), ClientError> {
    let client = ClientBuilder::new("http://localhost:3000").build()?;
    let params = MessageSendParams::new(Message::new(
        "msg-1",
        MessageRole::User,
        vec![Part::text("Hello")],
    ));

    let mut stream = client.stream_message(params).await?;
    while let Some(event) = stream.next().await {
        match event? {
            StreamResponse::StatusUpdate(ev) => println!("status: {:?}", ev.status.state),
            StreamResponse::ArtifactUpdate(ev) => println!("artifact: {}", ev.artifact.id),
            StreamResponse::Task(task) => println!("task: {}", task.id),
            StreamResponse::Message(msg) => println!("message: {:?}", msg.text()),
            // `StreamResponse` is `#[non_exhaustive]`.
            _ => {}
        }
    }
    Ok(())
}
```

## Interceptors & Auth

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

    let _client = ClientBuilder::new("http://localhost:3000")
        .with_interceptor(AuthInterceptor::new(store, session))
        .with_retry_policy(RetryPolicy::default())
        .build()?;
    Ok(())
}
```

## Transport Selection

- `ClientBuilder::from_card` selects from the agent card's `supportedInterfaces`
- `ClientBuilder::with_protocol_binding` overrides it by name: `JSONRPC`,
  `HTTP+JSON` (the legacy `REST` is accepted) and, with the `grpc` feature,
  `GRPC`; names compare ignoring ASCII case
- gRPC connects asynchronously: call `build_grpc().await` instead of
  `build()`, which returns `ClientError::Transport` for a gRPC selection
- WebSocket (feature `websocket`) is not chosen by name: connect a
  `transport::WebSocketTransport` and pass it to
  `ClientBuilder::with_custom_transport`, which takes any `Transport`
- JSON-RPC 2.0 is the default when nothing else is chosen

## License

Apache-2.0
