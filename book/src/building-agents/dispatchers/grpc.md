<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# gRPC dispatcher

`GrpcDispatcher` serves the canonical `lf.a2a.v1.A2AService` over `tonic`. This
page covers setting it up, `GrpcConfig`, bounding idle and long-lived
connections, and mounting the service on a `tonic` server of your own.

Routes gRPC requests to the handler via `tonic`. Enable with the `grpc` feature flag
(plaintext listener) or `grpc-tls` to serve TLS on the listener itself with
`with_tls_pem` / `with_rustls` (when `tls-rustls` is also enabled — the default)
or tonic's `with_tls` — see [Transport Layers](../../concepts/transport-layers/grpc.md#serving-tls):

```toml
a2a-protocol-server = { version = "0.17", features = ["grpc"] }
```

```rust,no_run
# fn card() -> a2a_protocol_types::agent_card::AgentCard {
#     use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
#     AgentCard::new("my-agent", "1.0.0", AgentInterface::grpc("http://localhost:50051"))
#         .with_description("An example agent")
#         .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]))
#         .with_capabilities(AgentCapabilities::none().with_streaming(true))
# }
# use a2a_protocol_sdk::prelude::*;
# struct MyAgent;
# agent_executor!(MyAgent, |_ctx, _queue| async { Ok(()) });
# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
# let handler = std::sync::Arc::new(RequestHandlerBuilder::new(MyAgent).with_agent_card(card()).build()?);
use a2a_protocol_server::{GrpcDispatcher, GrpcConfig};
use a2a_protocol_server::serve::{ServeConfig, shutdown_signal};

let config = GrpcConfig::default()
    .with_max_message_size(8 * 1024 * 1024)
    .with_concurrency_limit(128);

// Bind first: the address is known (port 0 included) before serving, so the
// agent card can name it.
let listener = tokio::net::TcpListener::bind("0.0.0.0:50051").await?;
println!("gRPC listening on {}", listener.local_addr()?);

// The listener settings `Server` takes: the connection ceiling, the
// shutdown's graces and drain, `production`.
let report = GrpcDispatcher::new(handler, config)
    .with_serve_config(ServeConfig::new().with_max_connections(1024))
    .serve_with_shutdown(listener, shutdown_signal())
    .await?;
if let Some(why) = report.refused {
    return Err(why.into());
}
# Ok(())
# }
```

## GrpcConfig

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `max_message_size` | `usize` | 4 MiB | Maximum inbound/outbound message size |
| `concurrency_limit` | `usize` | 256 | Maximum concurrent gRPC requests per connection |
| `stream_channel_capacity` | `usize` | 64 | Bounded channel for streaming responses |
| `require_version_header` | `bool` | `true` | Refuse a request whose `a2a-version` metadata is absent or empty (`with_require_version_header(false)` admits it) |
| `supported_versions` | `Vec<ProtocolVersion>` | `[ProtocolVersion::V1_0]` | Protocol versions accepted and threaded into `CallContext::protocol_version` (`with_supported_versions`, e.g. to opt into `ProtocolVersion::V1_1`) |

## Bounding an idle gRPC connection

`GrpcConfig` bounds message size and per-connection concurrency. Neither bounds
a connection that simply exists: measured, 400 TCP connections opened and left
silent were all accepted, and the oldest was still alive twelve seconds later.

```rust,no_run
# fn card() -> a2a_protocol_types::agent_card::AgentCard {
#     use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
#     AgentCard::new("my-agent", "1.0.0", AgentInterface::grpc("http://localhost:50051"))
#         .with_description("An example agent")
#         .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]))
#         .with_capabilities(AgentCapabilities::none().with_streaming(true))
# }
# use a2a_protocol_sdk::prelude::*;
# use a2a_protocol_server::dispatch::grpc::{GrpcConfig, GrpcDispatcher};
# use a2a_protocol_server::serve::ServeConfig;
# use std::sync::Arc;
# use std::time::Duration;
# struct MyAgent;
# agent_executor!(MyAgent, |_ctx, _queue| async { Ok(()) });
# fn main() {
# let handler = Arc::new(RequestHandlerBuilder::new(MyAgent).with_agent_card(card()).build().expect("handler"));
let dispatcher = GrpcDispatcher::new(handler, GrpcConfig::default())
    .with_http2_keepalive(Duration::from_secs(30), Duration::from_secs(10))
    .with_max_connection_age(Duration::from_secs(600))
    .with_serve_config(ServeConfig::new().with_max_connections(1024));
# }
```

