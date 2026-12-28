<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Client authentication (Tokens, OAuth 2.0 & token exchange)

Attaching bearer credentials, OAuth 2.0 client-credentials flows, and RFC 8693 token exchange on outbound client requests.

## Attaching tokens to a client

Send a credential with every call a client makes. `BearerAuthInterceptor` asks a `TokenProvider` for a token before each request; this page uses `StaticTokenProvider` for a token you already hold. To fetch tokens from an authorization server, see [OAuth 2.0 client credentials](#oauth-20-client-credentials).

### A token you already have

Prefer `ClientBuilder::connect(url).await?` when pointing at an agent URL: it
discovers the agent's card and calls `from_card` automatically, activating
binding selection, capability checks, security-scheme preflight, and
idempotency-key support. Attach `BearerAuthInterceptor` with a
`StaticTokenProvider`:

```rust,no_run
# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
use std::sync::Arc;
use a2a_protocol_client::{BearerAuthInterceptor, ClientBuilder, StaticTokenProvider};

let provider = Arc::new(StaticTokenProvider::new("my-long-lived-token"));
let client = ClientBuilder::connect("https://agent.example.com")
    .await?
    .with_interceptor(BearerAuthInterceptor::new(provider))
    .build()?;
# let _ = client;
# Ok(())
# }
```

If you already know the exact binding URL and do not want card discovery, start
with `ClientBuilder::new("https://agent.example.com")` instead.

`BearerAuthInterceptor` asks its provider for a token before **every** request,
so a provider that refreshes keeps a long-lived client authenticated across
token rotations. When the agent answers `401` (surfaced as
`ClientError::UnexpectedStatus { status: 401 }` on every binding: over
JSON-RPC, REST and gRPC, for a WebSocket handshake refused with `401`, and
for a refusal inside an open WebSocket connection, whose `-32600` body
carries an `UNAUTHENTICATED` detail), the interceptor calls
`TokenProvider::invalidate` with the token it sent. The call that got the `401`
still fails, but the next one fetches a new token instead of resending the
refused one until it expires. A custom `TokenProvider` gets this only if it
overrides `invalidate`; the default does nothing.
Over WebSocket the credential is the one sent with the upgrade, so a new
token reaches the agent only on a new connection
([WebSocket binding §6](../../bindings/websocket.md#6-authentication-126)).

### Session credentials and API keys

When a process manages credentials across multiple sessions or authenticates
with an API key (`APIKeySecurityScheme` in a header, cookie, or query
parameter), pair `AuthInterceptor` with a `CredentialsStore` such as
`InMemoryCredentialsStore`:

```rust
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use std::sync::Arc;
use a2a_protocol_client::auth::{
    AuthInterceptor, CredentialsStore, InMemoryCredentialsStore, SessionId,
};
use a2a_protocol_client::ClientBuilder;
use a2a_protocol_types::security::{ApiKeyLocation, ApiKeySecurityScheme};

let store = Arc::new(InMemoryCredentialsStore::new());
let session = SessionId::new("billing-worker");
store.set(session.clone(), "api-key", "sk-example".into());

let scheme = ApiKeySecurityScheme::new(ApiKeyLocation::Header, "X-API-Key");
let auth = AuthInterceptor::api_key(store, session, "api-key", &scheme)?;

let client = ClientBuilder::new("https://agent.example.com")
    .with_interceptor(auth)
    .build()?;
# let _ = client;
# Ok(())
# }
```

Use `AuthInterceptor::new(store, session)` for `Authorization: Bearer …` (or
`with_scheme` for `Basic` / custom `Authorization` schemes), and
`AuthInterceptor::api_key` to place the key in the header, cookie, or query
parameter the agent's card declares (prefer headers over query parameters so
keys do not appear in access logs; gRPC and WebSocket refuse query-parameter
keys with `ClientError::InvalidAuthScheme`). `InMemoryCredentialsStore` wraps
stored credentials in `Zeroizing<String>` so secret bytes are scrubbed from
memory when overwritten, removed, or dropped, prunes empty sessions on
`remove`, redacts values from `Debug`, and recovers from lock poisoning so an
unrelated thread panic never aborts credential lookups.

### Refusing plaintext

Spec §13.4 says credentials SHOULD travel only over encrypted connections. By
default, `A2aClient` **fails closed** on non-loopback `http://` or `ws://`
endpoints: any call carrying a credential — an `Authorization`,
`Proxy-Authorization`, or `Cookie` header, or the header or query parameter an
`AuthInterceptor::api_key` writes — is refused before anything is sent with
`ClientError::InsecureTransport`, naming the header or parameter and the
endpoint's origin.

`ClientBuilder::require_https_credentials()` explicitly asserts this fail-closed
default. In a trusted private network or local lab where TLS terminates outside
the client, opt in with `ClientBuilder::allow_plaintext_credentials()` to
downgrade the check to a one-time warning per client instead of refusing the
call. `http://localhost`, `127.0.0.0/8`, and `[::1]` are allowed either way.

### Checking the card's schemes

Spec §3.1.11 says the client MUST authenticate with one
of the schemes the agent card declares. A client built with
`ClientBuilder::connect` or `ClientBuilder::from_card` checks each call, after its interceptors run, that
it meets at least one of the card's `securityRequirements`: `Authorization`
with the declared HTTP scheme (compared without case; `Bearer` for OAuth 2.0
and OpenID Connect), or the header, query parameter or cookie an API-key
scheme names, whichever interceptor wrote it. A mutual-TLS scheme counts as
met, since the certificate is not in the request. By default a mismatch is
sent and logged once per client;
`.with_credential_preflight(CredentialPreflight::Refuse)` refuses it before
sending, with `ClientError::InvalidAuthScheme` naming the card's schemes and
the request's header, cookie and parameter names, never their values, and
`CredentialPreflight::Off` turns the check off. A client built for a bare
endpoint has no card and checks nothing.

### Interactive flows

Authorization-code (browser redirect) and device-code grants are interactive
and out of scope for agent-to-agent auth. Implement the `TokenProvider` trait
with your own flow and pass it to `BearerAuthInterceptor`.

## OAuth 2.0 client credentials

Fetch tokens from an authorization server with the RFC 6749 §4.4 grant and attach them to every call, refreshed before they expire.

### Fetching and attaching tokens

`OAuth2ClientCredentials` runs the RFC 6749 §4.4 grant, caches the token,
refreshes it shortly before expiry, and collapses concurrent refreshes into a
single request:

```rust
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use std::sync::Arc;
use a2a_protocol_client::{BearerAuthInterceptor, ClientBuilder, OAuth2ClientCredentials};

let provider = Arc::new(
    OAuth2ClientCredentials::new(
        "https://auth.example.com/oauth/token",
        "my-client-id",
        "my-client-secret",
    )
    .with_scopes(["tasks:read", "tasks:write"]),
);

let client = ClientBuilder::new("https://agent.example.com")
    .with_interceptor(BearerAuthInterceptor::new(provider))
    .build()?;
# Ok(())
# }
```

When pointing at an agent URL whose card you have not fetched yet, prefer
`ClientBuilder::connect("https://agent.example.com").await?` over `new` so card
discovery enables binding selection, capability checks, security preflight, and
idempotency support automatically.

### From the agent card

An agent that advertises an OAuth2 client-credentials
scheme carries its token endpoint. **The card is the agent's own word, and the
client secret goes to whatever host its `tokenUrl` names.** A card fetched over
a network you do not control, or from an agent you do not fully trust, can name
an endpoint of its choosing and receive `client-id:client-secret` on the first
token request. Name the host your identity provider runs on:

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
# fn f(card: AgentCard) -> Result<(), Box<dyn std::error::Error>> {
let provider = OAuth2ClientCredentials::from_agent_card_trusting(
    &card, "my-oauth-scheme", "client-id", "client-secret",
    &["login.example.com"],
)?;
# Ok(())
# }
```

The host must match exactly (case, a trailing dot, the port and the path do not
matter): `login.example.com` does not admit `login.example.com.evil.example`,
`evil-login.example.com` or `https://login.example.com@evil.example/`, and an
empty list refuses every card. `from_agent_card` is the same without the list,
for a card you have verified yourself (a signed card read with
`ClientBuilder::from_signed_card`, for example):

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
# fn f(card: AgentCard) -> Result<(), Box<dyn std::error::Error>> {
let provider = OAuth2ClientCredentials::from_agent_card(
    &card, "my-oauth-scheme", "client-id", "client-secret",
)?;
# Ok(())
# }
```

### From an OIDC issuer

`OAuth2ClientCredentials::from_oidc_issuer` discovers the `token_endpoint`:

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
let provider = OAuth2ClientCredentials::from_oidc_issuer(
    "https://login.example.com", "client-id", "client-secret",
).await?;
# Ok(())
# }
```

### An identity provider behind a private CA, or one that wants a certificate

The token request trusts Mozilla's roots and the certificates `SSL_CERT_FILE`
and `SSL_CERT_DIR` name, and presents no client certificate. For a private CA
set in code, or an identity provider that requires mutual TLS (a service mesh,
SPIFFE), give the provider a TLS configuration: `with_tls_config` on
`OAuth2ClientCredentials` and on `TokenExchange`, and
`discover_token_endpoint_with_tls_config` for the discovery request. A
configuration you give is exact, and `tls::tls_config_from_pem` builds one
from PEM that keeps the default roots, adds yours, and presents your
certificate and key:

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
# use a2a_protocol_client::tls;
# async fn f(ca: Vec<u8>, cert: Vec<u8>, key: Vec<u8>) -> Result<(), Box<dyn std::error::Error>> {
let tls = tls::tls_config_from_pem(Some(&ca), Some((&cert, &key)))?;
let provider = OAuth2ClientCredentials::new(
    "https://idp.internal/oauth/token", "client-id", "client-secret",
)
.with_tls_config(tls);
# Ok(())
# }
```

### Plaintext endpoints are refused

The token request carries the client secret. A token endpoint, a `tokenUrl`
from an agent card, or an issuer for discovery that is `http://` to a host
other than loopback is refused with `ClientError::InvalidEndpoint` before any
connection is made; the error names the origin and not the path or query.
For an endpoint on a network you trust end to end, build the provider with
`OAuth2ClientCredentials::new` and call `allow_insecure_token_endpoint()`
(`TokenExchange` has the same method). Discovery has no such switch: take
the `token_endpoint` from the issuer's document yourself and pass it to
`new`. Discovery also requires the document's `issuer` to equal the issuer
you asked about (a trailing slash does not matter) and refuses a document
that names none, so a document served for another issuer is not believed.

### When the token endpoint fails

When the token endpoint fails, every caller waiting on that refresh gets the
same error from the one request: a dead endpoint costs them one
`with_request_timeout` together, not one each in turn. The failure is then
remembered for `with_failure_backoff` (default 1 s; `Duration::ZERO` turns it
off), so a tight loop makes at most one attempt per backoff. A caller cancelled
mid-refresh does not strand the others; the next one starts a new attempt.

### The client secret

The client secret is never logged, never echoed in an error, and redacted from
`Debug`. `Basic` client authentication is the default; switch to form-body
credentials with `.with_auth_style(TokenEndpointAuthStyle::Post)`.

## Token exchange

An agent serving Alice that delegates to another agent should send neither
its own credential (it names only the agent) nor Alice's (the next agent
was never meant to accept it). It exchanges the token it was called with at
the identity provider for one issued for the next agent: `sub` is still
Alice, and `act` names the agent acting for her
([ADR 0021](../../reference/adrs.md)).

```rust,no_run
use a2a_protocol_client::token_provider::{ExchangeRequest, TokenExchange};
# async fn run(alices_token: String) -> Result<(), Box<dyn std::error::Error>> {
let idp = TokenExchange::new("https://idp.example/oauth/token", "planner-agent", "secret");
let delegated = idp
    .exchange(
        &ExchangeRequest::new(alices_token)
            .with_audience("https://worker.example")
            .with_scopes(["tasks:read"]),
    )
    .await?;
# let _ = delegated;
# Ok(())
# }
```

Send the call with `delegated.access_token`. The exchanged token belongs to
one principal, so give it to that call alone, for example on a client
built with `StaticTokenProvider`, not to a client every principal shares.
On the receiving agent, `JwtAuthInterceptor` makes Alice the caller
identity and lists the acting agents in `CallContext::actors`, nearest
first. With `audit`, every call record names both. The identity provider
decides what may be delegated, to whom, and with which scopes.

The request carries the user's token and the agent's secret, so
`TokenExchange` refuses an `http://` endpoint on another machine before
connecting, as `OAuth2ClientCredentials` does
([why, and the opt-out](#plaintext-endpoints-are-refused)).

For cancelling and supervising the child task the delegated call starts, see
[Delegating to Another Agent](../../client/delegation.md).
