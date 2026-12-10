<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Admin control plane

`AdminControlPlane` exposes fleet halt management and active lease inspection
over authenticated HTTP (`/admin/v1/halts`, `/admin/v1/leases`) and gRPC
(`a2a.admin.v1.AdminService`, feature `grpc`). It is **opt-in** and **fails
closed**: no data-plane dispatcher exposes `/admin/v1/*` unless you explicitly
mount an `AdminControlPlane`, and `AdminControlPlane::new` refuses any
interceptor whose `ServerInterceptor::authenticates()` returns `false`.

## Security model

Every admin request passes through three guards before handler state is touched:

1. **Mandatory authentication at construction.** `AdminControlPlane::new(handler, auth)`
   checks `auth.authenticates()` and returns `ServerError::InvalidParams` if it
   is `false`. Built-in authenticators (`BearerTokenAuthInterceptor`,
   `ApiKeyAuthInterceptor`, `JwtAuthInterceptor`, `MtlsAuthInterceptor`,
   `ForwardedClientCertInterceptor`) all return `true`.
2. **Authenticate before routing or reading the body.** The HTTP and gRPC
   routers run the admin interceptor chain (including any additional
   authorization or rate-limit interceptors appended with `with_interceptor`)
   before buffering the request payload or distinguishing `404` / `405` on
   unknown `/admin/v1/*` paths.
3. **Optional required caller identity.** Calling
   `require_caller_identity(true)` fails closed with `403` /
   `PERMISSION_DENIED` whenever authentication succeeds without establishing a
   non-empty `CallContext::caller_identity()` (for example, an unlabelled
   bearer token). When `by` is omitted from a halt or resume request, the
   recorded actor defaults to `ctx.caller_identity()` and falls back to
   `"admin"`.

| Setting | Default | Bound / behaviour |
|---|---|---|
| `require_caller_identity` | `false` | `true` rejects requests with no `CallContext::caller_identity()` (`403` / `PERMISSION_DENIED`) |
| `with_max_body_size` | `64 KiB` (`DEFAULT_ADMIN_MAX_BODY_SIZE`) | Clamped to `>= 1` byte; enforces HTTP body cap and gRPC max decoding size |
| `with_max_leases` | `1_000` (`DEFAULT_ADMIN_MAX_LEASES`) | Clamped to `1..=10_000`; `GET /admin/v1/leases` sets `truncated: true` when more rows exist |
| Body read timeout | `10 s` | Bounds slow HTTP request bodies on `POST` / `DELETE /admin/v1/halts` |

## Mounting options

Prefer running `AdminDispatcher` on a **separate internal or loopback
listener** (reachable only from your operator VPN, bastion, or mesh
control-plane identity). When you need a single port, mount the same
`AdminControlPlane` onto an existing dispatcher with `with_admin`:

| Mount point | Served surface | Notes |
|---|---|---|
| `AdminDispatcher::new(control)` | HTTP `/admin/v1/halts`, `/admin/v1/leases` | Standalone `Dispatcher`; bind on an internal address with `Server` |
| `RestDispatcher::with_admin(control)` | HTTP `/admin/v1/*` alongside REST routes | Data-plane and admin interceptor chains stay separate |
| `CombinedDispatcher::with_admin(control)` | HTTP `/admin/v1/*` alongside JSON-RPC + REST | Single HTTP port for data and control planes |
| `GrpcDispatcher::with_admin(control)` (`grpc`) | gRPC `a2a.admin.v1.AdminService` + HTTP/2 `/admin/v1/*` | Both gRPC clients (`AdminGrpcClient`) and HTTP/2 clients work on the same listener |

### Dedicated internal listener

