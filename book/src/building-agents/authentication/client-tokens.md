<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Attaching tokens to a client

Send a credential with every call a client makes. `BearerAuthInterceptor` asks a `TokenProvider` for a token before each request; this page uses `StaticTokenProvider` for a token you already hold. To fetch tokens from an authorization server, see [OAuth 2.0 client credentials](./oauth-client-credentials.md).

## A token you already have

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

## Session credentials and API keys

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

## Refusing plaintext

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

## Checking the card's schemes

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

## Interactive flows

Authorization-code (browser redirect) and device-code grants are interactive
and out of scope for agent-to-agent auth. Implement the `TokenProvider` trait
with your own flow and pass it to `BearerAuthInterceptor`.
