<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Contributing to a2a-rust

Thank you for contributing! Please open an issue before starting large design changes (see [`GOVERNANCE.md`](GOVERNANCE.md)), and report security vulnerabilities privately via [`SECURITY.md`](SECURITY.md) rather than a public issue or PR.

## Developer Certificate of Origin (DCO)

Every commit must be signed off under [DCO 1.1](DCO) by a human git author whose `Signed-off-by:` name and email match the commit author:

```sh
git config user.name  "Your Name"
git config user.email "your.email@example.com"
git commit -s -m "your concise summary"
```

AI coding assistants are welcome — see [`PROVENANCE.md`](PROVENANCE.md). Commit as yourself (never as a tool/bot author), sign off only on code you have reviewed and understand, and mention AI assistance in your PR description. CI enforces DCO via `scripts/check_dco.sh` in [`.github/workflows/ci.yml`](.github/workflows/ci.yml).

## Local Setup & Verification

Minimum Supported Rust Version (MSRV): **Rust 1.94** (edition 2024; `a2a-protocol-types` supports **1.88**).

```sh
# Format and lint
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings

# Documentation & doctests (warnings are denied)
RUSTDOCFLAGS="-D warnings" cargo doc --locked --workspace --no-deps --all-features
cargo test --locked --doc --workspace --all-features

# Unit & integration tests (in-memory + SQLite; PostgreSQL tests are #[ignore]d)
cargo test --locked --workspace --all-features

# Repository invariants
cargo run --locked --manifest-path tools/a2a-codegen/Cargo.toml -- --check
./scripts/check_proto_copies.sh
./scripts/check_lockfiles.sh
./scripts/check_sql_driver_isolation.sh
```

To run live PostgreSQL tests locally, set `A2A_TEST_POSTGRES_URL=postgres://postgres:postgres@localhost:5432/postgres` and pass `-- --ignored --test-threads=4`.

## Coding & Architecture Standards

- **No `unsafe`:** All workspace library crates enforce `#![forbid(unsafe_code)]`.
- **No panics in library code:** `[workspace.lints.clippy]` denies `unwrap_used`, `expect_used`, `panic`, `unreachable`, `todo`, and `unimplemented` outside tests.
- **Complete rustdoc:** Every public item requires clear documentation (`#![deny(missing_docs)]`) covering behavior, `# Errors`, `# Panics`, and `# Examples` where helpful. Keep public rustdoc timeless — never put internal ticket IDs or audit diaries in `///`/`//!` comments.
- **Standard cryptography only:** Never implement custom cryptographic primitives or wire envelopes. Use `aws-lc-rs` (default), opt-in `ring`, and `rustls`.
- **Protocol types & codegen:** Never hand-edit `crates/a2a-protocol-types/src/generated/*.rs` or committed `lf_a2a_v1.rs` / `a2a_v03.rs` files. Update `proto/` or `crates/a2a-protocol-types/codegen.toml` and regenerate with `cargo run --locked --manifest-path tools/a2a-codegen/Cargo.toml -- write`.
- **Minimal dependencies:** Every new crate dependency must pass `cargo deny check` (`deny.toml`) and keep SQL drivers isolated (`./scripts/check_sql_driver_isolation.sh`) and `crypto-ring` free of `aws-lc-rs`.

## Extending a public trait

All public extension-point traits (`AgentExecutor`, `TaskStore`, `PushConfigStore`, `PushSender`, `PushOutbox`, `ServerInterceptor`, `TenantResolver`, `Metrics`, `Dispatcher`, `AuditStore`, `HaltStore`, `LeaseStore`, `TurnClaimStore`, `AeadCipher`, etc.) are **unsealed** and must remain backward-compatible across minor releases (see [`STABILITY.md`](STABILITY.md)):

1. Give every newly added trait method a conservative default implementation so external implementations keep compiling.
2. Forward the new method through every wrapper/decorator type (`TenantAware*`, `Encrypted*`, `Audited*`, `Traced*`).
3. Verify compatibility with `cargo-semver-checks` (also run automatically in `ci.yml`).

## Pull Request Expectations

- Keep PRs focused on one cohesive change with tests covering both happy paths and edge/error cases.
- Update `CHANGELOG.md` under `[Unreleased]` for user-visible changes.
- Update `book/src/reference/configuration.md` whenever adding fields to config structs verified by `sdk_e2e::book_defaults`.
- Ensure the required `CI / gate` check in [`.github/workflows/ci.yml`](.github/workflows/ci.yml) passes.
- Maintainer release procedures live in [`docs/releasing.md`](docs/releasing.md).

## Code of Conduct & License

Participation is governed by [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md). All contributions are licensed under Apache-2.0 ([`LICENSE`](LICENSE)).