```rust,no_run
# fn card() -> a2a_protocol_types::agent_card::AgentCard {
#     use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
#     AgentCard::new("my-agent", "1.0.0", AgentInterface::rest("https://agent.example.com"))
#         .with_description("An example agent")
#         .with_skill(AgentSkill::new("work", "Work", "Runs tasks").with_tags(["work"]))
#         .with_capabilities(AgentCapabilities::none())
# }
# use a2a_protocol_sdk::prelude::*;
# struct MyAgent;
# agent_executor!(MyAgent, |_ctx, _queue| async { Ok(()) });
# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
use std::sync::Arc;
use a2a_protocol_sdk::server::{
    AdminControlPlane, AdminDispatcher, BearerTokenAuthInterceptor, Server, shutdown_signal,
};

let handler = Arc::new(
    RequestHandlerBuilder::new(MyAgent)
        .with_agent_card(card())
        .build()?,
);

// Labelled tokens populate CallContext::caller_identity() for the audit trail.
let admin_auth = BearerTokenAuthInterceptor::with_labelled_tokens([
    (std::env::var("A2A_ADMIN_TOKEN")?, "ops-oncall"),
]);

let control = AdminControlPlane::new(Arc::clone(&handler), admin_auth)?
    .require_caller_identity(true)?
    .with_max_leases(500)?;

let admin_server = Server::bind("127.0.0.1:9090").await?;
let report = admin_server
    .serve_with_shutdown(AdminDispatcher::new(control), shutdown_signal())
    .await;
report.into_result()?;
# Ok(())
# }
```

To mount on the same listener as JSON-RPC and REST instead, pass `control` to
`CombinedDispatcher::new(handler).with_admin(control)` (or
`RestDispatcher::new(handler).with_admin(control)`, or
`GrpcDispatcher::new(handler).with_admin(control)` with the `grpc` feature).

## HTTP and gRPC wire surface

All DTOs live in `a2a_protocol_extensions::admin` (re-exported as
`a2a_protocol_sdk::extensions::admin`) so supervisors and the `a2a` CLI never
depend on `a2a-protocol-server`.

| Operation | HTTP route | gRPC RPC (`a2a.admin.v1.AdminService`) | Handler action |
|---|---|---|---|
| List active halts | `GET /admin/v1/halts` | `ListHalts` | `RequestHandler::active_halts()` |
| Create a halt | `POST /admin/v1/halts` | `Halt` | `RequestHandler::halt(scope, actor, reason)` |
| Lift a halt | `DELETE /admin/v1/halts` | `Resume` | `RequestHandler::resume(scope, actor)` |
| List leases | `GET /admin/v1/leases` | `ListLeases` | `RequestHandler::list_leases(tenant, limit)` |

### Scopes and request shapes

`AdminHaltScope` is tagged with `"kind"` in camelCase:

- `{"kind": "all"}` — halts every tenant on the deployment.
- `{"kind": "tenant", "tenant": "acme"}` — halts one tenant partition (`""` for
  the un-tenanted default partition).
- `{"kind": "root", "tenant": "acme", "root": "job-42"}` — halts one delegation
  job lineage root inside a tenant.

Key validation rules:

- `POST /admin/v1/halts` requires a JSON body (`CreateHaltRequest`) with a
  non-empty `reason` (whitespace-only reasons return `InvalidParams` / `400`).
  When the authenticating interceptor assigns a verified caller identity (such
  as `BearerTokenAuthInterceptor::with_labelled_tokens`), that identity is
  always recorded as the halt/resume actor — a caller-supplied `by` field is
  only used as a fallback when no verified caller identity is present.
  Its response (`HaltActionResponse`) reports the `scope`, the `stopped` task
  IDs cancelled on this replica, and `persisted` (`Some(true)` when written to
  a configured `HaltStore`, such as `PostgresHaltStore` under feature
  `postgres`).
- `DELETE /admin/v1/halts` accepts either a JSON body (`ResumeHaltRequest`) or
  an explicit query string (`?scope=all`, `?scope=tenant&tenant=acme`, or
  `?scope=root&tenant=acme&root=job-42`, with optional `&by=operator`).
  Query-parameter combinations that conflict (such as `scope=all&tenant=acme`)
  or omit `scope` fail closed with `400`.
