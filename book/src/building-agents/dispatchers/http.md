<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# HTTP dispatchers (JSON-RPC, REST & Axum)

Core HTTP transport dispatchers for serving A2A over JSON-RPC 2.0, HTTP+JSON (REST), and Axum routers.

## JSON-RPC dispatcher

`JsonRpcDispatcher` serves the JSON-RPC 2.0 binding: every method is a `POST`
to one path. This page shows how to build one, what it does with batches and
notifications, and which version and content types it accepts.

Routes JSON-RPC 2.0 requests to the handler:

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
use a2a_protocol_sdk::server::JsonRpcDispatcher;
use std::sync::Arc;

let dispatcher = Arc::new(JsonRpcDispatcher::new(handler));
# Ok(())
# }
```

### Features

- **Single endpoint** — All methods go to `/` as POST requests
- **Agent card** — `GET /.well-known/agent-card.json` returns the agent card (same as REST)
- **Health, readiness, and load probes** — `GET|HEAD /health` (liveness, `200`), `/ready` (probes the task store, `200` or `503`), and `/load` (when `with_load_reporting()` is enabled) are answered directly before JSON-RPC parsing
- **Batch support** — Handles JSON-RPC batch arrays
- **ID preservation** — Echoes back the exact request ID (string, number, float, null). The client validates that response IDs match request IDs.
- **Notifications** — A request with no `id` member is run and gets no reply: `204 No Content` over HTTP, no entry in a batch's array (`204` when every member is one), no frame over WebSocket. `"id": null` is a call and is answered; a streaming method sent as a notification is not run
- **Streaming** — `SendStreamingMessage` and `SubscribeToTask` return SSE streams
- **CORS** — Configurable cross-origin headers
- **Content type** — Accepts `application/json` and `application/a2a+json`
- **Extensions echo** — Echoes the activated extension set in the `A2A-Extensions` response header
- **HTTP auth and retry headers** — Authentication refusals return HTTP `401` (with `WWW-Authenticate`) or `403` alongside the JSON-RPC error body so HTTP clients can refresh tokens, and rate-limited or overloaded responses include an HTTP `Retry-After` header alongside `RetryInfo` in `error.data`
- **Version negotiation** — Requires the `A2A-Version` header (or the `A2A-Version` query parameter, §3.6.1) by default: a request without it (read as v0.3, spec §3.6.2) or naming a version not in `DispatchConfig::supported_versions` (defaults to `[ProtocolVersion::V1_0]`, so `1.1` is refused unless opted in via `DispatchConfig::with_supported_versions`; patch numbers are ignored) is refused with `VersionNotSupported` (-32009). Responses echo the negotiated `A2A-Version`. `DispatchConfig::accept_missing_version_header()` admits header-less requests

### Batch restrictions

Streaming methods cannot appear in batch requests:
- `SendStreamingMessage` in a batch → error response
- `SubscribeToTask` in a batch → error response

An empty batch `[]` is answered with Invalid Request (-32600).

Batch size is limited by `DispatchConfig::max_batch_size` (default 100). Batches exceeding this limit are rejected with Invalid Request (-32600) before any individual request is dispatched.

Individual batch items may carry per-item W3C Trace Context (`traceparent` and
optionally `tracestate`) inside `params._meta` (or `params.metadata`). The
dispatcher overlays that trace onto the item's call span and links it back to
any distinct outer HTTP batch trace.

To serve it, and to set its body-size, read-time and batch limits
(`DispatchConfig`), see [Serving and combining](./serving.md).

## REST dispatcher

`RestDispatcher` serves the HTTP+JSON binding: one route per method, tenants in
the path, and protections against path traversal and oversized requests built
in. This page has its route table and what it refuses.

Routes RESTful HTTP requests to the handler:

```rust,no_run
# fn card() -> a2a_protocol_types::agent_card::AgentCard {
#     use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
#     AgentCard::new("my-agent", "1.0.0", AgentInterface::rest("http://localhost:3000"))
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
use a2a_protocol_sdk::server::RestDispatcher;
use std::sync::Arc;

