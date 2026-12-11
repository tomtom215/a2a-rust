<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Interceptors, API keys and extensions

What the client adds to every request: hooks that run around each call, credentials, and the extensions it asks the agent to use. Authentication beyond a static token is covered from the agent's side in [Authentication](../../building-agents/authentication.md).

## Interceptors

Add request/response hooks:

```rust,no_run
# use a2a_protocol_sdk::client::ClientBuilder;
# let url = "https://agent.example.com";
use std::sync::Arc;
use a2a_protocol_client::{
    BearerAuthInterceptor, StaticTokenProvider, TracePropagationInterceptor,
};

let token = Arc::new(StaticTokenProvider::new("my-token"));
let client = ClientBuilder::new(url)
    .with_interceptor(BearerAuthInterceptor::new(token))
    .with_interceptor(TracePropagationInterceptor)
    .build()
    .unwrap();
# drop(client);
```

Your own hooks implement `CallInterceptor` and are added the same way. A hook
receives each call as a `ClientRequest`: `method`, `params`, `extra_headers` and
`query_params`, which the JSON-RPC and HTTP+JSON transports append to the
request URL; the gRPC and WebSocket transports refuse a call that carries query
parameters with `ClientError::InvalidAuthScheme`. Build requests with
`ClientRequest::new` (the struct is `#[non_exhaustive]`). Override `on_error`
to observe calls failed by the transport.

### Plaintext credential guard

By default, the client **fails closed** if any request carrying a credential
(`Authorization`, `Proxy-Authorization`, `Cookie`, or an API-key header or query
parameter) targets a non-loopback `http://` or `ws://` endpoint, returning
`ClientError::InsecureTransport` before sending anything on the wire (spec
§13.4). Loopback hosts (`localhost`, `127.0.0.0/8`, `::1`) are always allowed.

If you run inside a trusted private network or service mesh where TLS
terminates outside the client, opt in explicitly with
`ClientBuilder::allow_plaintext_credentials()`, which logs a warning once per
client instead of refusing the call.

### Trace propagation

There are two complementary ways outbound calls carry W3C Trace Context
(`traceparent` / `tracestate`):

- **Automatic OpenTelemetry propagation (`with_trace_propagation(true)`, on by
  default with the `otel` feature):** when a `tracing-opentelemetry` layer is
  installed, each call opens an `a2a.rpc.client` `CallSpan` and automatically
  injects that span's `traceparent` (and `tracestate`) so the callee appears as
  a child of the outbound call. This works across JSON-RPC, HTTP+JSON, gRPC,
  **and** WebSocket (where per-request `traceparent` and `tracestate` travel
  in-band inside each JSON-RPC frame's `params._meta` object rather than being
  pinned to the upgrade handshake). Set `with_trace_propagation(false)` when
  calling external agents that should not see your trace IDs.
- **Explicit ambient propagation (`TracePropagationInterceptor` +
  `CurrentTrace`):** forwards an ambient `TraceContext` without requiring an
  OpenTelemetry tracing layer. Enter a scope with `CurrentTrace::scope(trace,
  fut)` (for example, forwarding `ctx.trace_context()` inside an executor), or
  start a new sampled root trace with `CurrentTrace::start_root()` at the first
  hop:

```rust,no_run
# use a2a_protocol_client::{A2aClient, ClientResult, CurrentTrace};
# use a2a_protocol_types::{MessageSendParams, SendMessageResponse};
# async fn forward(client: &A2aClient, params: MessageSendParams) -> ClientResult<SendMessageResponse> {
let root = CurrentTrace::start_root();
CurrentTrace::scope(root, client.send_message(params)).await
# }
```

`CurrentTrace` uses a Tokio task-local: a bare `tokio::spawn` does not inherit
it, so re-enter `CurrentTrace::scope` inside spawned tasks.

### Version query parameter for header-stripping proxies

