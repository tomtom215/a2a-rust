<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# JWT and OIDC

Accept tokens an identity provider signs (HS256, RS256 or ES256) with `JwtAuthInterceptor`. The caller's identity comes from the token's issuer and subject (`jwt:<issuer>:<sub>`; see [Naming the caller](./api-keys.md#naming-the-caller)). To require a scope on every call, see [Authorization](./authorization.md); the algorithm and secret-length rules are under [Security properties](../authentication.md#security-properties).

## What is checked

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

## Tokens from an OIDC issuer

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

## A JWKS URL you already know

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

## Static keys and HS256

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

## Revoking a token

A JWT is revoked by its `exp`, or by removing its signing key from the JWKS. A
remote set is cached for an hour by default (`JwtAuthInterceptor::with_jwks_ttl`)
and refetched when the cache expires or a token names a `kid` it does not hold,
so tokens signed by a removed key verify until then; a static `Jwks` changes
only by building a new interceptor. `JwtAuthInterceptor` keeps no list of
revoked token ids.
