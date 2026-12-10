<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Security and resource limits

Part of [Pitfalls & Lessons Learned](../pitfalls.md).

## Push Notification Pitfalls

### SSRF via webhook URLs

Push notification `url` fields can point to internal services (e.g., `http://169.254.169.254/` — the cloud metadata endpoint).

**Solution:** `HttpPushSender` resolves the webhook host, rejects private, loopback, link-local, unspecified, and CGNAT addresses *after DNS resolution*, and **pins the validated IP addresses on its outbound HTTP connector** so the socket connects only to an address that passed validation. DNS validation alone without connect-time IP pinning is still vulnerable to DNS rebinding (where a second lookup during `connect()` returns a private IP). In your own executors or outbound fetchers, use the public `a2a_protocol_server::url_guard` helpers — `check_public_url` for syntax/literal checks and `resolve_public_url` / `resolve_public_addrs` to resolve, validate, and obtain the exact `SocketAddr`s to connect to.

### Fail-closed security defaults (and local-dev opt-outs)

Security checks that default to permissive "warn only" get forgotten when prototypes go to production. Across the SDK, outbound and credential guards default to **fail-closed**, with explicit opt-out methods for trusted private networks or local labs:

- **`RequestHandlerBuilder`**: refuses private/loopback file-part URLs by default (`refuse_private_file_urls` is `true`); opt out with `allow_private_file_urls()`.
- **`ClientBuilder`**: refuses sending credentials over non-loopback `http://`/`ws://` by default (`require_https_credentials` is `true`); opt out with `allow_plaintext_credentials()`.
- **`HttpPushSender::with_tls_config`**: defaults `https_only = true` so plaintext webhook URLs are refused; opt out with `allow_http()`.
- **`OpenAiChatModel`**: enables the SSRF guard and DNS pinning by default (`allow_private_urls = false`); opt out with `allow_private_urls()` for local model servers on private networks.
- **`ProxyConnector`** (`a2a-protocol-net`): refuses unsupported proxy schemes (`socks5://`, `https://`) rather than bypassing the proxy; opt out with `allow_direct_on_unsupported_proxy()`.

### Fail-closed distributed rate limits and quotas

When a shared `RateLimitCounter` or `QuotaBackend` suffers an outage across a multi-replica fleet, falling back to process-local counting silently multiplies the effective limit by the number of replicas.

**Solution:** Set `RateLimitConfig::fail_closed()` (`RateLimitFailureMode::FailClosed`) when hard enforcement matters more than availability during a backing-store outage. For lease-backed fleet quotas, `QuotaGuard` defaults to `RateLimitFailureMode::FailClosed`, refusing requests with `429` / `RESOURCE_EXHAUSTED` until the backend recovers (call `with_failure_mode(RateLimitFailureMode::FallbackLocal)` only if you explicitly want local degradation).

### Unbounded metric label cardinality

Copying untrusted remote hostnames, model names, or agent names verbatim into OpenTelemetry metric attributes lets hostile or ephemeral peers trigger unbounded time-series growth in Prometheus or OTLP backends.

**Solution:** The SDK bounds high-cardinality metric attributes and collapses excess or oversized (> 128 B) values to `_OTHER` while preserving raw values on trace spans: `server.address` and `(server.address, server.port)` cap at 64 distinct values (omitting `server.port` on overflow), `gen_ai.request.model` and `gen_ai.response.model` cap at 16, and `gen_ai.agent.name` caps at 64. Apply the same bounded-cardinality pattern to any custom metrics you add.

### Header injection via credentials

Push notification `credentials` can contain newlines that inject additional HTTP headers.

**Solution:** The push sender validates that credential values contain no `\r` or `\n` characters before using them in HTTP headers.

## Push Config Store Pitfalls

### Per-resource limits are not enough — add global limits

A per-task push config limit (e.g., 100 configs per task) does not prevent an attacker from creating millions of tasks with 100 configs each. Always pair per-resource limits with a global cap (e.g., `max_total_configs = 100_000`). Enforce both limits on every create. The order is not what matters: in this SDK's handler the per-task check runs first and the global one second, and the global one is approximate under concurrent creates for different tasks.

### Webhook URL scheme validation

Checking for private IPs and hostnames in webhook URLs is insufficient. URLs like `ftp://evil.com/hook` or `file:///etc/passwd` bypass IP-based SSRF checks entirely. Always validate that the URL scheme is `http` or `https` before performing any further validation.

## Performance Pitfalls

### Deserialization allocation overhead

Standard `serde_json::to_vec` and `serde_json::from_str` allocate fresh buffers on every call. For hot paths (SSE frame building, transport payload serialization), this overhead compounds. The `serde_helpers` module in `a2a-protocol-types` provides optimized alternatives:

- **`SerBuffer`** — Thread-local reusable serialization buffer. `SerBuffer::serialize(&value)` serializes through it and returns the bytes as a new `Vec<u8>` (a copy of the buffer), which saves the buffer's growth reallocations on small payloads; `SerBuffer::serialize_into(writer, &value)` writes straight into your own writer with no intermediate buffer.
- **`deser_from_str` / `deser_from_slice`** — Thin wrappers over `serde_json::from_str` / `from_slice`. They help only for types with borrowed (`&str` / `Cow`) fields, which the A2A types are not.

Use these in performance-sensitive paths where serialization/deserialization is called repeatedly (e.g., per-event SSE frame building, transport payload encoding).

### `Vec<u8>` vs `Bytes` in retry loops

Cloning a `Vec<u8>` inside a retry loop allocates a full heap copy each time. Use `bytes::Bytes` (reference-counted) so that `.clone()` is just an atomic reference count increment. This matters for push notification delivery where large payloads may be retried 3+ times.

### Serialize once before retry loops

Deep-cloning a `serde_json::Value` tree on every retry attempt is expensive. `RetryingTransport` serializes `params` once into a shared `Arc<Bytes>`, moves the original `params` directly into attempt 0 (paying zero `from_slice` deserialization on the happy path), and reconstructs a `Value` from the cached `Arc<Bytes>` only if a retry (`attempt >= 1`) is actually triggered.

### Agent card fetch responses need a body size limit

Fetching an agent card from an untrusted URL without a body size limit allows a malicious endpoint to send an arbitrarily large response, causing OOM. Always enforce a body size limit (e.g., 2 MiB) on agent card fetch responses.

## Database Pitfalls

### Always use parameterized queries for user-controlled values

Using `format!` to interpolate caller-supplied values into SQL allows SQL injection; bind them. sqlx 0.9 enforces the rule on the type level: a statement built at run time must be wrapped in `sqlx::AssertSqlSafe`, which is the author vouching that only static text and placeholder positions went in. The one value the SDK's own stores interpolate is the page-size `LIMIT`, an integer clamped by `max_page_size`; every caller-supplied value is bound.
