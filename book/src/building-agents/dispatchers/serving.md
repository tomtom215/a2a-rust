<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Serving and combining

A dispatcher on its own answers requests; something has to accept the
connections. This page covers `Server`, wiring a dispatcher into hyper
yourself, the transport limits every HTTP dispatcher shares
(`DispatchConfig`), and serving several bindings from one handler, on separate
ports or on one.

## Using `Server` (recommended)

Every HTTP dispatcher (`JsonRpcDispatcher`, `RestDispatcher`,
`CombinedDispatcher`, and the axum `RestRouter`) implements the `Dispatcher`
trait, so `Server` serves it, under a `ServeConfig`, until a shutdown signal:

```rust,no_run
# fn card() -> a2a_protocol_types::agent_card::AgentCard {
#     use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
#     AgentCard::new("my-agent", "1.0.0", AgentInterface::jsonrpc("http://localhost:3000"))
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
use a2a_protocol_server::serve::{ServeConfig, Server, shutdown_signal};

let server = Server::bind("127.0.0.1:3000")
    .await?
    .with_config(ServeConfig::new().with_max_connections(1024));
println!("Listening on {}", server.local_addr()?);

// Runs until SIGTERM or Ctrl-C, then ends the tasks in flight and drains.
let report = server
    .serve_with_shutdown(JsonRpcDispatcher::new(handler), shutdown_signal())
    .await;
if let Some(why) = report.refused {
    return Err(why.into());
}
# Ok(())
# }
```

`ServeConfig::default()` turns the header-read and idle timeouts on and leaves
connections unbounded; TLS and the rest are in
[Production Hardening](../../deployment/production.md). The gRPC and WebSocket
dispatchers take the same `ServeConfig` through `with_serve_config` and have a
`serve_with_shutdown` of their own: one shape per listener kind (ADR 0052).

To serve on a free port in the background, bind first and keep
the task: a server that refuses to start (a production configuration it
cannot meet) says so only in the `ServeReport` the task returns, so read it
when the task ends:

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
# async fn f(handler: std::sync::Arc<RequestHandler>) -> std::io::Result<()> {
let server = Server::bind("127.0.0.1:0").await?;
let addr = server.local_addr()?;
let serving =
    tokio::spawn(server.serve_with_shutdown(RestDispatcher::new(handler), std::future::pending()));
println!("Listening on {addr}");
// ... the work the server is for ...
// The task ends only if the server stopped: say why.
serving.await.map_err(std::io::Error::other)?.into_result()
# }
```

## Manual wiring (advanced)

Both dispatchers also expose a `dispatch` method for direct hyper integration (this uses `hyper-util` with its `server-auto` feature):

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
use std::sync::Arc;

async fn start_server(
    dispatcher: Arc<JsonRpcDispatcher>,
    addr: &str,
) {
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("bind");

    loop {
        let (stream, _) = listener.accept().await.expect("accept");
        let io = hyper_util::rt::TokioIo::new(stream);
        let dispatcher = Arc::clone(&dispatcher);

        tokio::spawn(async move {
            let service = hyper::service::service_fn(move |req| {
                let d = Arc::clone(&dispatcher);
                async move {
                    Ok::<_, std::convert::Infallible>(d.dispatch(req).await)
                }
            });

            let _ = hyper_util::server::conn::auto::Builder::new(
                hyper_util::rt::TokioExecutor::new(),
            )
            .serve_connection(io, service)
            .await;
        });
    }
}
```

No web framework required — the dispatchers work directly with hyper's service layer.

## Transport limits: DispatchConfig

Both JSON-RPC and REST dispatchers share a `DispatchConfig` for transport-level limits:

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `max_request_body_size` | `usize` | 4 MiB | Maximum request body size in bytes |
| `body_read_timeout` | `Duration` | 30 seconds | Timeout for reading the full request body |
| `max_query_string_length` | `usize` | 4096 | Maximum query string length (`RestDispatcher` only; `RestRouter` leaves query parsing to axum) |
| `sse_keep_alive_interval` | `Duration` | 30 seconds | Periodic `: keep-alive` comment interval for SSE |
| `sse_channel_capacity` | `usize` | 64 | Backpressure channel between event reader and HTTP response |
| `max_batch_size` | `usize` | 100 | Maximum requests in a JSON-RPC batch |
| `require_version_header` | `bool` | `true` | Refuse requests without an `A2A-Version` header (`accept_missing_version_header()` turns it off) |
| `agent_card_max_age` | `u32` | 3600 | `Cache-Control: max-age`, in seconds, of the public agent card (spec §8.6.1) |
| `base_path` | `Option<String>` | `None` | Reverse-proxy path prefix stripped before routing (`with_base_path`, e.g. `"/agents/billing"`); read by `RestDispatcher`, `JsonRpcDispatcher`, `CombinedDispatcher`, and `RestRouter` |
| `supported_versions` | `Vec<ProtocolVersion>` | `[ProtocolVersion::V1_0]` | Protocol versions accepted and threaded into `CallContext::protocol_version` (`with_supported_versions`, e.g. to opt into `ProtocolVersion::V1_1`) |

`DispatchConfig` is `#[non_exhaustive]`: build one with
`DispatchConfig::default()` and its `with_*` methods, and pass it to
`JsonRpcDispatcher::with_config(handler, config)`,
`RestDispatcher::with_config`, `RestRouter::with_config` or
`CombinedDispatcher::with_config`.

## Running multiple transports

