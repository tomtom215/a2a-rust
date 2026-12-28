<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Interceptor patterns

Most interceptors do one of three jobs: log each call, count calls, or limit
how often a caller may call. This page sketches the first two and covers the
built-in `RateLimitInterceptor` in full.

## Logging

Log the method, the outcome, and how long the call took from [`on_complete`](../interceptors.md#seeing-every-outcome-on_complete)
(`CallContext::received_at()` is when the call arrived):

```rust
# use std::future::Future;
# use std::pin::Pin;
# use a2a_protocol_sdk::prelude::*;
use a2a_protocol_sdk::server::{CallContext, CallOutcome, ServerInterceptor};

struct LoggingInterceptor;

impl ServerInterceptor for LoggingInterceptor {
    fn before<'a>(
        &'a self,
        _ctx: &'a CallContext,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }

    fn after<'a>(
        &'a self,
        _ctx: &'a CallContext,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }

    fn on_complete<'a>(
        &'a self,
        ctx: &'a CallContext,
        outcome: CallOutcome<'a>,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            let elapsed_ms = ctx.received_at().elapsed().as_millis();
            match outcome {
                CallOutcome::Succeeded => {
                    println!("{} completed in {elapsed_ms}ms", ctx.method());
                }
                CallOutcome::Failed(err) => {
                    println!(
                        "{} failed: {} ({elapsed_ms}ms)",
                        ctx.method(),
                        err.metric_label()
                    );
                }
                CallOutcome::Cancelled => {
                    println!("{} cancelled ({elapsed_ms}ms)", ctx.method());
                }
                _ => {}
            }
        })
    }
}
```

## Metrics

Count requests. A counter in `before` counts every call that reaches this
interceptor, whatever its outcome; to count successes and failures separately,
or to time calls, use
[`on_complete`](../interceptors.md#seeing-every-outcome-on_complete):

```rust
# use std::future::Future;
# use std::pin::Pin;
# use a2a_protocol_sdk::prelude::*;
# use a2a_protocol_sdk::server::CallContext;
# use a2a_protocol_sdk::server::ServerInterceptor;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

struct MetricsInterceptor {
    requests: Arc<AtomicU64>,
}

impl ServerInterceptor for MetricsInterceptor {
    fn before<'a>(
        &'a self,
        _ctx: &'a CallContext,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        // Increment counter on each request
        self.requests.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(()) })
    }

    fn after<'a>(
        &'a self,
        _ctx: &'a CallContext,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }
}
```

## Rate limiting

The built-in `RateLimitInterceptor` provides per-caller fixed-window rate limiting:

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
# let my_executor = MyAgent;
use a2a_protocol_sdk::server::{RateLimitInterceptor, RateLimitConfig};

let limiter = RateLimitInterceptor::new(
    RateLimitConfig::default()
        .with_requests_per_window(100)
        .with_window(std::time::Duration::from_secs(60)),
)?;

// Add to handler builder:
let handler = RequestHandlerBuilder::new(my_executor)
    .with_agent_card(card())
    .with_interceptor(limiter)
    .build()?;
# Ok(())
# }
```

Caller keys come from `CallContext::caller_identity()` when an authenticating
interceptor registered before the limiter set one. Otherwise they come from the
client address: the forwarded header entry that `trusted_proxy_hops` trusted
reverse proxies appended, or, when `trusted_proxy_hops` is 0 (the default), the
connection's peer address, an IPv6 address counting as its `/64`.

The forwarded header is client-controlled, so it is ignored unless you set
`with_trusted_proxy_hops(n)` to the number of trusted reverse proxies in front
of the server. Pair `with_trusted_proxy_hops` with
`with_trusted_proxies([TrustedProxy])` to restrict which peer IP/CIDR ranges
are trusted to supply forwarded headers (leaving `trusted_proxies` empty while
`trusted_proxy_hops > 0` logs a startup spoof-risk warning, because a direct
connection could otherwise forge the header). If your proxies write RFC 7239
`Forwarded` instead of `x-forwarded-for`, select it with
`with_forwarded_header(ForwardedHeader::Forwarded)`. Only a call with no
identity and no usable address (a forwarded chain shorter than
`trusted_proxy_hops`, or a transport that records no peer) shares the `anon`
bucket.

`JwtAuthInterceptor` sets `jwt:<issuer>:<sub>` and nothing for a token without
`sub`. `BearerTokenAuthInterceptor::new` and `ApiKeyAuthInterceptor::new` name
nobody, so their callers are limited by address; use
`BearerTokenAuthInterceptor::with_labelled_tokens([(token, "caller-a"), …])` or
`ApiKeyAuthInterceptor::with_labelled_keys(…)` for per-caller limits (the key
is then `id:bearer:caller-a` or `id:api-key:caller-a`). To enforce per-tenant
`TenantLimits::rate_limit_rps` alongside the per-caller limit in the same
window and bucket map, attach `RateLimitInterceptor::with_tenant_config`. The
bucket map is bounded by `max_buckets` (default 10,000); callers beyond it
share one overflow bucket rather than being refused, and `overflowed()` counts
its requests.

> **Note:** `CallContext` fields are read-only (accessed via methods like
> `ctx.method()`, `ctx.caller_identity()`, `ctx.tenant()`, `ctx.task_id()`,
> `ctx.protocol_version()`, `ctx.http_headers()`), with write-once exceptions:
> `set_caller_identity`, `set_auth_scheme`, and `set_actors`, which an
> authenticating interceptor sets and nothing can then overwrite. This prevents
> interceptors from mutating security-critical context mid-request.

### Shared counters and fail-closed mode

For limits shared across replicas, pass a `RateLimitCounter` to
`RateLimitInterceptor::with_shared_counter` (`PostgresRateLimitCounter` ships
under the `postgres` feature). Choose how the limiter behaves if that shared
counter errors with `RateLimitFailureMode`:

- **`RateLimitFailureMode::FallbackLocal` (default)** — degrades to
  process-local counting during a backend outage, preserving availability at
  the cost of per-replica rather than fleet-wide limits.
- **`RateLimitFailureMode::FailClosed`** — set via
  `RateLimitConfig::fail_closed()` or `.with_failure_mode(RateLimitFailureMode::FailClosed)`
  (on either `RateLimitConfig` or `RateLimitInterceptor`). Rejects traffic with
  a retryable `429` / `RESOURCE_EXHAUSTED` refusal whenever the shared counter
  errors, preventing a store outage from multiplying effective limits across
  replicas.

Inspect `limiter.shared_errors()` for the count of backend failures, and attach
a `Metrics` observer with `limiter.with_metrics(...)` to record
`on_persistence_error` (and `on_refusal` in fail-closed mode). For sliding
windows, implement a custom `ServerInterceptor` or enforce them at a reverse
proxy.

## Distributed quotas

Whereas `RateLimitCounter` bounds fixed-window request rate, `QuotaBackend` and
`QuotaGuard` enforce **lease-backed distributed quotas** — concurrent tasks per
tenant, fleet-wide model/tool slots, or budgeted token/cost reservations —
where units are reserved with a bounded TTL and released when work finishes.

Implement `QuotaBackend` (`acquire(scope, units, limit, ttl)` returning
`QuotaDecision::Granted { lease_id, remaining }` or
`QuotaDecision::Denied { retry_after }`, plus optional `release(scope, lease_id)`)
against your atomic store (Redis, PostgreSQL, DynamoDB, etcd), or use the
bundled atomic `InMemoryQuotaBackend` for single-process deployments and tests.

Unlike `RateLimitInterceptor`, `QuotaGuard` **fails closed by default**
(`RateLimitFailureMode::FailClosed`) so a quota-store outage cannot silently
multiply concurrency or cost budgets across replicas. Call
`.with_failure_mode(RateLimitFailureMode::FallbackLocal)` to fall back to a
process-local `InMemoryQuotaBackend` instead, `.with_metrics(...)` to emit
persistence and refusal metrics, and `backend_errors()` to inspect outage
counts:

```rust
# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
use std::sync::Arc;
use std::time::Duration;
use a2a_protocol_server::rate_limit::{
    InMemoryQuotaBackend, QuotaGuard, RateLimitFailureMode,
};

let backend = Arc::new(InMemoryQuotaBackend::new());
// Fails closed by default if the backend errors; switch to
// `RateLimitFailureMode::FallbackLocal` to degrade locally instead.
let guard = QuotaGuard::new(backend)
    .with_failure_mode(RateLimitFailureMode::FailClosed)
    .with_default_retry_after(Duration::from_secs(2));

let permit = guard
    .try_acquire("tenant:acme:concurrency", 1, 10, Duration::from_secs(60))
    .await?;
// ... run work while holding the permit ...
permit.release().await?;
# Ok(())
# }
```

Call `permit.release().await?` for deterministic cleanup when the work finishes
(dropping an unreleased `QuotaPermit` triggers best-effort release). Refusals
from `try_acquire` are marked with `refused_before_work` so callers know no
work started and can safely retry after `Retry-After`.
