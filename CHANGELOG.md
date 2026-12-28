<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

For releases prior to `0.15.0` (`0.2.0` through `0.14.1`), see the
[Changelog Archive](docs/changelog-archive.md).

---

## [Unreleased]

### Fixed

- A2A 1.0 task responses, streams and webhooks omit 1.1 generation, timeline
  and timestamp fields. The server keeps the full task for 1.1 readers and
  signs the content each recipient receives. Webhook registrations inherit
  the request version unless they specify one.
- On HTTP, a 1.1 `SendLiveMessage` opening that names a task and requests
  `text/event-stream` now streams the continuation. JSON uplinks still get
  one acknowledgement.
- A send that loses a turn and observes a changed generation now reports
  `TaskGenerationMismatch` before the busy error. Prometheus classifies this
  conflict as a caller error and excludes it from server failure alerts.
- The tool loop checks cancellation and deadlines before invoking a model or
  tool, including providers that start work while constructing a future.
- The nightly schema check now tracks the stable A2A release independently
  of the preview branch used for code generation.
- Restored Rust 1.94 builds and SQLite-only test compilation. The Linux SSE
  retention test now isolates allocator state and checks both runtime workers.

---

## [0.17.0] - 2026-12-28

Post-quantum cryptography (`aws-lc-rs` default, hybrid PQ TLS 1.3, RFC 9964 `ML-DSA`), modular 11-crate publishable workspace, pure-Rust hermetic protobuf codegen, opt-in `v0.3` compatibility & early `v1.1` preview, zero-DOM gRPC performance, enterprise AuthN/OBO/Standard Webhooks, and fail-closed multi-tenant isolation & GDPR control plane.

### Upgrading

- **Upgrade guide:** `book/src/reference/upgrading/0.16-to-0.17.md` details
  behavioral, deployment-profile, and schema changes from `0.16.x`.
- **Offline upgrades for durable stores:** Mixed `0.16` and `0.17` durable
  writers sharing one SQLite or PostgreSQL database are not supported. Drain
  leased delegations, stop `0.16` writers, back up, upgrade, and start `0.17`.
- **Schema migrations:** Built-in SQLite and PostgreSQL task-store migrations
  advance from version 9 to 16 (idempotency request fingerprints, pre-save
  claim leases, normalized `a2a_task_messages` history, replica heartbeats,
  retention/expiration indexes, unified partitioned tables, and `generation`
  tracking).

### Added

- **Post-Quantum Cryptography & CNSA 2.0 Posture:**
  - Switched default cryptographic backend to `aws-lc-rs` (`crypto-aws-lc-rs`)
    with opt-in `crypto-ring` fallback (zero `aws-lc-rs` in normal dependency
    trees) and fail-closed FIPS 140-3 startup enforcement (`require_fips`).
  - Added `PostQuantumTlsPolicy::{HybridPreferred, HybridRequired, Cnsa20}`
    supporting `X25519MLKEM768`, `secp256r1MLKEM768`, `MLKEM1024`, and
    `MLKEM768`, plus `observe_tls_negotiation` telemetry flagging classical-only
    TLS fallbacks.
  - Added RFC 9964 / FIPS 204 `ML-DSA-44`, `ML-DSA-65`, and `ML-DSA-87`
    signing and verification (`"kty": "AKP"` JWKs), dual-signed Agent Cards,
    `SignaturePolicy::{HybridOrClassical, PostQuantumOnly, Cnsa20}`, and
    CNSA 2.0 `SHA-384` / `HMAC-SHA-384` / `HKDF-SHA-384` support across audit
    privacy (`AuditPrivacy::new_sha384`), signing, and verification.
  - Added async KMS `JwsSigner` and `KeyProvider` traits with redacting `Debug`
    implementations for key material.
