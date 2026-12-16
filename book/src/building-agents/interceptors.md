# Interceptors & Middleware

Interceptors let you hook into the request/response pipeline on both the client and server side — for authentication, logging, metrics, rate limiting, or any cross-cutting concern.

## Which page do I need

| You want to… | Page |
|---|---|
| Write a server interceptor, register it, see every outcome, or authenticate callers | [Server interceptors](#server-interceptors) |
| Add headers to, or observe, the calls an `A2aClient` makes | [Client interceptors](#client-interceptors) |
| Log, count or rate-limit calls | [Interceptor patterns](./interceptors/patterns.md) |
| Use the bundled API-key, bearer-token or JWT interceptors | [Authentication](./authentication.md) |

## Interceptor chain

Both client and server support ordered interceptor chains. The chain is built incrementally:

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
# fn main() {
# let builder = RequestHandlerBuilder::new(MyAgent).with_agent_card(card());
# let first = BearerTokenAuthInterceptor::new(["t"]);
# let second = ApiKeyAuthInterceptor::new(["k"]);
# let third = RateLimitInterceptor::new(RateLimitConfig::default()).unwrap();
// Each .with_interceptor() call appends to the chain
let builder = builder
    .with_interceptor(first)    // Runs first on request, last on response
    .with_interceptor(second)   // Runs second on request, second-to-last on response
    .with_interceptor(third);   // Runs third on request, first on response
# }
```

On the server, the `before` hooks run in the order the interceptors were
added, and the first that returns an error refuses the call. The `after` hooks
run in reverse order, and only when the call succeeded. Then `on_complete`
runs, also in reverse, on every interceptor whose `before` ran, however the
call ended:

<figure class="diagram">
<a href="../images/diagrams/ba-interceptor-chain.light.svg"><img class="diagram-light" src="../images/diagrams/ba-interceptor-chain.light.svg" alt="Before hooks run Auth, Logging, RateLimit in that order; the handler runs the call; after hooks run RateLimit, Logging, Auth; then on_complete runs RateLimit, Logging, Auth."></a>
<a href="../images/diagrams/ba-interceptor-chain.dark.svg"><img class="diagram-dark" src="../images/diagrams/ba-interceptor-chain.dark.svg" alt=""></a>
<figcaption>Three server interceptors around one call, in the order they were added.</figcaption>
</figure>

Where the chain sits in the life of a request is on
[Request Handler & Builder](./handler.md#what-happens-to-a-request).

## Server interceptors

A server interceptor runs around every call the handler answers: `before` can
refuse it, `after` sees a success, and `on_complete` sees every outcome. This
page shows the trait, how to register an interceptor, and how to write one
that authenticates.

### The trait

Server interceptors run before and after the handler processes a request:

```rust
# use std::future::Future;
# use std::pin::Pin;
# use a2a_protocol_sdk::prelude::*;
# use a2a_protocol_sdk::server::CallContext;
use a2a_protocol_sdk::server::ServerInterceptor;

struct LoggingInterceptor;

impl ServerInterceptor for LoggingInterceptor {
    fn before<'a>(
        &'a self,
        ctx: &'a CallContext,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            println!("Request: {}", ctx.method());
            Ok(())
        })
    }

    fn after<'a>(
        &'a self,
        ctx: &'a CallContext,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            println!("Answered: {}", ctx.method());
            Ok(())
        })
    }
}
```

Key read-only accessors on `CallContext` include `method()`, `caller_identity()`,
`tenant()`, `task_id()`, `protocol_version()` (returning the strictly parsed
`ProtocolVersion`, `V1_0` or `V1_1`, negotiated for the call), `http_headers()`,
`peer_addr()`, and `received_at()`.

### Adding interceptors

```rust
# fn card() -> a2a_protocol_types::agent_card::AgentCard {
#     use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
#     AgentCard::new("my-agent", "1.0.0", AgentInterface::jsonrpc("http://localhost:3000"))
#         .with_description("An example agent")
#         .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]))
#         .with_capabilities(AgentCapabilities::none().with_streaming(true))
#         .with_security_schemes(std::collections::HashMap::from([(
#             "bearer".to_owned(),
#             a2a_protocol_types::security::SecurityScheme::Http(
#                 a2a_protocol_types::security::HttpAuthSecurityScheme::new("Bearer"),
#             ),
#         )]))
# }
# use std::future::Future;
# use std::pin::Pin;
# use a2a_protocol_sdk::prelude::*;
# use a2a_protocol_sdk::server::CallContext;
# use a2a_protocol_sdk::server::ServerInterceptor;
# struct MyAgent;
# agent_executor!(MyAgent, |_ctx, _queue| async { Ok(()) });
# struct LoggingInterceptor;
# impl ServerInterceptor for LoggingInterceptor {
#     fn before<'a>(&'a self, _: &'a CallContext) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> { Box::pin(async { Ok(()) }) }
#     fn after<'a>(&'a self, _: &'a CallContext) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> { Box::pin(async { Ok(()) }) }
# }
# fn main() -> Result<(), Box<dyn std::error::Error>> {
# let my_executor = MyAgent;
let handler = RequestHandlerBuilder::new(my_executor)
    .with_agent_card(card())
    .with_interceptor(BearerTokenAuthInterceptor::new(["s3cret-token"]))
    .with_interceptor(LoggingInterceptor)
    .with_interceptor(RateLimitInterceptor::new(RateLimitConfig::default())?)
    .build()?;
