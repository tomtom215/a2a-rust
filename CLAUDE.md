<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Working in `a2a-rust`

Concise guide for contributors and coding assistants working on this Rust workspace.

## Standard Verification

Run standard Cargo tooling directly (or via `cargo nextest` when installed):

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo test --doc --workspace --all-features
cargo doc --workspace --no-deps --all-features
```

- For PostgreSQL-backed store changes, run the `#[ignore]`-gated suites in `a2a-protocol-server` against a live PostgreSQL instance (`A2A_TEST_POSTGRES_URL`).
- For proto or generated type changes, verify with `./scripts/check_proto_copies.sh` and `cargo run --locked --manifest-path tools/a2a-codegen/Cargo.toml -- --check`.

## Distributed State & Security Bar

Changes to shared state (claims, leases, task status, event logs, WAL/audit journals, outboxes, retries) must be verified for:
- Concurrency and interleavings via deterministic tests (never sleep-based flakiness).
- Ownership/fencing, crashes/restarts at every boundary, recovery, and persisted-state migrations.
- Multi-tenant and caller isolation, fail-closed security/privacy defaults, resource bounds, and observability.

For bug fixes and security regressions, write a failing regression test first, confirm it fails before the fix, and verify it passes after.

## Commits & Pull Requests

- Work on feature branches off `main`; never commit directly to `main`.
- Do not fabricate human authorship or `Signed-off-by` DCO trailers on behalf of a maintainer. Human reviewers certify and sign off commits under `./DCO` (see `PROVENANCE.md` and `CONTRIBUTING.md`).
- Disclose AI assistance in pull request descriptions.
- Do not open pull requests, push, publish crates, tag releases, or modify repository settings unless explicitly requested by the maintainer.
- Never weaken, skip, or loosen a test or assertion to make CI pass, and never report an unrun check as passed.