HTTP/2 keepalive is **on by default since 0.16.0**: a PING after 60 s of
silence, the connection closed if it is not answered within 20 s
(`DEFAULT_GRPC_KEEPALIVE_INTERVAL`, `DEFAULT_GRPC_KEEPALIVE_TIMEOUT`;
`without_http2_keepalive()` turns it off; [ADR 0042](https://github.com/tomtom215/a2a-rust/blob/main/docs/adr/0042-listener-liveness-defaults.md)).
The other two are opt-in. `ServeConfig::max_connections`, through
`with_serve_config`, is the ceiling the other two do not provide — keepalive closes a peer that stops answering, and nothing bounded
how many peers could be answering at once. As on the WebSocket dispatcher, the
permit is taken before `accept()`, so load past the ceiling waits in the
kernel's listen backlog and is refused by the kernel when that fills, rather
than being accepted and then dropped. The other two: HTTP/2 keepalive PINGs an idle connection and closes it if the
peer does not answer — and a conformant client's HTTP/2 stack answers without
the application being involved, so this closes peers that are **unresponsive**,
not peers that are merely quiet. A streaming RPC waiting for its next event is
left alone. `with_max_connection_age` is the different question: it bounds a
peer that answers perfectly and never leaves, which is what makes a fleet
behind a load balancer drift into imbalance. tonic sends GOAWAY and drains
in-flight RPCs, so it is a reconnect rather than a failure.

## Protocol

All 11 A2A methods are served on the canonical `lf.a2a.v1.A2AService` with
fully-typed protobuf messages generated from the A2A specification's schema —
wire-compatible with the official Go, Python, and Java SDKs. Requests and
responses convert to and from the serde domain types through a fallible
`TryFrom` layer (ProtoJSON semantics; see ADR 0009).

Streaming methods (`SendStreamingMessage`, `SubscribeToTask`) use gRPC server
streaming. The pre-0.7 JSON-in-`bytes` tunnel (`a2a.v1.A2aService`), served
alongside the canonical service through 0.7 behind the off-by-default
`grpc-legacy-json` feature, was **removed in 0.8**. The canonical service is
the only gRPC surface.

The agent card is served on the same port at `/.well-known/agent-card.json`
(spec §8.1), since 0.15. A card fetch is usually HTTP/1.1, so a dispatcher
with a card also accepts HTTP/1.1 connections; gRPC itself is HTTP/2 either
way. Over TLS, `with_tls_pem` and `with_rustls` (`grpc-tls` + `tls-rustls`)
advertise `["h2", "http/1.1"]` ALPN via `tokio-rustls` so both HTTP/2 gRPC
clients and HTTP/1.1 agent-card fetchers connect on the same port — and
`with_rustls` supports zero-downtime certificate rotation through
`ReloadingCertResolver`. Tonic's `with_tls(ServerTlsConfig)` offers `h2`-only
ALPN (requiring an HTTP/2 client for card fetches) and holds static certificate
bytes. `into_service()` below is the A2A service alone, without the card.

- **Response metadata** — Every gRPC response (and error `Status`) echoes the
  negotiated `a2a-version`, any activated `a2a-extensions`, and — when
  `with_load_reporting()` is enabled on the handler — `endpoint-load-metrics`
  for EWMA load-aware balancing.
- **Admin control plane** — `GrpcDispatcher::with_admin(AdminControlPlane)`
  opts into serving `a2a.admin.v1.AdminService` (`ListHalts`, `Halt`, `Resume`,
  `ListLeases`) plus HTTP `/admin/v1/*` on the same listener, behind the
  fail-closed authentication enforced by `AdminControlPlane::new`.

## Custom server setup

For advanced scenarios, use `into_service()` to get a tonic service:

```rust,no_run
# fn card() -> a2a_protocol_types::agent_card::AgentCard {
#     use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
#     AgentCard::new("my-agent", "1.0.0", AgentInterface::grpc("http://localhost:50051"))
#         .with_description("An example agent")
#         .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]))
#         .with_capabilities(AgentCapabilities::none().with_streaming(true))
# }
# use a2a_protocol_sdk::prelude::*;
# struct MyAgent;
# agent_executor!(MyAgent, |_ctx, _queue| async { Ok(()) });
# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
# let handler = std::sync::Arc::new(RequestHandlerBuilder::new(MyAgent).with_agent_card(card()).build()?);
# let dispatcher = a2a_protocol_server::GrpcDispatcher::new(handler, a2a_protocol_server::GrpcConfig::default());
# let addr: std::net::SocketAddr = "127.0.0.1:50051".parse()?;
let svc = dispatcher.into_service();
tonic::transport::Server::builder()
    .add_service(svc)
    .serve(addr)
    .await?;
# Ok(())
# }
```

`into_service()` applies only `GrpcConfig`'s `max_message_size`,
`stream_channel_capacity`, `require_version_header`, and `supported_versions`.
`concurrency_limit`, `with_tls`, `with_rustls`, `with_tls_pem`, `with_admin`,
`with_http2_keepalive`, `with_max_connection_age`,
`with_serve_config`, and the agent card on the same port belong to
`serve_with_shutdown`; on your own `tonic::transport::Server`, set the
equivalents (for example `.concurrency_limit_per_connection(256)`).

`with_serve_config` applies `max_connections`, `completion_grace`,
`task_grace`, `drain_timeout`, `drain_delay` and `production` (a card that
does not declare `GRPC`, or plaintext beyond loopback without TLS, refuses to
start). It does not apply `idle_timeout` or `header_read_timeout`: HTTP/2
keepalive is this listener's liveness bound. The dispatcher's own
`with_max_connections`, `with_completion_grace`, `with_task_grace` and
`with_drain_timeout`, and its `serve`, `serve_with_addr` and
`serve_with_listener`, are deprecated since 0.16.0 and removed no earlier
than 0.17.0 ([ADR 0052](https://github.com/tomtom215/a2a-rust/blob/main/docs/adr/0052-one-serve-shape-per-listener.md)).