# Ok(())
# }
```

An authenticating interceptor needs a scheme declared in the public agent card
(spec §13.3), or `build()` refuses it. For the bundled bearer interceptor that
is an HTTP `Bearer` scheme, set with `.with_security_schemes(...)` on the card
passed to `with_agent_card`. See
[The card and the interceptors must agree](./authentication.md#the-card-and-the-interceptors-must-agree).


The order the chain runs them in is on the
[chapter's landing page](./interceptors.md#interceptor-chain).

### Seeing every outcome: `on_complete`

`after` runs only when the call succeeds, and an error it returns replaces
the response. For work that must happen however the call ends — releasing
what `before` acquired, closing an audit record, counting failures by
caller — override `on_complete`. It is called once per call, in reverse
order, on every interceptor whose `before` ran, with how the call ended:

```rust
# use std::future::Future;
# use std::pin::Pin;
# use a2a_protocol_sdk::prelude::*;
use a2a_protocol_sdk::server::{CallContext, CallOutcome, ServerInterceptor};

struct AuditInterceptor;

impl ServerInterceptor for AuditInterceptor {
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
            match outcome {
                CallOutcome::Succeeded => println!("{}: ok", ctx.method()),
                CallOutcome::Failed(e) => println!("{}: {}", ctx.method(), e.metric_label()),
                CallOutcome::Cancelled => println!("{}: client went away", ctx.method()),
                _ => {}
            }
        })
    }
}
```

`Failed` carries the error the caller is sent, whether a `before` hook, the
handler or an `after` hook produced it. `Cancelled` means the call's future
was dropped unanswered — the client disconnected, or a timeout above the
handler gave up — and the hook then runs in a task of its own. It returns
nothing, so it cannot change the response. For `SendStreamingMessage` and
`SubscribeToTask` the call ends when the stream is established, not when it
closes. The trait method's documentation states the full contract.

### Example: authentication

For a fixed set of API keys or bearer tokens, use the built-in
`ApiKeyAuthInterceptor` or `BearerTokenAuthInterceptor`: they compare
credentials in constant time, which a `HashSet` lookup does not. A custom
interceptor is for credentials you verify some other way — a session service,
say. It rejects in `before`, records who the caller is, and says that it
authenticates:

```rust
# use std::future::Future;
# use std::pin::Pin;
# use a2a_protocol_sdk::prelude::*;
# use a2a_protocol_sdk::server::CallContext;
# use a2a_protocol_sdk::server::ServerInterceptor;
# fn verify_session(_token: &str) -> Option<String> { None }
/// Accepts a request whose bearer token `verify_session` maps to a caller.
struct SessionAuthInterceptor;