- **Modular 11-Crate Publishable Workspace & Extensibility:**
  - Extracted standalone publishable crates: `a2a-protocol-net`,
    `a2a-protocol-extensions`, `a2a-protocol-telemetry`, `a2a-audit`,
    `a2a-swarm`, `a2a-tool-loop`, and `a2a-skills` alongside
    `a2a-protocol-types`, `a2a-protocol-client`, `a2a-protocol-server`, and
    `a2a-protocol-sdk`.
  - Added `Plugin`, `AgentCatalog`, `AgentRouter`, Tower `Service` dispatchers,
    Axum JSON-RPC and combined routers (`A2aRouter`), gRPC mesh services,
    `EventBus` and `BlobStore` seams, and unified `AeadCipher` with NIST
    SP 800-38D `2^32` per-key seal limits and `Zeroizing` buffers.
  - Added `A2aClient` ergonomic quickstart builders, grouped configuration
    types, `ValidationError`, and `PartialEq`/`Eq` derives across core wire
    types.
- **Opt-In A2A `v0.x` Compatibility (`compat-v0`) & Early `v1.1` Preview:**
  - Added opt-in `compat-v0` feature supporting A2A `v0.3.0` clients and servers
    across JSON-RPC, REST (`/v1/...`), gRPC (`a2a.v1.A2AService`), SSE
    streaming, and dual-version Agent Cards, plus `v0.2.x` / `v0.1.0` JSON-RPC
    client shims and `/.well-known/agent.json` fallback discovery.
  - Synced `proto/a2a_v1/a2a.proto` to `dev-1.1` and added `v1.1` preview
    primitives (`user_artifacts`, `SendLiveMessage`, `TaskView`, task
    `generation`, long-poll, timeline, resumed subscribe, push versioning, and
    highest-mutually-supported version negotiation `1.1 > 1.0 > 0.3 > 0.2 > 0.1`).
- **Authentication, Webhooks & GDPR Control Plane:**
  - Added AuthN-before-tenant request pipeline, pooled OBO `CallOptions`,
    DPoP, SPIFFE, mTLS-JWT, `private_key_jwt`, and Standard Webhooks support.
  - Added `CallerDataController` (unified GDPR Art. 15 / 17 / 20 access,
    erasure, and portability across task stores, step journals, and audit logs),
    `HaltScope::Caller`, sharded legal holds, encrypted `0600` disk WAL spool
    (`AuditWalSpool`), and DLQ administration.
  - Added per-tenant and global `OutboxQuota` enforcement on push outboxes and
    idempotency request fingerprinting (`TaskStore::claim_idempotency_key_for`).
- **Pure-Rust Hermetic Codegen & Performance:**
  - Replaced build-time `protoc-bin-vendored` invocation with pure-Rust `protox`
    offline codegen (`tools/a2a-codegen`) producing committed domain types and
    `prost`/`tonic` modules, keeping `#![forbid(unsafe_code)]` across library
    crates.
  - Eliminated intermediate JSON DOM/base64 roundtrips on the gRPC hot path,
    added typed transport paths, opt-in HTTP wire compression (`gzip`, `zstd`,
    `br`) with bounded streaming decompression, normalized SQL history appends
    (`a2a_task_messages`), and 64-shard PostgreSQL `LISTEN`/`NOTIFY` log wakes.
  - Added per-request W3C Trace Context (`traceparent` / `tracestate`) over
    WebSocket JSON-RPC frames (`params._meta`).

### Breaking Changes

- **Strict deployment profile enforcement:** `Profile::Production` and
  `Profile::DurableProduction` now refuse stores that do not declare
  `Durability::Persistent`, verify health probes, fence lease grants, support
  the claim reaper, list parked tasks, bind idempotency keys to request
  content, or enforce push-outbox quotas (and refuse shared lease stores that
  do not check the handler's turn claims).
- **Idempotency key content binding:** Reusing an idempotency key with a
  different request body, tenant, or caller returns `InvalidParams` instead of
  replaying the original task.
- **Push outbox hard quotas:** Recordings exceeding `OutboxQuota` are refused
  whole rather than silently dropped; under `Profile::DurableProduction`, an
  event exceeding an empty outbox's limit fails its task with `PUSH_OVERSIZED`.
- **Partitioned leases:** Leases are keyed under the task's partition (tenant
  plus caller when callers are isolated). Under `PostgresLeaseStore` with
  caller isolation, pre-upgrade tenant-only leases keep `/ready` and leased
  sends refused until drained.