let dispatcher = Arc::new(RestDispatcher::new(handler));
# Ok(())
# }
```

### Route table

| Method | Path | Handler |
|--------|------|---------|
| `POST` | `/message:send` | SendMessage |
| `POST` | `/message:stream` | SendStreamingMessage |
| `GET` | `/tasks` | ListTasks |
| `GET` | `/tasks/{id}` | GetTask |
| `POST` | `/tasks/{id}:cancel` | CancelTask |
| `GET\|POST` | `/tasks/{id}:subscribe` | SubscribeToTask |
| `GET` | `/extendedAgentCard` | GetExtendedAgentCard |
| `POST` | `/tasks/{id}/pushNotificationConfigs` | CreateTaskPushNotificationConfig |
| `GET` | `/tasks/{id}/pushNotificationConfigs` | ListTaskPushNotificationConfigs |
| `GET` | `/tasks/{id}/pushNotificationConfigs/{cfgId}` | GetTaskPushNotificationConfig |
| `DELETE` | `/tasks/{id}/pushNotificationConfigs/{cfgId}` | DeleteTaskPushNotificationConfig |
| `GET` | `/.well-known/agent-card.json` | AgentCard |
| `GET\|HEAD` | `/health` | Liveness probe, answered `200 {"status":"ok"}` |
| `GET\|HEAD` | `/ready` | Readiness probe (checks task store, 2 s timeout): `200 {"status":"ready"}` or `503 {"status":"not_ready","reason":…}` (includes `"halted":true` while globally halted) |
| `GET\|HEAD` | `/load` | Load metrics JSON (enabled via `RequestHandlerBuilder::with_load_reporting()`) |
| `GET\|POST\|DELETE` | `/admin/v1/halts`, `/admin/v1/leases` | Opt-in authenticated admin control plane (mounted via `RestDispatcher::with_admin(AdminControlPlane)`) |

### Multi-tenancy

Tenant-scoped routes accept two forms — the canonical bare-segment form from
the spec proto's `google.api.http` additional bindings (what official-SDK
REST clients send), and this SDK's original explicit prefix:

```text
# Canonical form
GET  /acme-corp/tasks
POST /acme-corp/message:send

# Explicit form
GET  /tenants/acme-corp/tasks
POST /tenants/acme-corp/message:send
```

In the canonical form, literal route segments always win over the tenant
variable (a tenant named like a route head must use the explicit form).

### Built-in security

The REST dispatcher includes automatic protections:

| Protection | Behavior |
|-----------|----------|
| **Path traversal** | a `.` or `..` path segment, raw or percent-encoded at any depth, or separated with `\` → 400; an id that merely contains `..` is served |
| **Query string size** | Over 4 KiB → 414 |
| **Body size** | Over 4 MiB → 413 |
| **Body read timeout** | Request body not received within `body_read_timeout` (default 30 s) → 408 |
| **Version negotiation** | Requires `A2A-Version` header or `?A2A-Version=` query param (`[ProtocolVersion::V1_0]` by default; configurable via `DispatchConfig::with_supported_versions`; absent/empty refused as v0.3 unless `accept_missing_version_header()` is set) → `400` (`VersionNotSupportedError`), echoing the negotiated `A2A-Version` on responses |
| **Content type** | Accepts `application/json` and `application/a2a+json` (any other `Content-Type` on a `POST` is `ContentTypeNotSupportedError`, 400). Answers `application/a2a+json` unless the request's `Accept` prefers `application/json` or asks only for `text/event-stream`; the agent card and `/health`, `/ready`, `/load` stay `application/json` ([negotiation](../../concepts/transport-layers/rest.md#content-types)) |

When deployed behind a reverse proxy that keeps a path prefix, set
`DispatchConfig::with_base_path("/agents/billing")` so the dispatcher strips
the prefix before routing.


To serve it, and to change the limits above (`DispatchConfig`), see
[Serving and combining](./serving.md).

## Axum router

`RestRouter` serves the REST binding as an `axum::Router`, so an existing Axum
application can mount the agent beside its own routes and middleware. This
page shows how, and where it differs from `RestDispatcher`.

For projects already using Axum, the `axum` feature provides `RestRouter` — an
idiomatic adapter that wraps `RequestHandler` as an `axum::Router`:

```toml
a2a-protocol-server = { version = "0.17", features = ["axum"] }
```

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
# struct MyExecutor;
# agent_executor!(MyExecutor, |_ctx, _queue| async { Ok(()) });
# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
# let card = AgentCard::new("my-agent", "1.0.0", AgentInterface::rest("http://localhost:3000")).with_description("An example agent").with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]));
use a2a_protocol_server::RestRouter;
use std::sync::Arc;

let handler = Arc::new(
    RequestHandlerBuilder::new(MyExecutor)
        .with_agent_card(card)
        .build()
        .unwrap(),
);

// The router alone: `Server` serves it, with `ServeConfig`'s header-read and
// idle timeouts, connection cap, loopback `Host` check and production
// refusal, and a shutdown that ends the tasks in flight before it drains.
let report = a2a_protocol_server::serve::Server::bind("0.0.0.0:3000")
    .await?
    .serve_with_shutdown(RestRouter::new(handler), a2a_protocol_server::serve::shutdown_signal())
    .await;
if let Some(why) = report.refused {
    return Err(why.into());
}
# Ok(())
# }
```

