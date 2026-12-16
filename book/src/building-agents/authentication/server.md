<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Server authentication (API keys, JWT & mTLS)

Inbound authentication interceptors for API keys, bearer tokens, JWT/OIDC validation, and mutual TLS.

## API keys and bearer tokens

Guard an agent with a fixed set of shared secrets: API keys in a header, or static bearer tokens. This page covers the card declaration, naming each caller, how identity partitions tasks, and rotating credentials without a restart. For tokens an identity provider issues, see [JWT and OIDC](#jwt-and-oidc).

### Guarding an agent

For a fixed set of accepted credentials, `ApiKeyAuthInterceptor` and
`BearerTokenAuthInterceptor` compare in constant time and need no feature flag:

```rust
# fn card() -> a2a_protocol_types::agent_card::AgentCard {
#     use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
#     AgentCard::new("my-agent", "1.0.0", AgentInterface::jsonrpc("http://localhost:3000"))
#         .with_description("An example agent")
#         .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]))
#         .with_capabilities(AgentCapabilities::none().with_streaming(true))
# }
# use a2a_protocol_sdk::prelude::agent_executor;
# struct MyAgent;
# agent_executor!(MyAgent, |_ctx, _queue| async { Ok(()) });
# fn main() -> Result<(), Box<dyn std::error::Error>> {
# let my_executor = MyAgent;
use a2a_protocol_server::{BearerTokenAuthInterceptor, RequestHandlerBuilder};
use a2a_protocol_types::security::{
    HttpAuthSecurityScheme, SecurityRequirement, SecurityScheme, StringList,
};
use std::collections::HashMap;

// Spec §13.3: the public card declares the scheme the interceptor checks.
let card = card()
    .with_security_schemes(HashMap::from([(
        "bearer".to_owned(),
        SecurityScheme::Http(HttpAuthSecurityScheme::new("Bearer".to_owned())),
    )]))
    .with_security_requirements(vec![SecurityRequirement::new(HashMap::from([("bearer".to_owned(), StringList::new(vec![]))]))]);

let handler = RequestHandlerBuilder::new(my_executor)
    .with_agent_card(card)
    .with_interceptor(BearerTokenAuthInterceptor::new([
        "service-token-1",
        "service-token-2",
    ]))
    .build()?;
# Ok(())
# }
```

`ApiKeyAuthInterceptor::new([...])` reads `x-api-key` by default; change the
header with `.with_header("X-Company-Key")`.

### Naming the caller

`new` authenticates without naming the caller, so the rate limiter keys
every valid caller by its address (or, behind trusted proxies, the forwarded
client address), not by who it is. To give each credential an identity
(`CallContext::caller_identity`), build the interceptor with
`BearerTokenAuthInterceptor::with_labelled_tokens([(token, "caller-a"), …])` or
`ApiKeyAuthInterceptor::with_labelled_keys(…)`; the label, not the secret, is
what reaches rate limiting, logs and metrics. The identity is the scheme and
the label, `bearer:caller-a` or `api-key:caller-a`, and a JWT's is
`jwt:<issuer>:<sub>` with the issuer percent-encoded (`%` as `%25`, `:` as
`%3A`; a token with no `iss` has an empty issuer), so a token from
`https://idp.example` for `alice` is `jwt:https%3A//idp.example:alice`. Build
every one with `a2a_protocol_server::auth::caller_id` (`bearer`, `api_key`,
`jwt`, `mtls`) rather than by hand, for an approver allowlist or anything else
that compares against one. A bare name such as `alice` in an approver
allowlist matches nobody.

### Each caller gets its own tasks

An identity also scopes tasks (spec §13.1): with an authenticating
interceptor, each identified caller gets a partition of its own, and another
caller's task is `TaskNotFound`. An unlabelled bearer token or API key is the
exception: it authenticates but names nobody, so it keeps the tenant's shared
records. A JWT without a `sub` claim does not: it is refused with
`PermissionDenied` (`403`), because the tenant's shared records are never
handed to an anonymous token. Make the issuer put a `sub` in the token, or
call `share_tasks_across_callers()`.

Isolation needs a task store and a push-config store that partition by
tenant. Left unset they default to the tenant-aware in-memory stores, whose
capacity (`with_task_store_config`, 10,000 tasks by default) then applies per
caller. A store you supply must be a `TenantAware…` store (or a custom one
whose `isolates_tenants()` is `true`); otherwise `build()` refuses it. To let
identified callers share, call
`RequestHandlerBuilder::share_tasks_across_callers()`, which keeps one set of
records per tenant; see
[Multi-tenancy](../../deployment/multi-tenancy.md#callers-within-one-tenant).

### Rotating and revoking

Spec §13.4 says credentials SHOULD be rotated periodically, and agents SHOULD
have a way to revoke them. Both interceptors
hand out a `CredentialSet` from `credentials()`, a handle you keep after
giving the interceptor to the builder. What you add or revoke applies from the
next request on, without a restart:

```rust
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use a2a_protocol_server::BearerTokenAuthInterceptor;

let auth = BearerTokenAuthInterceptor::with_labelled_tokens([("token-2026-09", "billing")]);
let tokens = auth.credentials(); // keep this; pass `auth` to `with_interceptor`

// Rotation: accept the new token, move the caller over, retire the old one.
tokens.add_labelled("token-2026-10", "billing");
assert!(tokens.revoke("token-2026-09"));
// Revocation of a leaked token is the same call; its next request gets 401.
# Ok(())
# }
```


A JWT is revoked differently, by its expiry or its signing key; see
[Revoking a token](#revoking-a-token).

## JWT and OIDC

Accept tokens an identity provider signs (HS256, RS256 or ES256) with `JwtAuthInterceptor`. The caller's identity comes from the token's issuer and subject (`jwt:<issuer>:<sub>`; see [Naming the caller](#naming-the-caller)). To require a scope on every call, see [Authorization](./authorization.md); the algorithm and secret-length rules are under [Security properties](../authentication.md#security-properties).

### What is checked

Enable the `auth-jwt` feature. `JwtAuthInterceptor` verifies the token's
signature, then its claims: `exp` must be present and in the future
(`allow_missing_exp()` lifts that), and `nbf` is honoured when present, both
with 60 s of clock-skew leeway (`with_leeway`). `iss` and `aud` are always
checked: name the accepted ones with `with_issuer` and `with_audience`. A
validator that names no issuer, or no audience, refuses every token (and
logs why when the interceptor is built) unless `allow_any_issuer()` or
`allow_any_audience()` says that is meant. Mandatory issuer and audience
checks prevent cross-tenant or cross-API token confusion when one key set
signs for multiple issuers or applications.

To also guard against cross-purpose token confusion (such as presenting an ID
token where an access token is expected, RFC 8725 §3.11), call
`JwtValidator::with_required_typ("at+jwt")` (RFC 9068 §2.1); comparison is
case-insensitive and ignores an optional `application/` prefix. A token whose
header has a `crit` member is refused: the validator understands no critical
extension, and RFC 7515 section 4.1.11 says to reject what it does not
understand.

Keys come from a static `Jwks`, a shared HS256 secret, or a remote JWKS
endpoint. A remote JWKS or discovery URL must be `https://`, or `http://` to a
loopback host: `localhost` or a loopback address such as `127.0.0.1` or `[::1]`.
A name under `.localhost` (`http://idp.localhost/`) is refused since 0.16.0:
glibc and musl send such a name to DNS unless nss-myhostname or
systemd-resolved answers it, so it is not guaranteed to stay on this host. Use
`localhost` with a port, a loopback address, or `https://`.

```toml
a2a-protocol-server = { version = "0.17", features = ["auth-jwt"] }
```

`tls-rustls` is on by default in `a2a-protocol-server` (and
`a2a-protocol-sdk`), so HTTPS JWKS and OIDC discovery fetches work out of the
box. If you set `default-features = false`, enable `tls-rustls` alongside
`auth-jwt` for HTTPS fetches; static keys and HS256 need only `auth-jwt`.

### Tokens from an OIDC issuer

`JwtAuthInterceptor::from_oidc_issuer` discovers the issuer's `jwks_uri` at
construction, fetches and caches the set on the first request, and refetches it
on key rotation. The discovery document's `issuer` must be the one you name
(OpenID Connect Discovery 1.0 §4.3; a trailing `/` is ignored), and a
validator that names no issuer is bound to it. For an OIDC issuer behind a
private CA or requiring mutual TLS, use
`JwtAuthInterceptor::from_oidc_issuer_with_tls_config` (`tls-rustls`), which
applies your `rustls::ClientConfig` to both discovery and subsequent JWKS
fetches:

```rust,no_run
# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
use a2a_protocol_server::auth::jwt::{JwtAuthInterceptor, JwtValidator};

let validator = JwtValidator::new()
    .with_issuer("https://login.example.com")
    .with_audience("my-a2a-agent");

let interceptor =
    JwtAuthInterceptor::from_oidc_issuer("https://login.example.com", validator).await?;
# Ok(())
# }
```

### A JWKS URL you already know

`JwtAuthInterceptor::from_jwks_url` takes the validator and the URL;
`from_jwks_url_with_tls_config` (`tls-rustls`) serves an identity provider
behind a private CA or requiring mTLS.

- **Caching and key rotation.** Nothing is fetched at construction: the first
  request fetches the key set and caches it for one hour by default
  (`with_jwks_ttl`). A token naming an unknown `kid` triggers a refetch at most
  once per 10 s (`with_jwks_refetch_interval`); inside that window, unknown
  key ids are refused with `401` without hitting the identity provider, so
  unauthenticated callers cannot force a fetch per request. Requests arriving
  while a refetch is already in flight wait for it and share the result.
- **Timeouts, bounds, and failure sharing.** Each fetch is bounded to 30 s
  (`with_jwks_fetch_budget`) and 256 KiB. When the cache is cold or expired and
  a fetch fails (or returns no usable keys), the call answers with a server
  error rather than `401`, because no verdict about the token could be reached.
  **That failure is shared**: queued callers receive the same error and no new
  fetch runs until a jittered cooldown of `refetch_interval` (plus up to 20%)
  elapses, preventing an identity-provider outage from stalling every request.
  At most 256 requests wait on a single refresh; additional arrivals fail
  immediately. When a refetch for an unknown `kid` fails, the previously cached
  keys stay in place and the unknown-`kid` token is refused with `401`.
- **Accepted key types and algorithm pinning.** Only RSA keys (2048 to 8192
  bits, for `RS256`) and P-256 EC keys (for `ES256`) are loaded. Entries of
  other key types, entries whose `use` is present and not `"sig"`, and entries
  whose `key_ops` omits `"verify"` are skipped. A key that declares `alg`
  verifies only tokens naming that algorithm (RFC 8725 §3.1), so an RSA key
  declaring `RS512` verifies nothing here; a key without `alg` verifies the
  single algorithm its key type fixes.

### Static keys and HS256

Supply a `Jwks` directly (from a JWKS JSON document or key by
key), or a shared secret for HS256:

```rust
# fn main() -> Result<(), Box<dyn std::error::Error>> {
# let jwks_bytes: &[u8] = br#"{"keys": []}"#;
# let key_from_your_secret_store: Vec<u8> = vec![0x5a; 32];
use a2a_protocol_server::auth::jwt::{Jwks, JwtAuthInterceptor, JwtValidator};

// RS256/ES256 from a JWKS document:
let jwks = Jwks::from_json(jwks_bytes)?;
let interceptor = JwtAuthInterceptor::new(
    JwtValidator::new().with_issuer("https://issuer").with_audience("agent"),
    jwks,
);

// HS256 shared secret (no JWKS): a random key of at least 32 bytes (RFC 7518
// §3.2), not a password (RFC 8725 §3.5). `openssl rand -base64 32` makes one;
// keep it in a secret store and decode it when you load it.
// `try_with_hs256_secret` refuses a shorter one here, at startup.
let secret = key_from_your_secret_store;
let interceptor = JwtAuthInterceptor::new(
    JwtValidator::new()
        .with_issuer("https://issuer")
        .with_audience("agent")
        .try_with_hs256_secret(secret)?,
    Jwks::new(),
);
# Ok(())
# }
```

### Revoking a token

A JWT is revoked by its `exp`, or by removing its signing key from the JWKS. A
remote set is cached for an hour by default (`JwtAuthInterceptor::with_jwks_ttl`)
and refetched when the cache expires or a token names a `kid` it does not hold,
so tokens signed by a removed key verify until then; a static `Jwks` changes
only by building a new interceptor. `JwtAuthInterceptor` keeps no list of
revoked token ids.

## Mutual TLS

Name the caller by the client certificate it presented in the TLS handshake. The certificate is verified by the listener's TLS configuration; `MutualTlsAuthInterceptor` turns it into a caller identity.

### The client certificate names the caller

With TLS on the listener and a rustls configuration whose client verifier
trusts your CAs (`rustls::server::WebPkiClientVerifier`, passed to
`Server::with_tls` or `WebSocketDispatcher::with_tls`; for gRPC,
`ServerTlsConfig::client_ca_root`), the certificate a client presents
reaches the interceptors as `CallContext::peer_certificate`, the DER of its
leaf. `MutualTlsAuthInterceptor` (`tls-rustls` or `grpc-tls`) names the
caller from it and refuses a call without one (`401`, `WWW-Authenticate:
MutualTLS`; gRPC `UNAUTHENTICATED`):

```rust,no_run
# fn card() -> a2a_protocol_types::agent_card::AgentCard {
#     use a2a_protocol_types::agent_card::{AgentCard, AgentInterface, AgentSkill};
#     AgentCard::new("my-agent", "1.0.0", AgentInterface::jsonrpc("http://localhost:3000"))
#         .with_description("An example agent")
#         .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]))
# }
use a2a_protocol_server::auth::MutualTlsAuthInterceptor;
use a2a_protocol_types::security::{
    MutualTlsSecurityScheme, SecurityRequirement, SecurityScheme, StringList,
};
use std::collections::HashMap;
# use a2a_protocol_sdk::prelude::*;
# struct MyAgent;
# agent_executor!(MyAgent, |_ctx, _queue| async { Ok(()) });
# fn main() -> Result<(), Box<dyn std::error::Error>> {

// `mtls:sha256:<fingerprint>`: exact, needs no parser, changes on renewal.
let by_fingerprint = MutualTlsAuthInterceptor::new();

// `mtls:<name>` from your own mapping; `None` refuses the certificate. To
// name callers by subject, parse `der` with the X.509 crate you trust.
let by_name = MutualTlsAuthInterceptor::with_names(|der| {
    (der.len() > 0).then(|| "billing-agent".to_owned())
});
# let _ = by_fingerprint;

// Spec §13.3: the public card declares the scheme the interceptor checks.
let card = card()
    .with_security_schemes(HashMap::from([(
        "mtls".to_owned(),
        SecurityScheme::MutualTls(MutualTlsSecurityScheme::new()),
    )]))
    .with_security_requirements(vec![SecurityRequirement::new(HashMap::from([("mtls".to_owned(), StringList::new(vec![]))]))]);
let handler = RequestHandlerBuilder::new(MyAgent)
    .with_agent_card(card)
    .with_interceptor(by_name)
    .build()?;
# let _ = handler;
# Ok(())
# }
```

The handshake verifies the certificate; the interceptor only names it. A
verifier that also admits clients without one
(`allow_unauthenticated()`, `client_auth_optional(true)`) leaves the refusal
to the interceptor, so the same listener can serve the agent card to anyone.

### Behind a TLS-terminating proxy

When a reverse proxy or load balancer (Envoy/Istio, nginx, or an AWS
Application Load Balancer) terminates the client's mutual-TLS handshake, the
agent's listener does not see the client certificate directly. Configure
`MutualTlsAuthInterceptor::with_forwarded` with a `ForwardedClientCert` to read
the leaf certificate the proxy verified and forwarded in a request header:

```rust
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use a2a_protocol_server::auth::{ForwardedClientCert, MutualTlsAuthInterceptor};
use a2a_protocol_server::rate_limit::TrustedProxy;

let proxies: [TrustedProxy; 1] = ["10.0.0.0/8".parse()?];

// Envoy / Istio (`x-forwarded-client-cert` with `Cert` enabled):
let envoy = MutualTlsAuthInterceptor::new()
    .with_forwarded(ForwardedClientCert::envoy(proxies));

// AWS ALB (`x-amzn-mtls-clientcert` in mutual-TLS verify mode):
let alb = MutualTlsAuthInterceptor::new()
    .with_forwarded(ForwardedClientCert::aws_alb(proxies));

// nginx (`proxy_set_header X-SSL-Client-Cert $ssl_client_escaped_cert;`):
let nginx = MutualTlsAuthInterceptor::new()
    .with_forwarded(ForwardedClientCert::url_encoded_pem("x-ssl-client-cert", proxies));
# let _ = (envoy, alb, nginx);
# Ok(())
# }
```

Three security invariants hold:

1. **Direct TLS wins.** A client certificate presented on the connection's own
   TLS handshake is always used first; the forwarded header is read only when
   no handshake certificate is present.
2. **Trusted proxy CIDR restriction.** The forwarded header is read **only**
   when `CallContext::peer_addr` falls inside one of the configured
   `TrustedProxy` ranges. Passing an empty list trusts no forwarded header.
3. **Proxy sanitization required.** Because the agent cannot re-verify a
   handshake it did not perform, the proxy must verify client certificates
   itself and replace — never pass through — any client-supplied copy of the
   header (for example, Envoy's `forward_client_cert_details: SANITIZE_SET` with
   `set_current_client_cert_details: { cert: true }`, nginx's
   `proxy_set_header`, or AWS ALB which overwrites `x-amzn-*` headers).
