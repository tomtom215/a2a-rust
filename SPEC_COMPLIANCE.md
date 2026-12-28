<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# A2A Specification Compliance Matrix

Concise traceability summary mapping the [A2A v1.0.1 specification](https://a2a-protocol.org/v1.0.1/specification/) (plus opt-in `v0.x` compatibility and `v1.1` preview support) to its implementation and verification evidence in this repository.

## Verification Layers & Measured Evidence

| Layer | Scope & Measured Status | Workflow / Location |
|---|---|---|
| **Workspace test suite** | All-feature unit and integration tests on Linux, macOS and Windows, Linux MSRV, doctests and live PostgreSQL 18. The test count varies by platform and feature set. | [CI runs](https://github.com/tomtom215/a2a-rust/actions/workflows/ci.yml) (`test`, `postgres`) |
| **Official `a2aproject/a2a-tck`** | Pinned `5e6f37c`: **87 / 115 MUST pass, 0 fail** on full profile (5 skipped, 7 manual, 16 untested by upstream); minimal profile **65 MUST** pass; required-extension profile `CORE-CAP-004` pass; empty baseline (`tck/conformance-baseline.json`) | `.github/workflows/ci.yml` (`conformance`), `docs/official-tck-findings.md` |
| **Official Go `a2a-inspector`** | `v1.0.0-alpha.2` (SHA-256 verified): 0 findings across JSON-RPC, HTTP+JSON, and gRPC | `.github/workflows/ci.yml` (`conformance`), `tck/scripts/check_a2a_inspector.py` |
| **Official `a2aproject/a2a-itk` ACTS** | A2A 1.0 at `04aed595` passed JSON-RPC **102/102**, gRPC **89/89** and HTTP+JSON **95/95**. The separate 1.1 preview run passed **186/186**, **180/180** and **177/177** respectively. Nightly and release workflows pin the traversal-compatible `604239c6`. | [Standalone ACTS instructions](book/src/reference/conformance-testing.md#run-the-newer-acts-corpus-locally), `.github/workflows/nightly.yml`, `.github/workflows/release.yml` |
| **4-binding equivalence & SDK interop** | JSON-RPC, HTTP+JSON, gRPC, and raw WebSocket wire equivalence (`BIND-EQUIV-*`), golden Python gRPC wire fixtures (`tck/fixtures/grpc/`), Go & Python SDK interop | `crates/a2a-protocol-sdk/tests/binding_equivalence/`, `.github/workflows/nightly.yml` (`interop`) |
| **Fuzzing & formal checks** | **27** libFuzzer targets (`fuzz/`), Kani proofs (`crates/a2a-protocol-types/src/kani_proofs.rs`), Loom concurrency model (`verification/loom-halt/`) | `.github/workflows/ci.yml` (`verification`), `.github/workflows/nightly.yml` (`fuzz`) |

## Core Protocol Coverage

| Spec Area | Implementation | Key Verification |
|---|---|---|
| **§3 Operations & Streaming** | All 11 v1.0 RPCs (`SendMessage`, `SendStreamingMessage`, `GetTask`, `ListTasks`, `CancelTask`, `SubscribeToTask`, 4 push-config RPCs, `GetExtendedAgentCard`) + v1.1 `SendLiveMessage` in `crates/a2a-protocol-server/src/handler/` and `crates/a2a-protocol-client/src/methods/` | Official TCK, ACTS, `binding_equivalence`, SSE `Last-Event-ID` resumption & `streamLagged` tests |
| **§3.6 Protocol Versioning** | Default strict `A2A-Version: 1.0` (header or `?A2A-Version=` query param); early `v1.1` preview (`dev-1.1` proto); opt-in `compat-v0` (`v0.3.0` client/server across JSON-RPC, REST `/v1/...`, gRPC `a2a.v1.A2AService`, dual-version Agent Cards, plus `v0.2.x`/`v0.1.0` client shims). Highest-mutually-supported negotiation order: **`1.1 > 1.0 > 0.3 > 0.2 > 0.1`** | `crates/a2a-protocol-types/src/version.rs`, `crates/a2a-protocol-server/src/projection.rs`, `crates/a2a-protocol-client/src/builder/selection.rs`, `compat_v0_fail_closed` tests |
| **§4–§5 Data Model & Protobuf** | Pure-Rust hermetic codegen (`tools/a2a-codegen` via `protox`) from `proto/a2a_v1/a2a.proto` into `crates/a2a-protocol-types/src/generated/` and committed `prost`/`tonic` modules (`lf_a2a_v1.rs`, `a2a_v03.rs`), RFC 3339 ms timestamps, strict REQUIRED field validation | `proto_golden_fixtures`, `scripts/check_proto_copies.sh`, `fuzz/proto_convert`, `fuzz/json_deser` |
| **§7 Auth & §7.6.4 `AuthRequired`** | API-key, bearer, JWT/JWKS/OIDC, mTLS, DPoP, SPIFFE, `private_key_jwt` interceptors (`crates/a2a-protocol-server/src/auth/`); AuthN-before-tenant pipeline. `TaskState::AuthRequired` appears in 5 non-test server source files (`executor_helpers.rs`, `rpc_span/a2a.rs`, `store/retention/mod.rs`, `store/terminal.rs`, `streaming/event_queue/status_stamp.rs`) strictly for status construction, telemetry labels, parked retention, and interrupted-state classification — never for granting or bypassing access (`ServerInterceptor` runs before every call) | `auth_and_security` suite, `fuzz/jwt_token`, `fuzz/jwks_parse`, `fuzz/x5c_chain` |
| **§8 Agent Discovery & Signing** | `/.well-known/agent-card.json` served across all four bindings (JSON-RPC, HTTP+JSON/Axum, gRPC, and WebSocket via `dispatch/well_known.rs`) with `ETag`, `Last-Modified`, and `304`; RFC 8785 JWS card signing supporting classical (`ES256`/`ES384`/`EdDSA`/`RS256`) and RFC 9964 / FIPS 204 `ML-DSA-44`/`65`/`87` dual signatures; extended card requires auth by default | `signing_suite`, `card_signature_interop.py`, `fuzz/jcs_canonicalize` |
| **§9–§12 Transport Bindings** | JSON-RPC 2.0 (`dispatch/jsonrpc/`), gRPC `lf.a2a.v1.A2AService` (`dispatch/grpc/`), HTTP+JSON (`dispatch/rest/`, Axum `RestRouter`/`A2aRouter`), and custom §12 WebSocket binding (`https://a2a-rust.com/bindings/websocket/v1`, `dispatch/websocket.rs`) with AIP-193 / `google.rpc.ErrorInfo` error parity | Official TCK, ACTS, `binding_equivalence`, `fuzz/ws_frame_routing` |
| **§13–§14 Security & Media Types** | Caller-scoped tenant isolation by default, `application/a2a+json` media type & `A2A-Extensions` negotiation, SSRF/DNS-pinning (`a2a-protocol-net`), body/frame/SSE size caps, fail-closed `refuse_private_file_urls` and `HttpPushSender` HTTPS defaults | `auth_and_security` suite, `fuzz/webhook_url`, `fuzz/forwarded_for` |

## Beyond A2A v1.0 (Optional Extensions & Observability)

Not A2A v1.0 requirements; identified by `a2a-rust.com` URIs so conformant peers ignore them cleanly:

- **Control-plane extensions (`crates/a2a-protocol-extensions`):** Idempotency (`idempotency/v1`), failure classes (`failure/v1`), cancel causes (`cancel/v1`), delegation leases, budgets, halts, task lineage, live steering, content provenance, approvals, and tamper-evident audit chains (`a2a-audit`).
- **W3C Trace Context (`traceparent` / `tracestate`):** Propagated end-to-end across HTTP (JSON-RPC and REST), gRPC metadata, JSON-RPC batch items, **and per-request WebSocket JSON-RPC frames via `params._meta`** (`crates/a2a-protocol-client/src/transport/websocket.rs`, `crates/a2a-protocol-server/src/dispatch/websocket/trace.rs`, keeping upgrade headers isolated under `:upgrade-traceparent`), governed by `InboundTracePolicy`.
- **In-process executor conformance (`conformance` feature):** Grades custom `AgentExecutor` implementations against state-machine and cancellation invariants without network ports.

## Boundaries of Conformance Claims

- **Custom binding:** WebSocket (`https://a2a-rust.com/bindings/websocket/v1`) is a §12 custom binding graded by in-repo `binding_equivalence` tests, not by `a2a-tck` or ACTS.
- **Untested / manual TCK rows:** 7 MUST requirements marked manual and 16 marked untested by upstream `a2a-tck` are verified only by this repository's own test suites.
- **Application obligations:** Agent-level behavioral requirements depend on the user's `AgentExecutor` implementation.
- **Draft `v1.1` preview:** `v1.1` types and RPCs track `a2aproject/A2A` `dev-1.1` and remain subject to upstream changes until `v1.1.0` is tagged.
