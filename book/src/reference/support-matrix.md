<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Support matrix

What release 0.17 supports, how far each part is qualified, and for how long. Each entry names the file it is read from,
so it can be checked again. Where something is outside the guarantee, this page says so; the full policy is in
[`STABILITY.md`](https://github.com/tomtom215/a2a-rust/blob/main/STABILITY.md) and
[`SECURITY.md`](https://github.com/tomtom215/a2a-rust/blob/main/SECURITY.md).

## Products

| Product | Version | Status | Source |
|---|---|---|---|
| `a2a-protocol-types`, `a2a-protocol-net`, `a2a-protocol-client`, `a2a-protocol-server`, `a2a-protocol-sdk` | 0.17.0 | Supported, under `STABILITY.md`'s guarantee; `a2a-protocol-net` is first published with 0.17.0 and has no earlier version to stay compatible with | each crate's `Cargo.toml` |
| `a2a-protocol-discovery` (mDNS discovery) | 0.17.0 | **Not published** (`publish = false`); two of its macOS tests failed on `main` on 2026-11-13; the row was closed on 2026-11-26 because they did not recur, and the cause was not found (register row `CI1`, COR-12) | `crates/a2a-protocol-discovery/Cargo.toml` |
| `a2a-protocol-slimrpc` (SLIMRPC binding) | 0.7.0 | **Preview.** Versioned on its own and outside the stability guarantee; publishable, never yet published, and not published with 0.17.0 (the maintainer's decision of 2026-12-05, register row X-16) | `bindings/a2a-protocol-slimrpc/Cargo.toml`, `STABILITY.md` §6 |
| `a2a` CLI (`tools/a2a-cli`) | 0.17.0 | **Preview.** Not a published crate; release binaries are built only when the maintainer sets `PUBLISH_CLI_BINARIES` | `tools/a2a-cli/Cargo.toml`, `packaging/README.md` |
| Examples, benchmarks, `tck/`, `itk/`, `book-tests/` | — | Not products | `STABILITY.md` §6 |

## Protocol and bindings

| | Supported | Graded by |
|---|---|---|
| A2A specification | v1.0.1; protocol version `1.0` | [Conformance Statement](./conformance-statement.md) |
| JSON-RPC 2.0 over HTTP (§9) | Yes | Official TCK, ACTS, in-repo `a2a-tck` |
| gRPC (§10), feature `grpc` | Yes | Official TCK, ACTS, in-repo `a2a-tck` |
| HTTP+JSON (§11) | Yes | Official TCK, ACTS, in-repo `a2a-tck` |
| WebSocket (this SDK's custom binding), feature `websocket` | Yes | In-repo `a2a-tck` and cross-binding equivalence only |
| SLIMRPC | Preview (above) | Its own tests |

## Rust

| | Value | Source |
|---|---|---|
| Minimum supported Rust version | 1.94 | workspace `Cargo.toml` (`rust-version`) |
| CI test matrix | `stable` on Linux, macOS and Windows; `1.94` on Linux | `.github/workflows/ci.yml`, job `test` (its matrix excludes `1.94` on macOS and Windows) |
| Edition | 2024 | workspace `Cargo.toml` |

The minimum supported Rust version is raised only in a minor release, for a reason the release notes give
(`STABILITY.md` §5).

## Features of the published crates

Feature flags are additive: enabling one never removes an API (`STABILITY.md` §4). Each published crate's features are
listed in its `Cargo.toml` and in [Feature Flags](../getting-started/installation.md#feature-flags); CI builds and lints every one of
them alone (`ci.yml`, job `features`, cargo-hack `--each-feature`).

| Crate | Default features |
|---|---|
| `a2a-protocol-server` | `tracing`, `otel`, `tls-rustls` |
| `a2a-protocol-sdk` | `tls-rustls`, `tracing`, `otel`, `otlp`, `webhook` |

The tool loop (`tool-loop`) and skills (`skills`) are optional features of the server and the SDK, under the same
guarantee as the rest of the crate.

## Databases

| Store | Supported | Schema | Qualified on |
|---|---|---|---|
| In memory | Yes, for `Profile::LocalDevelopment`; not durable | — | every test run |
| SQLite, feature `sqlite` | Yes, one process per database file | Task store: version 10 in 0.17 (9 in 0.16, 8 in 0.15), recorded in the file's `schema_versions` table when opened with `with_migrations`; the other SQLite stores create or extend their tables in place | `sqlx` 0.9.1 with `libsqlite3-sys` 0.40.0 (`Cargo.lock`) |
| PostgreSQL, feature `postgres` | Yes, shared by replicas | Task store: version 10 in 0.17 (9 in 0.16, 7 in 0.15), recorded in `schema_versions` when opened with `with_migrations`; the other PostgreSQL stores create or extend their tables in place | PostgreSQL 16, 18 and 19 in CI (`ci.yml`, job `test-postgres`, one run per version); 18 in every other job that needs a database. 15 and 17 are not tested in CI (17 ran in the live scripts of 2026-11-14) |

`deny.toml` carries no advisory waiver for the SQLite stores since 2026-11-26: `sqlx` 0.9.1 allows `libsqlite3-sys`
0.40, and the `sqlite` feature requires 0.39 or later, outside RUSTSEC-2026-0459. Release 0.16.0 and earlier pin 0.37.

## Sealed formats

These are what an upgrade must keep reading. Each carries its version. They are sealed by a `ContentCipher`: the bundled
one is `Aes256GcmCipher` (AES-256-GCM), and a cipher of your own can stand in its place.

| What is sealed | Stored as | Source |
|---|---|---|
| Task content (`EncryptedTaskStore`) | a `data` part `{"sealedPart": {"v": 1, "c": …}}` with media type `application/vnd.a2a-rust.sealed-part+json`, bound to the context `["a2a-sealed-part/v1", …]` | `store/encrypted/seal.rs` |
| Push-config secrets, push-outbox bodies | `a2a-sealed:v1:<base64>` | `push/cipher.rs`, `push/outbox/body.rs` |
| What audit records say about people (`AuditLog::with_privacy`) | `a2a-sealed:v1:<sid>:…`, one key per person | `audit/store.rs` (`SEALED_VALUE_PREFIX`, `sid_marker`) |
| A tool loop's journal checkpoint (`ToolLoop::with_journal_cipher`) | `a2a-sealed-run:v1:…` | `tool_loop/journal/mod.rs` (`SEALED_CHECKPOINT_PREFIX`) |
| Audit chain hashes (not sealed; the chain's integrity) | `sha256:<hex>` | `a2a-protocol-types/src/audit/record.rs` |

## Upgrades

| From | To | Status | Evidence |
|---|---|---|---|
| 0.16 | 0.17, code | Every break named in the upgrade guide; `cargo-semver-checks` reports no Rust API break against 0.16.0 | [Upgrading from 0.16 to 0.17](./upgrading/0.16-to-0.17.md) |
| 0.16 | 0.17, SQLite and PostgreSQL data | Supported **offline** only: every 0.16 writer stopped, a backup, then 0.17 ([Operations](../deployment/operations.md#upgrade-from-016-to-017)). Migration 10 and the in-place changes are tested by replaying 0.16's own statements against the new columns, and the procedure was rehearsed once with SQLite and PostgreSQL 16 databases the 0.16.0 crates wrote, using plain stores with tasks shared across callers (tenant-aware and encrypted stores, isolated callers' leases, halt stores and audit chains **not rehearsed**). Rollback: restore the backup; 0.16 running on 0.17's schema is **not qualified** | `store/lease/tests/generation_upgrade.rs`, `tests/idempotency_fingerprint.rs` |
| 0.16 and 0.17 side by side on one database (a rolling upgrade), SQLite or PostgreSQL | | **Not supported** (the maintainer's decision of 2026-12-05): a 0.16 replica does not fence its lease takeovers or bind its idempotency keys to the request | [Upgrading from 0.16 to 0.17](./upgrading/0.16-to-0.17.md#one-version-of-durable-writers-at-a-time) |
| 0.15 | 0.16, code | Every API break named in the upgrade guide | [`migration-inventory.md`](https://github.com/tomtom215/a2a-rust/blob/main/docs/audits/2026-11-13-adversarial-review/migration-inventory.md) §1 to §3 |
| 0.15 | 0.16, SQLite data, and back | Rehearsed: task and privacy-sealed audit files written by one version, read and appended by the other, both ways | same, §4 |
| 0.15 | 0.16, PostgreSQL data | Tasks: carried across in the rolling-upgrade run below (a task 0.15 parked continued on 0.16 with its artifacts). Audit, push-config and the other stores: **not rehearsed**. Rollback: **not rehearsed** | [Running More Than One Replica](../deployment/horizontal-scaling.md#upgrading-a-fleet-from-015-to-016) |
| 0.15 and 0.16 side by side on PostgreSQL (a rolling upgrade) | | Supported: the database keeps old and new replicas off each other's turns (migration 9). Measured against a real 0.15.0 replica on PostgreSQL 17 on 2026-10-28 and again on 2026-11-14 ([Qualification Matrix](./qualification-matrix.md#rolling-upgrade)), and replayed with 0.15's own statements by `tests/turn_claims/upgrade.rs`. Not covered: two 0.15 replicas on one task, as in 0.15; a job halt before every replica runs 0.16 | same |
| 0.15 and 0.16 side by side on one SQLite file | | **Not supported**: replace the processes together | same |
| Older than 0.16 | 0.17 | Through each release's upgrade guide, one at a time | [Upgrading](./upgrading.md) |

## How long a line is supported

A minor line is supported while it is the newest: security fixes ship as a patch of the current line, and the day the
next minor line is published the previous one stops receiving fixes. There is no overlap window and no long-term-support
line. With 0.17.0 published, 0.17.x is the supported line and 0.16.x stops; the release workflow refuses a
tag whose `SECURITY.md` does not list the line being released. (`SECURITY.md`, "Supported Versions".)
