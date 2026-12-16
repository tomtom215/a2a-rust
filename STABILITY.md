<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# API Stability Policy

This document defines what adopters may rely on across releases of the **11
publishable crates** in this workspace:

- `a2a-protocol-types`
- `a2a-protocol-net`
- `a2a-protocol-extensions`
- `a2a-protocol-telemetry`
- `a2a-protocol-client`
- `a2a-protocol-server`
- `a2a-audit`
- `a2a-swarm`
- `a2a-tool-loop`
- `a2a-skills`
- `a2a-protocol-sdk`

[`ROADMAP.md`](ROADMAP.md) tracks upcoming milestones; [`docs/releasing.md`](docs/releasing.md)
is the maintainer release runbook.

## 1. Release Status

The latest published release is **`0.16.0`** (2026-11-19), with **`0.17.0`**
in preparation on `main`. All 11 publishable crates are versioned in lockstep
and released together. Because the workspace is in `0.x` and `0.17.0` carries
breaking changes documented in [`CHANGELOG.md`](CHANGELOG.md) and
`book/src/reference/upgrading/0.16-to-0.17.md`, the `1.0` graduation counter
(§7) resets after `0.17.0`.

## 2. Semantic Versioning and What Counts as Breaking

All publishable crates follow [Semantic Versioning 2.0.0](https://semver.org/).
During `0.x`, a **minor** release (`0.Y.0`) may contain breaking changes and a
**patch** release (`0.Y.Z`) may not.

A change is breaking when `cargo-semver-checks` flags it or when it alters
observable wire behavior that a conforming peer could depend on. Each of the
following requires a minor bump, never a patch:

- Removing or renaming a public item, or changing a public signature.
- Adding a required method without a default implementation to a public trait (§4).
- Adding a variant to an enum or a field to a struct that is not `#[non_exhaustive]`.
- Raising the minimum supported Rust version (§5).
- Removing a feature flag or removing behavior from default features.
- Changing wire-format output or request rejection behavior, **except** to fix
  a demonstrated deviation from the published A2A specification (specification
  corrections may ship in a patch release and are explicitly labeled in the
  changelog).

## 3. How Breaking Changes Are Introduced

1. **Deprecate first:** Mark replaced items `#[deprecated(since = "X.Y.0", note = "...")]`
   for at least one minor release before removal (except where security requires
   immediate removal of an unsafe surface).
2. **Batch:** Group breaking changes into at most one breaking minor release per
   calendar month, unless an urgent data-loss, security, or interoperability fix
   requires a documented cadence exception in `CHANGELOG.md`.
3. **Document migrations:** List every breaking change under `### Breaking Changes`
   in `CHANGELOG.md` and maintain the minor-to-minor upgrade guide in
   `book/src/reference/upgrading.md` (verified by `book-tests`).
4. **Verify mechanically:** CI runs `cargo-semver-checks` in
   [`.github/workflows/ci.yml`](.github/workflows/ci.yml) on every pull request.

## 4. What Is Designed to Stay Compatible

- **Unsealed extension traits:** Public infrastructure traits (`AgentExecutor`,
  `TaskStore`, `PushConfigStore`, `PushSender`, `PushOutbox`,
  `ServerInterceptor`, `TenantResolver`, `Metrics`, `Dispatcher`,
  `AgentCardProducer`, `ExtendedCardProvider`, `RateLimitCounter`,
  `QuotaBackend`, `AeadCipher`, `AuditStore`, `HaltStore`, `LeaseStore`,
  `TurnClaimStore`, `EventBus`, `BlobStore`, `Tool`, `ToolModel`, `StepJournal`,
  `ToolPolicy`, and the event-queue traits) are unsealed and stay unsealed. New
  methods are always added with default implementations; see
  [`CONTRIBUTING.md`](CONTRIBUTING.md#extending-a-public-trait).
- **`#[non_exhaustive]` protocol types and config structs:** Protocol enums,
  wire structs, and configuration structs are marked `#[non_exhaustive]` with
  constructors and `with_*` setters so additive fields and variants remain
  patch-compatible. The three closed-set exceptions fixed by external standards
  are `ApiKeyLocation` (OpenAPI header/query/cookie), `JsonRpcResponse`
  (JSON-RPC 2.0 result/error), and `JsonRpcRequestId` (JSON-RPC 2.0
  absent/null/value ID).
- **Additive feature flags:** Enabling a Cargo feature never removes or breaks
  an API available without it.

## 5. Minimum supported Rust version

The MSRV is part of the public API:

- Workspace crates: **Rust 1.94** (edition 2024, driven by `sqlx 0.9`).
- `a2a-protocol-types`: **Rust 1.88** (pure data types, decoupled from storage crates).

The MSRV is raised only in a minor release and only for a justified language,
standard-library, or direct-dependency requirement — never for a transitive
dependency. With Cargo's edition-2024 resolver (`resolver = "3"`), dependency
resolution respects `rust-version`, and CI verifies the declared MSRV directly.

## 6. What Is Explicitly Not Covered

- Unpublished workspace members and tools: `a2a-protocol-discovery`,
  `tools/a2a-cli` (`a2a-rust-cli`), `tools/a2a-codegen`, `examples/`,
  `benches/`, `tck/`, `itk/`, and `book-tests/`.
- `--no-default-features` plaintext builds intended for tests or proxy-terminated
  internal topologies where TLS is disabled.
- Publicly re-exported third-party types (`tonic`, `hyper`, `rustls`,
  `opentelemetry`, `sqlx`, `futures_core::Stream`): major bumps of those crates
  that appear in public signatures are treated as breaking changes under §3.

## 7. Path to 1.0

`1.0.0` is cut once all of the following hold across **two consecutive minor
releases**:

- Zero breaking changes shipped, and none pending in [`ROADMAP.md`](ROADMAP.md).
- Official `a2a-tck` reports zero MUST failures outside documented upstream
  harness gaps, and nightly `a2a-itk` ACTS & cross-SDK interop runs remain
  green or attributed upstream.
- `cargo-semver-checks` passes across all publishable crates with all features.
- MSRV has been stable for at least six months.

At `1.0.0`, breaking changes require a major version bump (`2.0.0`) and the
deprecation window expands to two minor releases.
