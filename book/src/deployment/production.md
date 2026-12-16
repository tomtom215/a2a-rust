# Production Hardening

What changes between an agent that runs on your laptop and one that serves
traffic. The checklist is the whole job in one list, and each line links to
the page that explains it. This page also covers the two settings everything
else assumes: the production profile and TLS.

| You want to | Read |
|---|---|
| Bound how long work runs, and how much one caller can take | [Timeouts and limits](./production/limits.md) |
| Stop or roll a replica without cutting its streams | [Graceful shutdown](./production/graceful-shutdown.md) |
| Give a load balancer or Kubernetes something to probe | [Health checks](./health-checks.md) |
| Serve browsers, or deliver push notifications safely | [Browsers and webhooks](./production/browsers-and-webhooks.md) |
| Get more requests out of each core | [Performance tuning](./production/performance.md) |
| Build an image and run it on Kubernetes | [Docker and Kubernetes](./containers.md) |
| Run more than one replica | [Running More Than One Replica](./horizontal-scaling.md) |
| Know what the SDK guarantees, and what it does not | [Security](./security.md) |

## Deployment checklist

- [ ] A profile for the kind of deployment applied (`DurableProduction`, with `Production` and `MultiTenant` for replicas and tenants), its report logged, and every escape hatch in it intended ([below](#choosing-a-profile))
- [ ] `Profile::Production` and `ServeConfig::production()` applied, or each refusal they make accounted for ([below](#the-production-profile))
- [ ] HTTPS termination configured ([below](#https))
- [ ] CORS origins restricted to known clients ([CORS](./production/browsers-and-webhooks.md#cors))
- [ ] Executor timeout set ([Timeouts and limits](./production/limits.md#executor-timeout))
- [ ] Max concurrent streams limited ([Timeouts and limits](./production/limits.md#concurrent-stream-limits))
- [ ] `ServeConfig::with_max_connections` set (connections are unbounded by default); header-read (30 s) and idle (75 s) timeouts left on ([Connections](./production/limits.md#connections))
- [ ] Task store TTL and capacity configured ([Timeouts and limits](./production/limits.md#task-store-limits))
- [ ] Rate limiting enabled for public-facing agents (plus `RateLimitConfig::fail_closed()` or a distributed `QuotaBackend` when enforcing fleet-wide ceilings across replicas) ([Rate limiting](./production/limits.md#rate-limiting))
- [ ] A2A clients built once and reused (not per-request) ([Performance tuning](./production/performance.md#client-retry--reuse))
- [ ] Structured logging enabled ([below](#logs-metrics-and-traces))
- [ ] Health check endpoint available ([Health checks](./health-checks.md))
- [ ] Push notification URLs restricted to HTTPS (`HttpPushSender::with_tls_config` defaults to `https_only = true`; chain `.https_only()` on `HttpPushSender::new()`), and default private file-URL blocking (`refuse_private_file_urls`, on by default) left enabled ([Push notification security](./production/browsers-and-webhooks.md#push-notification-security))
- [ ] If operators need remote halts or lease inspection, mount the opt-in fail-closed authenticated `AdminControlPlane` / `AdminDispatcher` on an internal listener ([Operations runbooks](./operations.md#halt-a-tenant-or-a-job))
- [ ] Body/query size limits verified ([Input handling](./security.md#input-handling))
- [ ] Graceful shutdown implemented ([Graceful shutdown](./production/graceful-shutdown.md))
- [ ] Server runs on jemalloc or mimalloc, not glibc's default allocator ([Allocator](./production/performance.md#allocator))

## Security

### Choosing a profile

A profile says what kind of deployment a handler is, and `build()` refuses a
configuration that does not fit it. Profiles combine; none changes a default.

| Deployment | Profiles | What `build()` then refuses |
|---|---|---|
| A developer's machine, a test, a demo | `LocalDevelopment` | Nothing, except being combined with `Production`, `DurableProduction`, or `RegulatedData` |
| One service whose state must survive a restart | `DurableProduction` | No authenticator; no task store, or one that keeps its tasks in this process; with push declared, a push-config store or push outbox in this process (or none); a halt, lease or audit store in this process; no turn claims, or claims kept in this process or blind to the task store's tasks (`TurnClaimStore::durability`, `serves_the_reaper`): another process logs a dead one's unfinished ending from its claim |
| Several replicas, tenants kept apart | `DurableProduction` + `Production` + `MultiTenant` | All of the above, and [below](#the-production-profile), and [multi-tenancy](./multi-tenancy.md)'s |
| Personal or otherwise regulated data | `RegulatedData`, usually with `DurableProduction` | No authenticator; an audit log that is missing, not required, or without privacy; task content not sealed (`EncryptedTaskStore`) and not declared encrypted at rest; private file URLs accepted via `allow_private_file_urls()` (private file URLs are refused by default); a push sender that allows private addresses or plain HTTP (`HttpPushSender::with_tls_config` defaults to `https_only = true`); a missing declaration of trusted proxies, key custody, backups or retention |

"In this process" means a store whose `durability()` is not
`Durability::Persistent`. The in-memory stores, and the SQLite stores over any
in-memory database (`sqlite::memory:`, or one named with `?mode=memory`, with
`cache=shared` or not), answer `Volatile`; the SQLite stores over a file and
the PostgreSQL stores answer `Persistent`, whether they opened their pool or
were handed one. A store of your own that keeps the trait's default answers
`Unknown` and is refused: answer `Persistent` from `durability()` for a store
whose writes outlive the process, and, for a task store, `true` from
`health_verified()` when its `health()` fails while its backend cannot take
reads or writes. Both are declarations, and `profile_report()` lists them as
not verified. `Persistent` says nothing about the host: the SQLite pools this
crate opens use WAL with `synchronous=NORMAL`, so the last transactions before
a power loss can be rolled back, and a SQLite file on a network filesystem is
not supported.

`RequestHandler::profile_report()` says what the handler was built to
promise: what `build()` checked, each escape hatch it was given and what that
gives up (`allow_process_local_stores()`, `accept_unisolated_tenants()`,
`share_tasks_across_callers()`, or `LocalDevelopment` itself), and what no
check at startup can establish. Each escape hatch is also logged at `WARN`. Log
the report when the service starts (the store here needs the `sqlite` feature):

```rust,no_run
use a2a_protocol_server::profile::Profile;
use a2a_protocol_server::store::SqliteTaskStore;
use a2a_protocol_server::{BearerTokenAuthInterceptor, RequestHandlerBuilder, agent_executor};

struct Agent;
agent_executor!(Agent, |_ctx, _queue| async { Ok(()) });

async fn build() -> Result<(), Box<dyn std::error::Error>> {
    let handler = RequestHandlerBuilder::new(Agent)
        .without_agent_card()
        .with_profile(Profile::DurableProduction)
        .with_interceptor(BearerTokenAuthInterceptor::with_labelled_tokens([("token", "caller")]))
        .with_task_store(SqliteTaskStore::new("sqlite:///var/lib/agent/tasks.db").await?)
        .build()?; // refuses, naming what is missing
    println!("{}", handler.profile_report());
    Ok(())
}
```

For that handler the report lists, as not verifiable at startup: backups and a
rehearsed restore, the database outliving its host, a tool loop's step journal
(it belongs to the executor, which the handler cannot see), where the keys of
encrypted stores are kept, and whether retention jobs are scheduled. Those are
the deployment's to show.

`RegulatedData` relies on controls no process can see, so it asks the
deployment to state them, and refuses to build until it has. Each statement is
carried into the report as *declared, not verified*, beside what was checked, so
the startup log records what the deployment said it does:

```rust,no_run
use a2a_protocol_server::profile::{ExternalControl, Profile};
use a2a_protocol_server::RequestHandlerBuilder;

fn declare(b: RequestHandlerBuilder) -> RequestHandlerBuilder {
    b.with_profile(Profile::RegulatedData)
        .declare_external_control(
            ExternalControl::TrustedProxies,
            "the ingress at 10.0.0.0/24 sets X-Forwarded-For; nothing else is trusted",
        )
        .declare_external_control(ExternalControl::KeyCustody, "KEK in the cloud KMS, rotated yearly")
        .declare_external_control(ExternalControl::Backups, "nightly to another region; restore rehearsed")
        .declare_external_control(ExternalControl::Retention, "purge_expired and AuditLog::purge daily")
}
```

What it cannot see is listed too: that a declaration is true, what an executor
or a tool sends out, and any legal duty such as a lawful basis.

### The production profile

Two presets turn the startup warnings and the safety settings a delegated
deployment needs into refusals (ADR 0025). Neither changes a default.
`Profile::Production` makes `build()` refuse a handler with no
authenticating interceptor, no halt store, no lease store, no turn claims (the
SQL task stores provide them; without them no reaper runs to end a parked
task whose lease lapsed), or no content signer (ADR 0027, feature
`signing`).
`ServeConfig::production()` makes the server return at once, accepting
nothing, when it would serve plaintext beyond loopback or a binding the agent
card does not declare; `ServeReport::refused` says why.

```rust,no_run
use std::sync::Arc;
use a2a_protocol_server::dispatch::JsonRpcDispatcher;
use a2a_protocol_server::profile::Profile;
use a2a_protocol_server::serve::{ServeConfig, Server, shutdown_signal};
use a2a_protocol_server::store::{InMemoryHaltStore, InMemoryLeaseStore, InMemoryTurnClaims};
use a2a_protocol_server::{BearerTokenAuthInterceptor, RequestHandlerBuilder, agent_executor};
use a2a_protocol_types::agent_card::{AgentCard, AgentInterface, AgentSkill};
use a2a_protocol_extensions::provenance::ContentSigner;

struct Agent;
agent_executor!(Agent, |_ctx, _queue| async { Ok(()) });

async fn run(signing_key_pkcs8: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    let card = AgentCard::new("agent", "1.0.0", AgentInterface::jsonrpc("https://agent.example/a2a"))
        .with_description("an agent other agents delegate to")
        .with_skill(AgentSkill::new("s", "S", "d").with_tags(["t"]))
        // Spec §13.3: the scheme the bearer interceptor checks, required of
        // every call.
        .with_bearer_auth("bearer");
    let handler = RequestHandlerBuilder::new(Agent)
        .with_agent_card(card)
        .with_profile(Profile::Production)
        .with_interceptor(BearerTokenAuthInterceptor::with_labelled_tokens([("token", "caller")]))
        .with_halt_store(InMemoryHaltStore::new())
        .with_lease_store(InMemoryLeaseStore::new())
        // One process serves every request for a task here; the SQL task
        // stores provide turn claims across replicas.
        .with_turn_claims(InMemoryTurnClaims::new())
        .with_content_signer(ContentSigner::ed25519("agent-2026-10", signing_key_pkcs8)?)
        .build()?; // succeeds when all required production controls are present
    // TLS ends at the ingress in front of this pod.
    let config = ServeConfig::production().with_tls_terminated_in_front();
    Server::bind("0.0.0.0:3000")
        .await?
        .with_config(config)
        .serve_with_shutdown(JsonRpcDispatcher::new(Arc::new(handler)), shutdown_signal())
        .await
        .into_result()?;
    Ok(())
}
```

Use `PostgresHaltStore` and `PostgresLeaseStore` (feature `postgres`) when
more than one replica serves the agent: both are shared through the database.
With a task store that several replicas share (the SQL stores), `build()`
refuses an in-memory halt, lease, push-config (when the card declares push) or
audit store, naming the store and the one to use. A deployment that routes
every request for a task to one replica calls `allow_process_local_stores()`.

> **Upgrading from 0.16 with `PostgresLeaseStore`:** Leases moved from
> tenant-scoped keys to partition-scoped keys (tenant + caller under caller
> isolation), so `/ready` returns `503 pre_partition_leases` until any legacy
> `key_version IS NULL` lease rows are drained. Follow the offline drain and
> SQL verification steps in [Upgrade from 0.16 to 0.17](./operations.md#upgrade-from-016-to-017)
> (see also [Upgrading from 0.16 to 0.17](../reference/upgrading/0.16-to-0.17.md)).

`SqliteHaltStore` and `SqliteLeaseStore` (feature `sqlite`) keep halts and
leases across a restart, and serve the processes of one host that open the same
file (a lease's deadlines are read from that host's clock), but a SQLite file is
not shared between pods. On PostgreSQL, turn claims—backed by amortized replica
heartbeats and 64-shard `LISTEN`/`NOTIFY`—coordinate turns across replicas
without requiring session affinity; see
[Running More Than One Replica](./horizontal-scaling.md). The
gRPC dispatcher serves on its own listener, which `ServeConfig` does not
reach. The WebSocket dispatcher can too, or, since 0.16.0, on the HTTP port
through `CombinedDispatcher::with_websocket`, where `ServeConfig`'s
connection cap and shutdown apply to it
([WebSocket: on the HTTP port](../building-agents/dispatchers/websocket.md#on-the-http-port)).

### HTTPS

Always use HTTPS in production. The **client** (and, through
`a2a-protocol-sdk`, the server's push sender) ship TLS out of the box via the
default `tls-rustls` feature — `https://` agents and webhooks work with no
extra setup. So does a direct dependency on `a2a-protocol-server` since 0.16.0
(before it, the feature was off there and `https://` webhooks, JWKS and model
endpoints could not be reached until you added `features = ["tls-rustls"]`);
`default-features = false` opts out.

The **server** terminates TLS itself on `serve::Server` (spec §14:
"Implementations SHOULD support HTTPS"), with the same `tls-rustls` feature,
which `a2a-protocol-sdk` and `a2a-protocol-server` enable by default. Give it a certificate chain and
key in PEM, or a `rustls::ServerConfig` you built (client certificates,
another crypto provider) with `with_tls`:

```rust,no_run
# use std::sync::Arc;
# async fn run(
#     handler: Arc<a2a_protocol_sdk::server::RequestHandler>,
#     shutdown: impl std::future::Future<Output = ()> + Send,
# ) -> std::io::Result<()> {
use a2a_protocol_sdk::server::JsonRpcDispatcher;
use a2a_protocol_sdk::server::serve::Server;

let cert_chain = std::fs::read("/etc/a2a/cert.pem")?;
let key = std::fs::read("/etc/a2a/key.pem")?;
let report = Server::bind("0.0.0.0:443")
    .await?
    .with_tls_pem(&cert_chain, &key)?
    .serve_with_shutdown(JsonRpcDispatcher::new(handler), shutdown)
    .await;
# let _ = report;
# Ok(())
# }
```

The listener then speaks TLS only, offering HTTP/2 and HTTP/1.1 by ALPN. A
handshake must finish within `ServeConfig::header_read_timeout`; one that
fails closes the connection and counts as failed in the connection-pool
metrics. The WebSocket listener terminates TLS itself with
`WebSocketDispatcher::with_tls` or `with_tls_pem` (`tls-rustls`), and the gRPC
listener with `GrpcDispatcher::with_tls_pem` or `GrpcDispatcher::with_rustls`
(`grpc-tls` + `tls-rustls`, advertising `["h2", "http/1.1"]` ALPN so HTTP/1.1
clients can fetch `/.well-known/agent-card.json` over TLS on the same port—unlike
tonic's `GrpcDispatcher::with_tls`, which advertises `h2` only); without those
calls they are plaintext too. So is a `Server` without `with_tls`: run it behind a
TLS-terminating reverse proxy (nginx, Caddy, a cloud load
balancer), as is also the usual choice when certificates are managed outside
the process:

```text
Client ──HTTPS──→ [nginx/Caddy] ──HTTP──→ [a2a-rust agent]
```

Authentication, outbound-request (SSRF) checks, data at rest, input limits
and the known gaps are on [Security](./security.md), which states what holds
by construction; this chapter is the configuration that turns it on.

## Logs, metrics and traces

The client, the server and the SDK log through `tracing` by default (the
`tracing` feature). Install a subscriber to see the output:

```toml
[dependencies]
a2a-protocol-server = "0.17"
tracing-subscriber = { version = "0.3", features = ["env-filter"] }
```

```rust
use tracing_subscriber::EnvFilter;

tracing_subscriber::fmt()
    .with_env_filter(
        EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| EnvFilter::new("info"))
    )
    // For log aggregation, enable tracing-subscriber's `json` feature and
    // add `.json()` here.
    .init();
```

`RUST_LOG=debug` gives verbose output, `RUST_LOG=a2a_protocol_server=debug`
the server's alone. Metrics are recorded by default (`otel`) and traces are
spans of the same subscriber; `Telemetry` (backed by `a2a-protocol-telemetry`)
exports all three over OTLP from the standard `OTEL_*` variables when you opt
in to the `otlp` feature on `a2a-protocol-sdk` or `a2a-protocol-server`.
[Observability](./observability.md) has the setup for a laptop and for
Kubernetes, the metric catalogue, and the dashboards and alerts that ship.

## Next steps

- **[Security](./security.md)** — Guarantees by construction, opt-in protections, and known gaps
- **[Observability](./observability.md)** — OpenTelemetry export, Prometheus alerts, and Grafana dashboards
- **[Running More Than One Replica](./horizontal-scaling.md)** — Shared stores, turn claims, and horizontal scaling
- **[Configuration Reference](../reference/configuration.md)** — All configuration options and defaults
