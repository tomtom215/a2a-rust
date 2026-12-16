<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Upgrading Between Minor Versions

This chapter is the migration guide the changelog is not. For each minor
boundary that broke something, or deprecated something you may use, it names
what breaks, shows the code before and after, and says when the fix is a
rename and when it is not. Every Rust "after" block in the chapter is compiled
against the current crates by `a2a-book-tests`; the "before" blocks are fenced
as `text` because they no longer compile, which is the point.

The newest minor boundary covered is 0.16 → 0.17, whose breaking section is under
`## [Unreleased]` in
[CHANGELOG.md](https://github.com/tomtom215/a2a-rust/blob/main/CHANGELOG.md).
A test, `book-tests/tests/upgrading_guide.rs`, fails when the changelog calls a
release from 0.7 on breaking and this page has no `## X.Y → X.Z` section for
its boundary (A2A v1.0.1 §1.4: migration guidance MUST be provided when
introducing major breaking changes).

## Which page do I need

Start at the boundary you are on and read every page up to the version you
are moving to. Each section below says in a few lines what breaks and links
to the page with the migrations.

| You are on | Read |
|---|---|
| 0.16.x | [0.16 → 0.17](#016--017) |
| 0.15.x | [0.15 → 0.16](#015--016), then the above |
| 0.14.x | [0.14 → 0.15](#014--015), then the above |
| 0.13.x | [0.13 → 0.14](#013--014), then the above |
| 0.12.x | [0.12 → 0.13](#012--013), then the above |
| 0.11.x | [0.11 → 0.12](#011--012), then the above |
| 0.10.x | [0.10 → 0.11](#010--011), then the above |
| 0.9.x | [0.9 → 0.10](#09--010), then the above |
| 0.8.x | [0.8 → 0.9](#08--09), then the above |
| 0.7.x | [0.7 → 0.8](#07--08), then the above |
| 0.6.x | [0.6 → 0.7](#06--07), then the above |
| older | [Older boundaries](#older-boundaries) |

### Patch releases with something to do

A patch such as 0.14.1 breaks no API, so it has no section of its own. Two
patches still ask something of some deployments:

- **0.14.1** is a security fix with one migration: `PathSegmentTenantResolver`
  reads only the request URL, so on gRPC — and, from 0.14.1 through 0.16, on
  the Axum adapter, which carried no tenant in the URL — it resolved none, and
  the request was served from the default tenant or, under
  `require_resolved_tenant()`, refused. Use `BearerTokenTenantResolver`, or
  `HeaderTenantResolver` behind a proxy that sets the header and strips any
  inbound copy; the `[0.14.1]` entry in CHANGELOG.md has the advisory. (From
  0.17, `A2aRouter` / `RestRouter` mounts `/{tenant}/...` and
  `/tenants/{tenant}/...` routes and sets `:path` from the real URI, so
  `PathSegmentTenantResolver` works on Axum as well; only gRPC still carries no
  tenant in the URL.)
- **There is no 0.15.1.** Its planned `Telemetry` behaviour changes shipped in
  0.16.0; see
  [the 0.15 to 0.16 guide](./upgrading/0.15-to-0.16.md#telemetry-installs-a-subscriber-and-reads-the-proxy-variables).

## The policy

[STABILITY.md](https://github.com/tomtom215/a2a-rust/blob/main/STABILITY.md)
is the commitment. What it says, condensed:

- **SemVer 2.0.0, in the `0.y.z` sense.** A minor release may contain
  breaking changes; a patch release may not. The eleven publishable lockstep
  crates (`a2a-protocol-types`, `-extensions`, `-net`, `-telemetry`, `-client`,
  `-server`, `a2a-audit`, `a2a-swarm`, `a2a-tool-loop`, `a2a-skills`, and
  `a2a-protocol-sdk`) are versioned in lockstep and released together, so you
  bump every one you name in `Cargo.toml` at once.
- **What counts as breaking:** whatever `cargo-semver-checks` says, plus any
  change to the JSON, gRPC or WebSocket bytes produced for a given input, or
  to which requests are rejected. Removing or renaming a public item, adding a
  required trait method, adding a variant or field to something that is not
  `#[non_exhaustive]`, raising the MSRV, and changing what a default feature
  enables are all minor bumps, never patches.
- **The one patch-level exception:** a correction to a demonstrated
  deviation from the A2A specification, shown by the official TCK, the ITK or
  a reference SDK. The changelog entry names the requirement it corrects.
- **Deprecate first.** The old item stays for at least one minor release with
  `#[deprecated(since = "X.Y.0", note = "...")]` pointing at the replacement.
  Removal is no earlier than the following minor. The exception is a security
  fix that cannot be made without removing an unsafe surface.
- **Batch.** At most one breaking minor per calendar month, unless the
  release's changelog section carries a `**Cadence exception:**` line giving a
  reason it cannot wait (0.14.0 does). Non-breaking fixes ship whenever they
  are ready.
- **Label.** Every breaking change is listed under a `### Breaking Changes`
  heading for that release, with the migration in the same entry. The GitHub
  release notes are extracted from that section.
- **Prove it.** CI runs `cargo-semver-checks` against the previous release on
  every pull request. A finding on a change meant to be compatible is a bug in
  the change.
- **The MSRV is part of the API.** Raised only in a minor, only for a language
  or standard-library feature that earns it or to adopt a new major version of
  a direct dependency (0.15.0: 1.88 to 1.94, for `sqlx` 0.9), and never
  because a transitive dependency moved.
- **1.0 is cut** when two consecutive minors ship with no breaking change and
  none pending in `ROADMAP.md`; the official TCK reports no MUST failure
  outside the baselined, upstream-acknowledged rows; `cargo-semver-checks`
  runs on all published crates with all features; and the MSRV has been
  stable for six months. At 1.0 the deprecation window becomes two minors.

### How to read a release's breaking section

Open the release's `## [x.y.z]` heading in `CHANGELOG.md` and look for the
`### Breaking Changes` heading first. It is the first subsection when it
exists, and each bullet carries its own migration. Three things to know
about the older entries, because the heading was not always spelled the same
way:

- **0.9.0** used `### Breaking` rather than `### Breaking Changes`.
- **0.11.0** has no breaking heading at all. Its three breaking changes are
  wire-format corrections under `### Changed`, each prefixed
  **BREAKING (wire format)**, because they change bytes on the wire without
  changing any Rust signature — which is exactly the class of change
  `cargo-semver-checks` cannot see.
- **0.8.0** put its breaking changes under `### Removed` (three scheduled
  deletions) and `### Changed` (two wire-format changes), with a `WARNING`
  admonition at the top for the one that can cause an outage.

From 0.12.0 onward, every breaking change is under `### Breaking Changes`,
including ones also listed elsewhere; the 0.12.0 and 0.13.0 sections do this.

## How to check your own code

**If you publish a library that re-exports or wraps these crates,** run
[`cargo-semver-checks`](https://github.com/obi1kenobi/cargo-semver-checks)
on *your* crate after bumping the dependency:

```bash
cargo install cargo-semver-checks --locked
cargo semver-checks
```

It reports which of your public items changed shape because a type you
re-export changed shape. It is the tool this project's CI uses on its own
crates.

**If you are building an application,** `cargo-semver-checks` has nothing to
say to you: it compares API surfaces, and an application has none. The honest
tool is the compiler, then your tests:

1. Bump every `a2a-protocol-*` crate you depend on to the same version in `Cargo.toml`.
2. `cargo build --all-targets`. A change to a signature, a field or a type
   that your code names is a compile error; fix those from the section for
   your boundary. A change of behaviour, value or wire format compiles
   silently (the `TaskState` discriminants, a status code, a stricter check),
   so read the whole section for your boundary, not only the errors.
3. `cargo build` again and read the **warnings**. Deprecations arrive as
   warnings one minor before they become errors, and each note names the
   replacement. `#![deny(deprecated)]` in your crate root turns them into
   errors if you would rather deal with them now.
4. `cargo test`. The wire-format changes (0.8's card shape, 0.11's status
   codes and push `Content-Type`) do not touch the compiler at all; only a
   test that asserts the old bytes, or a peer that does, will notice.
5. If a gateway, WAF or proxy sits in front of your agent, check its rules
   against the wire-format items for your boundary. They are the ones that
   fail outside your process.

### What makes future additions non-breaking

Two conventions in these crates decide whether a new field costs you a
compile error:

- A struct marked `#[non_exhaustive]` cannot be built with a struct literal
  from outside its crate — not even with `..Default::default()`. You build it
  from `::new(...)` or `Default::default()` and set fields with `with_*`
  methods. When such a struct gains a field, your code does not change.
  `GrpcTransportConfig` became one in 0.12; `ServeConfig` already was.
- Both configuration structs and the protocol's wire types now follow this
  rule: STABILITY.md §4 lists the seventeen configuration structs marked
  `#[non_exhaustive]` (in 0.12 and 0.13) and all forty spec wire structs in
  `a2a-protocol-types` (`AgentCard`, `Task`, `Message`, `Part`, `Artifact`,
  method params and responses, security schemes, and flows), which became
  `#[non_exhaustive]` in 0.16 (`E0639` on any external struct literal).
- For the few remaining exhaustive helper structs outside those sets, a struct
  literal that names every field breaks if a field is added, whereas
  `..Default::default()` or constructor/setter helpers keep compiling.

So the habit that costs nothing today and saves a compile error later: build
configuration and protocol wire types with `::new(...)` / `Default::default()`
and `with_*` setters, and never rely on exhaustive struct literals. Every
setter on this page exists in the current source.

Enums follow the same rule: `ClientError`, and the protocol enums that can
grow with the specification, are `#[non_exhaustive]`, so a `match` on one
already carries a wildcard arm and a new variant does not break it.

## 0.16 → 0.17

0.17.0 carries both compile-time API and feature-default breaks — extracting
thirteen extension modules and `TaskFailureExt` into `a2a-protocol-extensions`,
adding standalone `a2a-protocol-telemetry`, and making `otlp` opt-in on
`a2a-protocol-sdk` — and silent runtime, security, wire, and persistence
changes: fail-closed security defaults across server and client, fail-closed
`max_context_locks`, stricter deployment profiles, hard push-outbox quotas,
SQL migrations 10–13 and 64-shard PostgreSQL `LISTEN`/`NOTIFY`, an offline
upgrade requirement, `LEASE_GROUP_EXTENSION_URI` on pre-signed cards, `_OTHER`
metric cardinality caps, JSON-RPC/REST conformance fixes, and fail-open
`EventStream`. [Upgrading from 0.16 to 0.17](./upgrading/0.16-to-0.17.md) has:

- [Control-plane extensions moved to `a2a-protocol-extensions`](./upgrading/0.16-to-0.17.md#control-plane-extensions-moved-to-a2a-protocol-extensions)
- [`otlp` is opt-in on `a2a-protocol-sdk`, and `a2a-protocol-telemetry` is standalone](./upgrading/0.16-to-0.17.md#otlp-is-opt-in-on-a2a-protocol-sdk-and-a2a-protocol-telemetry-is-standalone)
- [Fail-closed security defaults on server and client](./upgrading/0.16-to-0.17.md#fail-closed-security-defaults-on-server-and-client)
- [One version of durable writers at a time](./upgrading/0.16-to-0.17.md#one-version-of-durable-writers-at-a-time)
- [The deployment profiles refuse more at `build()`](./upgrading/0.16-to-0.17.md#the-deployment-profiles-refuse-more-at-build)
- [Signed agent cards with bundled lease stores must declare lease groups](./upgrading/0.16-to-0.17.md#signed-agent-cards-with-bundled-lease-stores-must-declare-lease-groups)
- [What a running server answers differently](./upgrading/0.16-to-0.17.md#what-a-running-server-answers-differently)
- [What the client does differently](./upgrading/0.16-to-0.17.md#what-the-client-does-differently)
- [Observability, rate limiting, and protocol version negotiation](./upgrading/0.16-to-0.17.md#observability-rate-limiting-and-protocol-version-negotiation)

## 0.15 → 0.16

0.16.0 makes all forty protocol wire structs `#[non_exhaustive]`, changes
`RequestContext.context_id` to `ContextId`, enables `tls-rustls` by default in
`a2a-protocol-server`, removes `sign_agent_card`, hashes default
`BearerTokenTenantResolver` tenant keys, and tightens WebSocket origins,
`JwtValidator`, internal error redaction, outbound proxy/CA handling,
`Telemetry`, signed cards (`LINEAGE_EXTENSION_URI`), alert rules,
`ModelError::RateLimited`, and client `1.0`-only selection plus signed
extended-card verification. [Upgrading from 0.15 to 0.16](./upgrading/0.15-to-0.16.md)
has:

- [The WebSocket listener refuses browsers by default](./upgrading/0.15-to-0.16.md#the-websocket-listener-refuses-browsers-by-default)
- [A `JwtValidator` checks `iss` and `aud` by default](./upgrading/0.15-to-0.16.md#a-jwtvalidator-checks-iss-and-aud-by-default)
- [An internal error's text is withheld from callers](./upgrading/0.15-to-0.16.md#an-internal-errors-text-is-withheld-from-callers)
- [Configuration errors have a variant of their own](./upgrading/0.15-to-0.16.md#configuration-errors-have-a-variant-of-their-own)
- [`ServeReport` is `#[must_use]`](./upgrading/0.15-to-0.16.md#servereport-is-must_use)
- [TLS configuration types (client)](./upgrading/0.15-to-0.16.md#tls-configuration-types-client)
- [`fetch_jwks` no longer sends the card fetch's headers](./upgrading/0.15-to-0.16.md#fetch_jwks-no-longer-sends-the-card-fetchs-headers)
- [The server's outbound HTTP follows the proxy and CA variables](./upgrading/0.15-to-0.16.md#the-servers-outbound-http-follows-the-proxy-and-ca-variables)
- [Protocol structs are `#[non_exhaustive]`](./upgrading/0.15-to-0.16.md#protocol-structs-are-non_exhaustive)
- [`RequestContext.context_id` is a `ContextId`](./upgrading/0.15-to-0.16.md#requestcontextcontext_id-is-a-contextid)
- [`AgentCard::new` declares streaming](./upgrading/0.15-to-0.16.md#agentcardnew-declares-streaming)
- [`tls-rustls` is on by default in the server crate](./upgrading/0.15-to-0.16.md#tls-rustls-is-on-by-default-in-the-server-crate)
- [`sign_agent_card` is removed](./upgrading/0.15-to-0.16.md#sign_agent_card-is-removed)
- [`Telemetry` installs a subscriber and reads the proxy variables](./upgrading/0.15-to-0.16.md#telemetry-installs-a-subscriber-and-reads-the-proxy-variables)
- [The default bearer-token tenant is a digest, not the token](./upgrading/0.15-to-0.16.md#the-default-bearer-token-tenant-is-a-digest-not-the-token)
- [Every card declares the lineage extension, and a halt can name one job](./upgrading/0.15-to-0.16.md#every-card-declares-the-lineage-extension-and-a-halt-can-name-one-job)
- [The shipped alert rules no longer count a caller's mistake](./upgrading/0.15-to-0.16.md#the-shipped-alert-rules-no-longer-count-a-callers-mistake)
- [A 429 from `OpenAiChatModel` is `ModelError::RateLimited`](./upgrading/0.15-to-0.16.md#a-429-from-openaichatmodel-is-modelerrorratelimited)
- [A client selects only `1.0` interfaces, and verifies a signed card's extended card](./upgrading/0.15-to-0.16.md#a-client-selects-only-10-interfaces-and-verifies-a-signed-cards-extended-card)
- [Names deprecated in 0.16](./upgrading/0.15-to-0.16.md#names-deprecated-in-016)

## 0.14 → 0.15

0.15.0 aligns wire behavior, authentication, card validation, streaming, and
telemetry with A2A v1.0.1 and updates `sqlx` (0.9) and OpenTelemetry (0.33).
A toolchain older than Rust 1.94 no longer builds it.
[Upgrading from 0.14 to 0.15](./upgrading/0.14-to-0.15.md) covers:

- [Toolchain and dependencies](./upgrading/0.14-to-0.15.md#toolchain-and-dependencies)
- [Telemetry, dashboards, and alerts](./upgrading/0.14-to-0.15.md#telemetry-dashboards-and-alerts)
- [Agent cards and signing](./upgrading/0.14-to-0.15.md#agent-cards-and-signing)
- [Authentication and caller isolation](./upgrading/0.14-to-0.15.md#authentication-and-caller-isolation)
- [Stores and tenants](./upgrading/0.14-to-0.15.md#stores-and-tenants)
- [Client](./upgrading/0.14-to-0.15.md#client)
- [Wire format and bindings](./upgrading/0.14-to-0.15.md#wire-format-and-bindings)
- [Push notifications](./upgrading/0.14-to-0.15.md#push-notifications)
- [Streams, executors, and Rust API](./upgrading/0.14-to-0.15.md#streams-executors-and-rust-api)

## 0.13 → 0.14

0.14.0 enables `tracing` by default, removes `tls-rustls` from SDK
`default-features = false`, aligns disconnect and gRPC auth status codes,
enforces major version `1` card selection, drains tasks before connections on
shutdown, and locks terminal task transitions. See
[Earlier Releases: 0.13 → 0.14](./upgrading/pre-0.14.md#013--014).

## 0.12 → 0.13

0.13.0 introduces the append-only event log, marks `RequestContext` and
retention/idempotency types `#[non_exhaustive]`, changes
`EventQueueReader::read` to yield `StreamEvent`, renames
`PurgeReport::orphan_rows_deleted`, and enforces signed-card immutability. See
[Earlier Releases: 0.12 → 0.13](./upgrading/pre-0.14.md#012--013).

## 0.11 → 0.12

0.12.0 marks fifteen public configuration structs `#[non_exhaustive]` and adds
per-artifact, push-config, and pending-WebSocket request limits. See
[Earlier Releases: 0.11 → 0.12](./upgrading/pre-0.14.md#011--012).

## 0.10 → 0.11

0.11.0 aligns six §5.4 error mappings, sets push webhook `Content-Type` to
`application/a2a+json`, and recommends advertising `WEBSOCKET_BINDING_URI`. See
[Earlier Releases: 0.10 → 0.11](./upgrading/pre-0.14.md#010--011).

## 0.9 → 0.10

0.10.0 deprecates `TenantLimits::max_stored_tasks`. See
[Earlier Releases: 0.9 → 0.10](./upgrading/pre-0.14.md#09--010).

## 0.8 → 0.9

0.9.0 defaults `executor_timeout` to 1 hour and returns `ShutdownReport` from
`shutdown()`. See
[Earlier Releases: 0.8 → 0.9](./upgrading/pre-0.14.md#08--09).

## 0.7 → 0.8

0.8.0 removes `grpc-legacy-json`, removes deprecated write-timeout setters and
the bare `a2a-notification-token` CORS header, and adopts the v1.0 Agent Card
`supportedInterfaces` / `securitySchemes` wire shape. See
[Earlier Releases: 0.7 → 0.8](./upgrading/pre-0.14.md#07--08).

## 0.6 → 0.7

0.7.0 introduces three-state `JsonRpcRequestId`, makes `credentials` and
`TaskPushNotificationConfig::task_id` optional, and tightens deserialization.
See [Earlier Releases: 0.6 → 0.7](./upgrading/pre-0.14.md#06--07).

## Older boundaries

Before 0.7 the changelog's own `Breaking Changes` sections are the migration
guidance. See [Earlier Releases: Before 0.7](./upgrading/pre-0.14.md#before-07).
