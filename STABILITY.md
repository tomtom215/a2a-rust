<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# API stability policy

Adopted 2026-09-09. This document says what an adopter may rely on across
releases of the published crates (`a2a-protocol-types`, `a2a-protocol-net`,
`a2a-protocol-client`, `a2a-protocol-server`, `a2a-protocol-sdk`), how a
breaking change is introduced when one is unavoidable, and what still has to
happen before a `1.0`. [ROADMAP.md](ROADMAP.md) tracks the open items;
[RELEASING.md](RELEASING.md) is the release runbook.

## 1. Where the project is

The crates are at `0.17.0` (prepared 2026-12-05); `0.16.0` (2026-11-19) is
the release before it, and `0.15.0` (2026-10-25) the one before that. `0.14.0` (2026-09-26) carried seven breaking
changes and `0.14.1`, a patch, none. `0.15.0` carries 26, each under "Breaking
Changes" in `CHANGELOG.md` with its migration (counted 2026-10-23 as that
section's top-level entries), and `0.16.0` carries 18 (counted the same way on
2026-11-18). The 26 is deliberate: the maintainer chose on
2026-10-23 to land every break then known in this one release, the minimum
supported Rust version included (§5), rather than spread them over several.
`0.17.0`'s breaks are those under its "Breaking Changes", none of them in the
Rust API `cargo-semver-checks` reads: what the deployment profiles refuse, what
a server or a client answers, and the data. §7's count restarts with each break: `0.13.0`, `0.14.0`, `0.15.0`, `0.16.0` and
`0.17.0` each break, so no release yet counts toward the two consecutive unbroken minors
`1.0` needs. None waives §3's deprecation window: `sign_agent_card`, which
could omit the `kid` spec §8.4.2 requires, was deprecated in `0.15.0` (refusing
`None` as a specification correction, §2) and was removed in `0.16.0`, one minor
later.

What follows is the account written at `0.13` (2026-09-20), kept as it was.
Between `0.7.0` (2026-07-24) and `0.11.0`
(2026-08-30) there were four minor releases in five weeks, and the changelog
for that span names nine breaking changes. That cadence was appropriate while
the A2A `v1.0` wire contract, the tenant model and the four bindings were
being brought to conformance; it is not appropriate for a dependency someone
has to keep compiling. The policy below is the commitment that replaces it.

`0.13.0` carries nine breaking changes, batched as §2 and §3 require —
though only eight were labelled when it shipped; see below. It is worth saying plainly what that costs: §7 cuts `1.0` after
**two consecutive** minor releases with no break, and `0.12.0` was the last
one to break, so that count restarts at zero here rather than reaching one.

They are: the `#[non_exhaustive]` marking of `RequestContext`; the event
position `EventQueueReader::read` now carries; one renamed `PurgeReport`
field; the `#[non_exhaustive]` marking of `IdempotencyClaim` and of
`KeyError`; `FailureClass::ALL` becoming a slice rather than a fixed-size
array; `RequestHandlerBuilder::build` refusing a signed agent card it would
otherwise have had to edit; a keyed `message/send` being retried only against
a peer known to honour the key; and `message.id` being validated at ingress.
Each has a migration in the changelog.

The last five were found by an audit after the first three were written down,
which is the honest account of why this section said "three" until 0.13.0
shipped. Nothing in `ROADMAP.md` is pending that requires another.

The ninth is the `#[non_exhaustive]` marking of `RetentionPolicy` and
`PurgeReport`. It reached 0.13.0 because the release was tagged on a later
merge than the preparation commit, and the changelog listed it — with
eighteen other entries that shipped — under `[Unreleased]` until 2026-09-23.
The published crates say which commit they were built from
(`.cargo_vcs_info.json`: `391f0df`), and that commit carries the marking.

## 2. Semantic versioning, and what "breaking" means here