- **Non-idempotent retry safety:** Clients no longer automatically resend
  non-idempotent `SendMessage` calls after unmarked `429`, `503`, or
  `RetryInfo` responses; delegations refund budgets only on proof that a call
  was not accepted (`NOT_ACCEPTED` mark or local pre-send refusal).
- **Continuation budget accounting:** Unreported child meter spend carries `0`
  remaining budget into continuations rather than re-granting the full limit.
- **Removed deprecated APIs:** Items deprecated in `0.15.0` and `0.16.0` have
  been removed per `STABILITY.md`, and the experimental `a2a-protocol-slimrpc`
  binding has been retired (see `a2a-slimrpc` on crates.io).
- **CLI binary rename:** The unpublished workspace CLI binary is now named
  `a2a-rust-cli` (`tools/a2a-cli`).
- **JSON-RPC health endpoints:** `JsonRpcDispatcher` now answers `GET /health`,
  `/ready`, and `/load` directly.
- **Keyed send refusal error type:** Refusing a keyed send on a store that
  cannot honor idempotency keys returns `ServerError::Protocol` rather than
  `ServerError::UnsupportedOperation`.

### Changed

- Consolidated 19 GitHub Actions workflows into 6 path-filtered workflows
  (`ci.yml`, `nightly.yml`, `security.yml`, `scorecard.yml`, `docs.yml`,
  `release.yml`) gated by `CI / gate`, with cold releases and SHA-pinned
  actions.
- Moved heavy standalone examples outside the root workspace so optional
  example dependencies do not unify into library builds.
- Consolidated integration test binaries and expanded libFuzzer coverage to 27
  targets (including WAL codec, JCS canonicalization, and WebSocket routing).
- Unified task stores from 12 types to 6 partitioned stores (`InMemory`,
  `Sqlite`, `Postgres`, plus wrappers) and tightened internal `_internal`
  module visibility.

### Fixed

- Partitioned all live task maps, event queues, subscribers, and reaper state
  by `(partition, TaskId)` to eliminate cross-tenant / cross-caller collisions.
- Hardened SSRF and DNS pinning across `a2a-protocol-net`, mDNS discovery,
  `XFCC`/`Forwarded` header parsing, `x5c` RFC 5280 validation, WebSocket
  handshake deadlines and CSWSH origin checks, and JWKS/OIDC fetches.
- Fixed atomic rate-limit CAS updates, `SyncCollector` terminal-ending
  accounting, `JoinError` recovery, SQLite WAL handle cleanup on Windows,
  `a2a_audit_chains` catalog pruning races, and 12 A2A v1.0.1 / RFC 7515 /
  7517 / 7519 / 8725 conformance edge cases.
- Eliminated potential remote panics on malformed `ListTasks`,
  `SubscribeToTask`, OAuth2 inputs, `Jwk` key slices, and `Instant + Duration`
  arithmetic.
- Aligned gRPC `google.rpc.ErrorInfo` standard reasons (`INVALID_PARAMS`,
  `INVALID_REQUEST`, `PARSE_ERROR`, `METHOD_NOT_FOUND`, `INTERNAL_ERROR`) with
  the HTTP+JSON binding while preserving auth/operational status overrides and
  metadata deduplication.
- Canonicalized protobuf RFC 3339 timestamps to 0/3/6/9 fractional digits
  (`0001..=9999` UTC bounds) so signed artifact provenance verifies identically
  across JSON-RPC, REST, and gRPC round-trips.
- Serialized all 10 proto `int64` generation fields as canonical `ProtoJSON`
  decimal strings (while continuing to accept both JSON strings and integers on
  input) across wire types, REST subscribe requests, and SQL stores.
- Disabled the unused default `chrono` feature of `rmcp` in standalone
  `examples/mcp-agent` and `examples/mcp-bridge` and resolved remaining
  `--no-default-features` Clippy lints.

### Security