`RestRouter` is a `Dispatcher` since 0.16.0 (ADR 0052). Until then it could
only be served with `axum::serve`, which has none of `Server`'s protections.
It is the same type as `A2aRouter`, under a name that says which binding it
serves (ADR 0053).

### Composability

`into_router()` returns the `axum::Router`, for an application that merges it
with its own routes and middleware and serves the result with `axum::serve`
(which then owns the timeouts and the shutdown):

```rust
# fn card() -> a2a_protocol_types::agent_card::AgentCard {
#     use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
#     AgentCard::new("my-agent", "1.0.0", AgentInterface::rest("http://localhost:3000"))
#         .with_description("An example agent")
#         .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]))
#         .with_capabilities(AgentCapabilities::none().with_streaming(true))
# }
# use a2a_protocol_sdk::prelude::*;
# struct MyAgent;
# agent_executor!(MyAgent, |_ctx, _queue| async { Ok(()) });
# async fn custom_handler() -> &'static str { "ok" }
# fn main() -> Result<(), Box<dyn std::error::Error>> {
# let handler = std::sync::Arc::new(RequestHandlerBuilder::new(MyAgent).with_agent_card(card()).build()?);
# use a2a_protocol_server::RestRouter;
let app = axum::Router::new()
    .merge(RestRouter::new(handler).into_router())
    .route("/custom", axum::routing::get(custom_handler));
# Ok(())
# }
```

### Routes

All 11 A2A REST methods are mapped, plus agent card discovery
(`/.well-known/agent-card.json`) and health, readiness, and load probes
(`/health`, `/ready`, and `/load` when `with_load_reporting()` is enabled —
which also stamps `endpoint-load-metrics` onto responses). Streaming methods
return SSE responses. The router delegates entirely to `RequestHandler` — zero
business logic duplication.

`RestRouter` honours `DispatchConfig::base_path` (nesting the same routes under
the configured reverse-proxy prefix alongside the root) and can share `/` for
WebSocket upgrades via `RestRouter::with_websocket` (see
[On the HTTP port](./websocket.md#on-the-http-port)).

`RestRouter` matches `RestDispatcher` on multi-tenant routing:

- Canonical proto `additional_bindings`: `/{tenant}/message:send`,
  `/{tenant}/message:stream`, `/{tenant}/tasks`, `/{tenant}/tasks/{id}`,
  `/{tenant}/extendedAgentCard`, and push-config subroutes.
- Explicit prefix form: `/tenants/{tenant}/…`.
- Query and body fallback: `?tenant=` on GET/DELETE or `"tenant"` in POST
  bodies (a path prefix wins over query and body).
- Authoritative resolution: any configured `TenantResolver` (for example
  `HeaderTenantResolver` or `PathSegmentTenantResolver`, reading forwarded
  headers plus `:path`) overrides client-supplied values. Pair it with
  `require_resolved_tenant()` to reject requests without a resolved tenant.