- `GET /admin/v1/leases` accepts optional `?tenant=<id>` and `?limit=<n>` query
  parameters (`limit` is clamped to `1..=max_leases`). Each `AdminLeaseEntry`
  reports `tenant`, `taskId`, `ttlMs`, `deadlineMs`, `generation`, optional
  `groupId`, and `lapsed`.

## Calling from Rust (`AdminClient` and `AdminGrpcClient`)

`a2a_protocol_client::admin` (also available as
`a2a_protocol_sdk::client::admin`) provides typed HTTP (`AdminClient`) and
gRPC (`AdminGrpcClient`, feature `grpc`) clients with `with_bearer_token`,
`with_header` / `with_headers`, `with_timeout`, and custom TLS constructors
(`AdminClient::with_tls_config` under `tls-rustls`;
`AdminGrpcClient::connect_with_tls` under `grpc-tls`).

```rust,no_run
# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
use std::time::Duration;
use a2a_protocol_sdk::client::admin::AdminClient;
use a2a_protocol_sdk::extensions::admin::{
    AdminHaltScope, CreateHaltRequest, ResumeHaltRequest,
};

let admin = AdminClient::new("https://agent.internal:9090")?
    .with_bearer_token(std::env::var("A2A_ADMIN_TOKEN")?)
    .with_timeout(Duration::from_secs(10));

// Halt one tenant across the fleet (persisted when a shared HaltStore is configured).
let req = CreateHaltRequest::new(AdminHaltScope::tenant("acme"), "incident-412")
    .with_by("ops-oncall");
let halted = admin.halt(&req).await?;
println!("stopped locally: {:?}, persisted: {:?}", halted.stopped, halted.persisted);

// Inspect up to 100 active or lapsed leases for that tenant.
let leases = admin.list_leases(Some("acme"), Some(100)).await?;
println!("{} lease(s), truncated={}", leases.leases.len(), leases.truncated);

// Lift the halt once the incident is resolved.
let resumed = admin
    .resume(&ResumeHaltRequest::new(AdminHaltScope::tenant("acme")))
    .await?;
println!("halt lifted: {}", resumed.resumed);
# Ok(())
# }
```

With the `grpc` feature enabled, `AdminGrpcClient::connect("https://agent.internal:50051").await?`
exposes the same `list_halts()`, `halt(&req)`, `resume(&req)`, and
`list_leases(&ListLeasesRequest::new().with_tenant("acme").with_limit(100))`
methods over `a2a.admin.v1.AdminService`.

## Calling from the `a2a` CLI

Operators can drive the exact same HTTP or gRPC endpoints with `a2a halt`,
`a2a resume`, and `a2a leases` (see [The `a2a` Command-Line Client](../../reference/cli.md)):

```bash
export A2A_BEARER_TOKEN="$ADMIN_TOKEN"

# List active halts
a2a halt https://agent.internal:9090 --list

# Halt one delegation root inside tenant `acme`
a2a --tenant acme halt https://agent.internal:9090 --root job-42 --reason "runaway tool loop"

# Inspect leases for tenant `acme` over gRPC instead of HTTP
a2a --binding grpc --tenant acme leases https://agent.internal:50051 --limit 50

# Lift the halt
a2a --tenant acme resume https://agent.internal:9090 --root job-42
```

## Where to go next

- [Human Oversight](../../deployment/oversight.md) — Halt scopes, shared
  `PostgresHaltStore`, approval gates, and quorum policies
- [Operations Runbooks](../../deployment/operations.md) — Incident procedures
  for halting, inspecting leases, and resuming a fleet
- [Delegating to Another Agent](../../client/delegation.md) — Hierarchical
  `LeaseGroup`s, `RenewalWheel`, and `DelegationGroup` cancellation
- [The `a2a` Command-Line Client](../../reference/cli.md) — Complete flag
  reference for `a2a halt`, `a2a resume`, and `a2a leases`