The published crates follow [Semantic Versioning 2.0.0](https://semver.org/). In
the `0.x` series a **minor** release may contain breaking changes and a
**patch** release may not, exactly as SemVer defines for `0.y.z`. They are
versioned in lockstep and released together.

A change is breaking when `cargo-semver-checks` says so, or when it changes
observable wire behaviour that a conforming peer could notice. Concretely,
each of the following is a minor bump, never a patch:

- Removing or renaming any public item, or changing a public signature.
- Adding a required method to a public trait (see §4 — this is avoided).
- Adding a variant to an enum, or a field to a struct, that is **not**
  `#[non_exhaustive]`.
- Raising the minimum supported Rust version (§5).
- Changing what a default feature enables, or removing a feature.
- Changing the JSON, gRPC or WebSocket wire shape produced for a given
  input, or which requests are rejected, other than to correct a
  demonstrated deviation from the A2A specification.

A specification correction is the one class of behaviour change that may
ship in a patch release: when the SDK is shown, by the official TCK or ITK or
by a reference SDK, to deviate from the published A2A specification, the fix
lands in the next release of any kind and the changelog says which
requirement it corrects.

## 3. How a breaking change is introduced

1. **Deprecate first.** The old item stays for at least one minor release
   with `#[deprecated(since = "X.Y.0", note = "...")]` pointing at the
   replacement, so a downstream build gets a warning with a fix in it before
   it gets an error. Removal happens no earlier than the following minor.
2. **Batch.** Breaking changes are collected and shipped together, at most
   one breaking minor per calendar month, rather than one per change. A fix
   that does not break anything ships whenever it is ready.

   **Exception: fixes that cannot wait.** When a release carries a fix for a
   defect adopters are hitting now — data loss, a wedged task, a security or
   interoperability failure — and the fix needs a breaking change, it may
   ship inside the same month. Its `CHANGELOG.md` section then says so in a
   line of its own, `**Cadence exception:** <why it cannot wait>`, which the
   GitHub release notes carry. The release workflow accepts a same-month
   breaking release only with that line and a reason, so the exception is a
   stated decision rather than a skipped check. It relaxes the calendar only:
   a breaking change still never ships in a patch release (§2).
3. **Label.** Every breaking change is listed in `CHANGELOG.md` under a
   `### Breaking Changes` heading for that release, with the migration in the same
   entry. The GitHub release notes are extracted from that section.
4. **Prove it.** CI runs `cargo-semver-checks` against the previous release
   on every pull request. A finding on a change that is meant to be
   compatible is a bug in the change; a finding on a deliberate break is
   acknowledged in the PR and lands only in a minor release.

The exception to step 1 is a security fix that cannot be made without
removing an unsafe surface; those are documented as such.

## 4. What is designed to stay compatible

- **The twelve server extension traits** (`AgentExecutor`, `TaskStore`,
  `PushConfigStore`, `PushSender`, `ServerInterceptor`, `TenantResolver`,
  `Metrics`, `Dispatcher`, `AgentCardProducer`, `RateLimitCounter` and the two
  event-queue traits) are unsealed and stay unsealed. New methods are added
  with default implementations so external implementations keep compiling; the
  rules for doing that are in
  [CONTRIBUTING.md](CONTRIBUTING.md#extending-a-public-trait).
- **Protocol enums, and the forty wire structs,** are `#[non_exhaustive]`, so
  a new variant or field from a specification revision is a patch-level
  addition. The forty are the fourteen protocol objects (`AgentCard`,
  `AgentSkill`, `AgentInterface`, `AgentProvider`, `AgentExtension`,
  `AgentCapabilities`, `Message`, `Part`, `Task`, `TaskStatus`, `Artifact`,
  `TaskStatusUpdateEvent`, `TaskArtifactUpdateEvent`,
  `TaskPushNotificationConfig`) and the other 26 (the method parameters and
  responses, the security schemes and flows, `AuthenticationInfo`,
  `StringList`, `SecurityRequirement`, `AgentCardSignature`); each is built
  with `new` and `with_*`. Until 0.16.0 this paragraph said all of them were
  marked, and 39 of the 40 were not (audit G-10).
  The three deliberate exceptions among the enums and result types are
  closed sets fixed by their underlying standards — `ApiKeyLocation` (OpenAPI's
  header/query/cookie), `JsonRpcResponse` (JSON-RPC 2.0's result/error) and
  `JsonRpcRequestId` (JSON-RPC 2.0's absent/null/value id states) — and stay
  exhaustive so consumers can match them completely.
- **The configuration structs** (`HandlerLimits`, `DispatchConfig`,
  `CorsConfig`, `GrpcConfig`, `CacheConfig`, `PushRetryPolicy`,
  `RateLimitConfig`, `TaskStoreConfig`, `TenantStoreConfig`,
  `PerTenantConfig`, `TenantLimits`, `ServeConfig`, `RetentionPolicy`;
  `ClientConfig`, `RetryPolicy`, `WebSocketTransportConfig`,
  `GrpcTransportConfig`) are `#[non_exhaustive]` with `Default` (or a
  documented constructor) and a `with_*` setter per field, so a new option on
  any of them is additive. Until `0.12.0` most of them were exhaustive and
  adding a field was a breaking change under §2; that conversion was the bulk
  of the `0.12.0` breaking batch, and this exception no longer exists.

  `RetentionPolicy` was missed by that conversion and this list claimed
  otherwise until 2026-09-20 — the claim was found by needing to add a field
  to it, which is the only way an omission from a list of things that are
  *already done* ever gets found. `PurgeReport` is marked for the same reason:
  it is a report rather than a configuration struct, but a sweep that learns
  to count something new should not be a breaking change, and `0.13.0`'s own
  breaking list already carries one renamed field of it.
- **Feature flags** are additive: enabling a feature never removes or changes
  an API that is available without it.

## 5. Minimum supported Rust version

The MSRV is part of the public API. It is raised only in a minor release,
only for a language or standard-library feature that earns it or to adopt a
new major version of a direct dependency, and the release notes say which.
It is never raised because a transitive dependency moved: with the
edition-2024 resolver, Cargo selects dependency versions compatible with the
declared `rust-version`, and CI builds the workspace on that exact
toolchain. (The direct-dependency case was added on 2026-10-23, for 0.15.0,
which raises the MSRV from 1.88 to 1.94 to take `sqlx` 0.9; folding that
into the release that already breaks the API spares integrators a second
breaking release later.)

The current MSRV is in the workspace `Cargo.toml` (`rust-version`) and the
README badge, which CI keeps consistent.

## 6. What is explicitly not covered

- Anything under `examples/`, `benches/`, `tck/`, `itk/` or `book-tests/`:
  those are not published crates.
- `bindings/a2a-protocol-slimrpc`. This bullet used to lump the binding in with
  the line above as "not a published crate", which is not why it is excluded:
  it *is* publishable, [`RELEASING.md`](RELEASING.md) documents how to publish
  it, and the book tells readers to depend on it. It is outside this guarantee
  because it is versioned independently and has not earned the guarantee — not
  because it cannot be published. (Separately, and as that document records
  with the evidence, it has in fact never been published to crates.io yet.)
- The `--no-default-features` build of the client without any TLS feature,
  which exists for tests and proxies and is documented as such.
- Types re-exported from dependencies (`tonic`, `hyper`, `rustls`,
  `opentelemetry`, `sqlx`): their stability is theirs. A major bump of such
  a dependency that leaks into a public signature is a breaking change of
  this crate and is treated as §3 describes. The same holds for a trait of a
  dependency that a public type implements: the client's `EventStream`
  implements `futures_core::Stream` from `futures-core` 0.3 (since 0.16.0,
  audit G-12), so a `futures-core` 0.4 would be a breaking change of the
  client.

## 7. The path to 1.0

`1.0` is cut when all of the following hold for two consecutive minor
releases:

- No breaking change shipped, and none is pending in `ROADMAP.md`.
- The official TCK reports no MUST failure outside the baselined,
  upstream-acknowledged rows, and the nightly ITK run against every peer
  SDK is green or its failures are attributed upstream.
- `cargo-semver-checks` runs on all published crates with all features.
- The MSRV has been stable for at least six months.

At `1.0` the rules above tighten in the SemVer-defined way: breaking changes
require a major release, and the deprecation window in §3 becomes two minor
releases.
