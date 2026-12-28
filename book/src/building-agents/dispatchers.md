# Dispatchers (JSON-RPC, REST, WebSocket, Axum & gRPC)

Dispatchers translate HTTP/gRPC requests into handler calls. a2a-rust provides five data-plane dispatchers — `JsonRpcDispatcher`, `RestDispatcher`, `RestRouter` (`axum` feature), `WebSocketDispatcher` (`websocket` feature), and `GrpcDispatcher` (`grpc` feature) — plus `CombinedDispatcher` to put JSON-RPC and REST on one listener ([JSON-RPC and REST on one port](./dispatchers/serving.md#json-rpc-and-rest-on-one-port)), and the opt-in authenticated `AdminControlPlane` / `AdminDispatcher` for fleet halts and lease inspection.

Every dispatcher feeds the same `RequestHandler`, so one handler can serve
several bindings at once and they share its tasks, push configs and executor.
What happens after the dispatcher hands a request on is on
[Request Handler & Builder](./handler.md#what-happens-to-a-request).

## Which dispatcher do I need

| Dispatcher | Binding | Feature | Page |
|---|---|---|---|
| `JsonRpcDispatcher` | JSON-RPC 2.0 over HTTP | none | [JSON-RPC dispatcher](./dispatchers/http.md#json-rpc-dispatcher) |
| `RestDispatcher` | HTTP+JSON (REST) | none | [REST dispatcher](./dispatchers/http.md#rest-dispatcher) |
| `CombinedDispatcher` | JSON-RPC and REST on one port | none | [Serving and combining](./dispatchers/serving.md#json-rpc-and-rest-on-one-port) |
| `RestRouter` | HTTP+JSON as an `axum::Router` | `axum` | [Axum router](./dispatchers/http.md#axum-router) |
| `WebSocketDispatcher` | JSON-RPC 2.0 over WebSocket | `websocket` | [WebSocket dispatcher](./dispatchers/websocket.md) |
| `GrpcDispatcher` | gRPC, `lf.a2a.v1.A2AService` | `grpc`, `grpc-tls` | [gRPC dispatcher](./dispatchers/grpc.md) |
| `AdminDispatcher` (`AdminControlPlane`) | Authenticated admin HTTP (`/admin/v1/halts`, `/admin/v1/leases`) and gRPC (`a2a.admin.v1.AdminService`) | none (`grpc` for gRPC) | [Admin control plane](./dispatchers/admin.md) (standalone, or opt-in via `with_admin` on [REST](./dispatchers/http.md#rest-dispatcher), [Combined](./dispatchers/serving.md#json-rpc-and-rest-on-one-port), and [gRPC](./dispatchers/grpc.md)) |

`AdminControlPlane::new(handler, auth)` fails closed: it refuses any
`ServerInterceptor` whose `authenticates()` returns `false`, and authenticates
every request before buffering the body or touching handler state. Run it on an
internal listener with `AdminDispatcher`, or mount it on an existing listener
with `RestDispatcher::with_admin`, `CombinedDispatcher::with_admin`, or
`GrpcDispatcher::with_admin`.

The rest of the chapter:

- [Serving and combining](./dispatchers/serving.md): the `serve` helpers,
  wiring into hyper by hand, the shared `DispatchConfig` limits, and several
  bindings from one handler.
- [CORS](./dispatchers/serving.md#cors): letting a browser on another origin call the
  agent.
- [Calling the handler directly](./handler.md#calling-the-handler-directly): skipping the
  dispatchers when you already own the HTTP surface.

## Next steps

- **[Push Notifications](./push-notifications.md)** — Webhook delivery
- **[Interceptors & Middleware](./interceptors.md)** — Request/response hooks
- **[Production Hardening](../deployment/production.md)** — Deployment best practices