HTTP transports always send the `A2A-Version` header. If an intermediary proxy
or gateway strips unknown custom headers, add `VersionQueryInterceptor`
(`a2a_protocol_client::version_query::VersionQueryInterceptor`) to also attach
`A2A-Version=1.0` as a query parameter on JSON-RPC and HTTP+JSON requests (spec
§3.6.1):

```rust,no_run
# use a2a_protocol_sdk::client::ClientBuilder;
use a2a_protocol_client::version_query::VersionQueryInterceptor;

let client = ClientBuilder::new("https://agent.example.com")
    .with_interceptor(VersionQueryInterceptor::new())
    .build()
    .unwrap();
# drop(client);
```

## API keys

An agent whose card declares an `APIKeySecurityScheme` (spec §4.5.2) reads
its key from the header, cookie or query parameter the scheme names, so
`AuthInterceptor::api_key` sends it there; `AuthInterceptor::with_scheme(..,
"api-key")` writes `Authorization`, which such an agent never reads:

```rust,no_run
# use a2a_protocol_sdk::client::ClientBuilder;
# let url = "https://agent.example.com";
use std::sync::Arc;
use a2a_protocol_client::auth::{
    AuthInterceptor, CredentialsStore, InMemoryCredentialsStore, SessionId,
};
use a2a_protocol_types::security::{ApiKeyLocation, ApiKeySecurityScheme};

// As the agent's card declares it in `securitySchemes`.
let scheme = ApiKeySecurityScheme::new(ApiKeyLocation::Header, "X-API-Key");
let store = Arc::new(InMemoryCredentialsStore::new());
let session = SessionId::new("me");
store.set(session.clone(), "api-key", "my-key".into());
let client = ClientBuilder::new(url)
    .with_interceptor(AuthInterceptor::api_key(store, session, "api-key", &scheme).unwrap())
    .build()
    .unwrap();
# drop(client);
```

`InMemoryCredentialsStore` wraps every stored credential string in
`zeroize::Zeroizing`, scrubbing secret bytes from memory whenever a credential
is overwritten, removed, or dropped, and prunes empty session entries on
removal.

A scheme that places the key in the query string is sent as a query parameter
by the JSON-RPC and HTTP+JSON transports. The gRPC and WebSocket transports
have no query string and refuse such a call with
`ClientError::InvalidAuthScheme`. A URL can reach server and proxy access
logs, so prefer the header when the agent offers both. `api_key` itself
returns `InvalidAuthScheme` only for a name that is not an HTTP token.

## Extensions

Ask the agent to use extensions (spec §3.2.6, `A2A-Extensions`):

```rust,no_run
# use a2a_protocol_sdk::client::ClientBuilder;
# let url = "https://agent.example.com";
let client = ClientBuilder::new(url)
    .with_extensions([
        "https://example.com/extensions/geolocation/v1",
        "https://standards.org/extensions/citations/v1",
    ])
    .build()
    .unwrap();
# drop(client);
```

Every request carries the URIs in one comma-separated `A2A-Extensions` header
(gRPC metadata on gRPC). An agent uses those it supports; one that declares an
extension `required` refuses a request that does not ask for it with
`ExtensionSupportRequired` (§3.3.4). A client built with `connect` or
`from_card` checks this itself: if the card marks an extension `required` that
`with_extensions` does not list, `build()` fails with a `ClientError::Protocol`
whose code is `ExtensionSupportRequired` and whose message names the extension,
instead of having every call refused. Ask for the extension with
`with_extensions`, or call `skip_required_extension_check()` when an
interceptor of yours sends the `A2A-Extensions` header. A client built with
`new(url)` has no card and is not checked. An interceptor that sets the header
itself decides for that request. A `WebSocketTransport` (`websocket` feature)
sends headers only with its upgrade, so give it the URIs with
`WebSocketTransportConfig::with_extensions`; another set needs another
connection. The build refuses a URI that is empty or holds a comma, whitespace
or anything but visible ASCII.