impl ServerInterceptor for SessionAuthInterceptor {
    fn before<'a>(
        &'a self,
        ctx: &'a CallContext,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            let caller = ctx
                .http_headers()
                .get("authorization")
                .and_then(|h| h.strip_prefix("Bearer "))
                .and_then(verify_session)
                .ok_or_else(|| {
                    // 401 + WWW-Authenticate on HTTP, UNAUTHENTICATED on gRPC (ADR 0014).
                    A2aError::unauthenticated("authentication required", "Bearer realm=\"a2a\"")
                })?;
            // Rate limiting and executors (`ctx.caller_identity()`) key on this.
            ctx.set_caller_identity(caller);
            ctx.set_auth_scheme("session");
            Ok(())
        })
    }

    fn after<'a>(
        &'a self,
        _ctx: &'a CallContext,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move { Ok(()) })
    }

    // Marks this interceptor as an authenticator. That lets the extended
    // agent card be served (spec §13.3), requires the public card to declare
    // a scheme it checks (override `checks_scheme` to say which), and makes
    // the handler give each caller named by `set_caller_identity` its own
    // task partition.
    fn authenticates(&self) -> bool {
        true
    }
}
```

Refuse an authenticated caller who lacks permission with
`A2aError::permission_denied(message)` (`403` / `PERMISSION_DENIED`). Any other
error keeps its usual status, so a client never learns to refresh its token.
When `before` refuses a call for a non-auth reason — such as rejecting a
`CancelTask` before the handler touches the task or fires its cancellation
token — wrap the error with
`a2a_protocol_extensions::acceptance::refused_before_work(...)` so callers can
distinguish a pre-work refusal from a failure after acceptance.


## Client interceptors

A client interceptor runs around every call an `A2aClient` makes: `before` can
add headers or query parameters, `after` sees a success, and `on_error` sees a
failure. This page shows the trait and how to register one.

### The trait

Client interceptors modify outgoing requests and incoming responses:

```rust
# use std::future::Future;
# use a2a_protocol_sdk::client::{ClientRequest, ClientResponse, ClientResult};
use a2a_protocol_sdk::client::CallInterceptor;

struct RequestIdInterceptor;

impl CallInterceptor for RequestIdInterceptor {
    fn before<'a>(
        &'a self,
        req: &'a mut ClientRequest,
    ) -> impl Future<Output = ClientResult<()>> + Send + 'a {
        async move {
            // Add X-Request-Id header to outgoing requests
            req.extra_headers
                .insert("x-request-id".into(), uuid::Uuid::new_v4().to_string());
            Ok(())
        }
    }

    fn after<'a>(
        &'a self,
        resp: &'a ClientResponse,
    ) -> impl Future<Output = ClientResult<()>> + Send + 'a {
        async move {
            // Log the method that completed
            println!("{} completed", resp.method);
            Ok(())
        }
    }
}
```

`before` can also add to `req.query_params`, which the JSON-RPC and HTTP+JSON
transports append to the request URL; the gRPC and WebSocket transports refuse
a call that carries any, rather than send it without them.

`after` runs only when the call succeeds. To see failures, override
`on_error`, which has a no-op default: it gets the request as `before` left
it (its params have gone to the transport, so they read as `null`) and the
`ClientError`, runs in reverse registration order, and cannot change the
error the caller receives. `BearerAuthInterceptor` uses it to drop a token
the agent answered with `401`, so the next call fetches a new one.

### Adding client interceptors

Retries are a policy on the builder, not an interceptor:

```rust
# use std::future::Future;
# use a2a_protocol_sdk::client::{CallInterceptor, ClientRequest, ClientResponse, ClientResult};
# struct RequestIdInterceptor;
# impl CallInterceptor for RequestIdInterceptor {
#     fn before<'a>(&'a self, _: &'a mut ClientRequest) -> impl Future<Output = ClientResult<()>> + Send + 'a { async { Ok(()) } }
#     fn after<'a>(&'a self, _: &'a ClientResponse) -> impl Future<Output = ClientResult<()>> + Send + 'a { async { Ok(()) } }
# }
use a2a_protocol_sdk::client::{ClientBuilder, RetryPolicy};

let client = ClientBuilder::new("https://agent.example.com")
    .with_interceptor(RequestIdInterceptor)
    .with_retry_policy(RetryPolicy::default().with_max_retries(3))
    .build()
    .unwrap();
```

When pointing at an agent URL, prefer
`ClientBuilder::connect("https://agent.example.com").await?` over `new`: it
discovers the agent card automatically and enables binding selection,
capability checks, security-scheme preflight, and idempotency-key support.
Always use `https://` for non-loopback endpoints — `A2aClient` fails closed on
credentials sent over non-loopback `http://` or `ws://` with
`ClientError::InsecureTransport` unless explicitly opted out (see
[Refusing plaintext](./authentication/client.md#refusing-plaintext)).

## Next steps

- **[Interceptor Patterns](./interceptors/patterns.md)** — Logging, metrics, and rate limiting
- **[Task & Config Stores](./stores.md)** — Pluggable storage backends
- **[Production Hardening](../deployment/production.md)** — Security and reliability