- Updated transitive dependency floors (`url` 2.5.9 for RUSTSEC-2026-0592, etc.)
  with zero vulnerability waivers in root `deny.toml`.
- Enforced NIST SP 800-38D `2^32` AES-256-GCM seal limits across encrypted
  stores and WALs, redacted secrets from admin/webhook/CLI/Debug output,
  defaulted `HttpPushSender` to HTTPS-only, and hardened GitHub Actions against
  template injection and credential persistence.

---

## [0.16.0] - 2026-11-19

Multi-replica horizontal scaling without session affinity, deployment profiles,
Agent Skills, live task steering, fleet load balancing, and comprehensive
production observability.

### Upgrading

- **Upgrade guide:** `book/src/reference/upgrading/0.15-to-0.16.md` covers every
  breaking change and migration step.
- **Schema migrations:** Task stores advance to schema version 9 on SQLite and
  PostgreSQL (`a2a_task_claims`, plus opt-in `a2a_task_steering` created on
  first use). Rolling upgrades from `0.15` to `0.16` are supported on
  PostgreSQL.
- **Observability stack:** `deploy/observability` moved to Tempo 3.1.1; update
  `tempo/tempo.yaml` and `docker-compose.yml` together.

### Breaking Changes

- Marked all 40 protocol and wire structs `#[non_exhaustive]` (built with
  `new()` and `with_*()` setters).
- Split configuration errors into `ServerError::Config` and `ClientError::Config`.
- Withheld raw internal error text from callers by default (opt out via
  `expose_internal_errors()`).
- Enabled `iss` and `aud` validation by default on `JwtValidator`.
- Defaulted WebSocket listener `Origin` policy to reject browser origins unless
  explicitly allowlisted.
- Changed `RequestContext.context_id` from `String` to `ContextId`.
- Enabled streaming capability by default in `AgentCard::new`, and enabled
  `tls-rustls` by default in `a2a-protocol-server`.
- Removed `sign_agent_card` (deprecated in `0.15.0`).
- Marked `ServeReport` and `Telemetry` as `#[must_use]`, changed
  `Telemetry::install_subscriber()` to return `()`, changed
  `tls::HttpsClient` from a type alias to a struct, and changed
  `ToolLoop::with_meter` to accept `&Meter`.
- Added lineage extension declaration to served Agent Cards, added
  `ModelError::RateLimited`, and updated observability alert rules and gRPC
  cancelled-call metric labels (`rpc_status_code="CANCELLED"`).

### Added

- **Multi-replica turn claims & handoff:** Database-backed turn claims prevent
  split-brain concurrent execution, propagate cancellations across replicas,
  reap tasks left by crashed owners, and fence stalled writers.
- **Deployment profiles & introspection:** Added `Profile::LocalDevelopment`,
  `Profile::Production`, `Profile::DurableProduction`, and
  `Profile::RegulatedData`, plus `RequestHandler::profile_report()` and
  external-control declarations.
- **Swarms, steering & skills:** Added task lineage and root-job halts,
  durable push outbox, opt-in admission gate and EWMA `/load` reporting,
  client load balancing with outlier ejection and hedging, fleet card
  discovery, WebSocket on the HTTP port, certificate hot-reload, Agent Skills
  in the tool loop (`SKILL.md` catalog + confined file reader), and live
  steering of running tasks (`Delegation::steer`, `steer_all`).
- **Observability & operations:** Added W3C Baggage / `OTEL_PROPAGATORS`,
  Prometheus scrape and console exporters, process/runtime metrics, Kubernetes
  and Docker observability manifests, Grafana dashboards, operations runbooks,
  and qualification/support matrices.
- **API ergonomics:** Implemented `futures_core::Stream` on `EventStream`,
  unified graceful `serve_with_shutdown` + `ServeConfig` across all listeners
  including Axum, and added `AuditLog::with_retired_key`.

### Deprecated

- Deprecated `init_otlp_pipeline`, `init_otlp_pipeline_with_endpoint`,
  `BearerTokenTenantResolver::new`, non-stoppable `serve` entry points,
  duplicated gRPC/WebSocket listener setters, and inconsistent method aliases
  (scheduled for removal in `0.17.0`).