Serve JSON-RPC and REST on different ports with the same handler:

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
# use std::sync::Arc;
# struct MyExecutor;
# agent_executor!(MyExecutor, |_ctx, _queue| async { Ok(()) });
# fn make_agent_card(jsonrpc_url: &str, rest_url: &str) -> AgentCard {
#     AgentCard::new("my-agent", "1.0.0", AgentInterface::jsonrpc(jsonrpc_url))
#         .with_description("An example agent")
#         .with_interface(AgentInterface::rest(rest_url))
#         .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]))
# }
# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
use a2a_protocol_server::serve::{Server, shutdown_signal};

let handler = Arc::new(
    RequestHandlerBuilder::new(MyExecutor)
        .with_agent_card(make_agent_card("http://localhost:3000", "http://localhost:3001"))
        .build()
        .unwrap(),
);

// JSON-RPC on port 3000 and REST on port 3001, stopped by the same signal.
let jsonrpc = Server::bind("127.0.0.1:3000").await?;
let rest = Server::bind("127.0.0.1:3001").await?;
let (jsonrpc_report, rest_report) = tokio::join!(
    jsonrpc.serve_with_shutdown(JsonRpcDispatcher::new(Arc::clone(&handler)), shutdown_signal()),
    rest.serve_with_shutdown(RestDispatcher::new(handler), shutdown_signal()),
);
# let _ = (jsonrpc_report, rest_report);
# Ok(())
# }
```

### JSON-RPC and REST on one port

`CombinedDispatcher` serves both bindings on one listener. A `POST` to the
JSON-RPC path (`/` unless `with_jsonrpc_path` names another single segment,
such as `/a2a`), and its CORS preflight, go to JSON-RPC. Every other request
goes to REST, including the agent card, the health probes and every
tenant-prefixed route. Declare both interfaces on the card at that one URL:

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
# use std::sync::Arc;
# struct MyExecutor;
# agent_executor!(MyExecutor, |_ctx, _queue| async { Ok(()) });
# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
use a2a_protocol_server::dispatch::CombinedDispatcher;
use a2a_protocol_server::serve::{Server, shutdown_signal};

let card = AgentCard::new("my-agent", "1.0.0", AgentInterface::jsonrpc("http://localhost:3000/a2a"))
    .with_interface(AgentInterface::rest("http://localhost:3000"))
    .with_description("An example agent")
    .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]));
let handler = Arc::new(RequestHandlerBuilder::new(MyExecutor).with_agent_card(card).build()?);

let dispatcher = CombinedDispatcher::new(handler).with_jsonrpc_path("/a2a")?;
let report = Server::bind("127.0.0.1:3000")
    .await?
    .serve_with_shutdown(dispatcher, shutdown_signal())
    .await;
# let _ = report;
# Ok(())
# }
```

Like the single-binding dispatchers it works with `Server`, so TLS,
connection limits and a graceful shutdown apply to it too, and
`CombinedDispatcher::with_admin(AdminControlPlane)` mounts the opt-in
authenticated admin endpoints (`/admin/v1/halts`, `/admin/v1/leases`) on the
same listener. A JSON-RPC path with a `/` inside it, a `:`, or one of the REST
binding's own first segments (`/tasks`, `/extendedAgentCard`, `/.well-known`,
`/health`, `/ready`, `/admin`) is refused, because REST routes it or could.


## CORS

A browser refuses a cross-origin call unless the server answers with CORS
headers. This page shows how to turn them on for the HTTP dispatchers.

`JsonRpcDispatcher`, `RestDispatcher`, and `CombinedDispatcher` all support CORS
for browser-based clients via `with_cors(CorsConfig)`. It is off until
configured: without `with_cors`, no response carries CORS headers — an
`OPTIONS` preflight included — so a browser refuses the cross-origin call.
(`RestRouter` does not take `CorsConfig`; compose a `tower` layer such as
`tower_http::cors::CorsLayer` onto the `axum::Router` returned by
`into_router()` instead.)

```rust
# fn card() -> a2a_protocol_types::agent_card::AgentCard {
#     use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
#     AgentCard::new("my-agent", "1.0.0", AgentInterface::jsonrpc("http://localhost:3000"))
#         .with_description("An example agent")
#         .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]))
#         .with_capabilities(AgentCapabilities::none().with_streaming(true))
# }
# use a2a_protocol_sdk::prelude::*;
# struct MyAgent;
# agent_executor!(MyAgent, |_ctx, _queue| async { Ok(()) });
# fn main() -> Result<(), Box<dyn std::error::Error>> {
# let handler = std::sync::Arc::new(RequestHandlerBuilder::new(MyAgent).with_agent_card(card()).build()?);
use a2a_protocol_sdk::server::CorsConfig;

// Answers OPTIONS preflights, and adds the CORS headers to every response.
let dispatcher = JsonRpcDispatcher::new(handler)
    .with_cors(CorsConfig::new("https://my-app.example.com"));
# Ok(())
# }
```

### Defaults and setters

`CorsConfig::new(origin)` pins `Access-Control-Allow-Origin` to `origin`;
`CorsConfig::permissive()` sets `*` for local development or public APIs. Both
populate the remaining headers with A2A-ready defaults:

| Field | Setter | Default |
|---|---|---|
| `allow_origin` | `with_allow_origin` | Argument to `new` (or `*` for `permissive()`) |
| `allow_methods` | `with_allow_methods` | `GET, POST, PUT, DELETE, OPTIONS` |
| `allow_headers` | `with_allow_headers` | `content-type, authorization, a2a-version, a2a-extensions, last-event-id, x-a2a-notification-token` |
| `max_age_secs` | `with_max_age_secs` | `86400` (24 hours) |

> **Note on `with_allow_headers`:** `with_allow_headers` **replaces** the
> default list rather than appending to it. Keep `content-type` and
> `a2a-version` (plus `authorization`, `a2a-extensions`, and `last-event-id`
> when used) in your custom list, or browser preflights will fail.