### Fixed

- Fixed proxy loopback defaults (`A2A_PROXY_LOOPBACK=1` opts in),
  non-blocking `OTEL_*` unknown-exporter handling, idle peer probes on gRPC
  and WebSocket listeners, `ListTasks` forged cursor rejection, NUL byte
  rejection across all stores, empty-answer tool-loop handling, and private CA
  / mTLS propagation across every client binding and token provider.

---

## [0.15.0] - 2026-10-25

Strict A2A v1.0.1 conformance, caller isolation by default, OpenTelemetry API
instrumentation by default, `sqlx` 0.9 / MSRV 1.94 upgrade, and security
hardening.

### Known Limitations

- Multi-replica deployments without session affinity required database-backed
  turn claims (delivered in `0.16.0`).

### Breaking Changes

- Raised workspace MSRV from Rust `1.88` to `1.94` (edition 2024) for `sqlx`
  `0.9` (`a2a-protocol-types` remains at `1.88`).
- Enabled strict received-object validation (`ClientError::InvalidAgentResponse`)
  and `AgentCard::validate` / `validate_security_schemes` enforcement on both
  client and server, plus strict required-field checks in gRPC protobuf
  conversions.
- Enabled per-caller task isolation by default within each tenant when an
  authenticating interceptor identifies a caller (opt out via
  `share_tasks_across_callers()`), requiring JWTs to carry `sub` under caller
  isolation.
- Enforced consistency at `build()` between Agent Card `securityRequirements`
  and registered authenticating interceptors, and refused credentials in card
  URLs or invalid OAuth/OIDC URLs.
- Enabled `tracing` and `otel` (OpenTelemetry API only) by default while moving
  OTLP export behind opt-in `otlp`, aligned metrics with OpenTelemetry RPC
  semantic conventions, and declared the budget extension on served Agent Cards.
- Defaulted HTTP+JSON responses to `application/a2a+json` when unspecified,
  aligned `TaskState` discriminants with protobuf enum numbers, marked
  `ConvertError` and `SseParseError` `#[non_exhaustive]`, updated
  `TaskStore::save_appending_history` to take `HistoryLimit`, added
  `ClientRequest.query_params`, removed `TenantLimits::max_stored_tasks`, and
  paged long `SubscribeToTask` log replays.
- `serve::Server` is no longer `UnwindSafe` / `RefUnwindSafe` when `tls-rustls`
  is enabled.

### Added

- Added caller-scoped task isolation, declarative card/interceptor validation,
  paginated SSE log resumption with stream holds, Agent Card serving on gRPC
  and WebSocket listeners, public SSRF URL guard (`url_guard`), and `A2A-Version`
  query-parameter support.
- Added OpenTelemetry RPC/HTTP/DB semantic-convention spans and metrics,
  Langfuse export preset, and `a2a-protocol-client` capability preflight checks.

### Deprecated

- Deprecated `signing::sign_agent_card`, `HotReloadAgentCardHandler::update`,
  `ClientConfig::preferred_bindings` / `with_preferred_bindings`, and
  `OAuthFlows::{Implicit, Password}`.

### Security

- Eliminated `rsa` from all lockfiles (RUSTSEC-2023-0071) and raised dependency
  floors (`tokio` 1.54.1, `webpki-roots` 1.0.10, `rustls` 0.23.46).
- Authenticated JSON-RPC, REST, gRPC, and WebSocket calls before returning
  parameter-deserialization errors, validated `x5c` certificate expiration and
  JWS `crit` headers, enforced 32-byte minimum HS256 secrets, zeroized stored
  secrets on drop, redacted webhook/client secrets in `Debug` and logs,
  refused control characters in IDs, and failed closed on tenant-isolated
  requests when stores cannot isolate tenants.

---

## Older Releases (`0.2.0` – `0.14.1`)

See [`docs/changelog-archive.md`](docs/changelog-archive.md) for the complete
historical changelog from `0.2.0` through `0.14.1`.
