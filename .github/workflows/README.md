<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# CI/CD Workflows

GitHub Actions workflows for the `a2a-rust` project.

## Workflows (6 Total)

All schedule times are UTC. "PRs" means pull requests targeting `main`.

| Workflow | File | Triggers | Purpose |
|---|---|---|---|
| **CI** | [`ci.yml`](ci.yml) | Push to `main`, PRs, `workflow_dispatch` | Path-filtered PR & `main` pipeline (`changes`, `checks`, `lint`, `test`, `postgres`, `conformance`, `semver`, `verification`, `deploy-obs`, `docs-check`) aggregated by **`gate`** (`CI / gate`). Docs-only PRs skip heavy Rust, PostgreSQL, and TCK jobs. |
| **Nightly** | [`nightly.yml`](nightly.yml) | Staggered daily/weekly `schedule`, `workflow_dispatch` (with `job` selector) | Pinned `a2aproject/a2a-itk` ACTS & cross-SDK traversal nightly + isolated zero-checkout `publish-metrics` job (`main`-only), Go/Python SDK interop & upstream proto drift alarm, 6-shard fuzzing (all 24 targets, dated nightly), single-compile `ci-release` soak (in-memory + multi-replica PG 18), weekly `cargo-llvm-cov` + `cargo-nextest` coverage to Codecov, floating `stable`/`nightly`/PG 16 & PG 19/standalone-example compatibility canaries, and manual-only criterion benchmarks (artifact upload only; zero `git push` to `main`). |
| **Security** | [`security.yml`](security.yml) | Push to `main`, weekly Tue 04:13, `workflow_dispatch` | CodeQL `security-extended` SAST (`rust`, `actions`) and OSV-Scanner across all 11 tracked `Cargo.lock` files with SARIF upload to Code Scanning. |
| **Scorecard** | [`scorecard.yml`](scorecard.yml) | Push to `main`, `branch_protection_rule`, weekly Mon 05:41, `workflow_dispatch` | Standalone OpenSSF Scorecard supply-chain analysis published to `api.scorecard.dev` and Code Scanning (follows OpenSSF Scorecard API workflow restrictions). |
| **Docs** | [`docs.yml`](docs.yml) | Push to `main` (docs/crate/script paths), `workflow_dispatch` (including post-release dispatch from `release.yml::deploy-docs`) | Builds the versioned documentation site (`mdBook` + `rustdoc --cfg docsrs` API reference + SEO + `llms.txt`) with read-only permissions and deploys via an isolated `pages: write` + `id-token: write` job. |
| **Release** | [`release.yml`](release.yml) | Semver tag push (`vX.Y.Z`, `vX.Y.Z-*`), `workflow_dispatch` (dry run) | 100% cold release pipeline (zero `rust-cache`): validates signed annotated tags on `main` against `.github/release-signers`, runs cold cross-platform tests/clippy/fmt/doc/MSRV/deny + PG 18 + cold ACTS conformance, packages & attests all 11 publishable crates (CycloneDX SBOM + SLSA build provenance), creates the GitHub Release, publishes natively via OIDC + `cargo publish --workspace --locked`, and optionally ships signed CLI binaries, Homebrew/winget manifests, and multi-arch GHCR `deploy-agent` images. |
| **Dependabot** | [`../dependabot.yml`](../dependabot.yml) | Weekly Mon 04:00 | Grouped weekly updates with a 7-day release cooldown (`cooldown: default-days: 7`) across `github-actions`, all 11 `cargo` directories, `docker` Dockerfiles, and `docker-compose` observability images. |

## Required Status Check (`CI / gate`)

GitHub Rulesets on `main` require a single aggregator status check:

- **`CI / gate`** (job `gate` in [`ci.yml`](ci.yml))

`gate` depends on every job in `ci.yml` (`changes`, `checks`, `lint`, `test`, `postgres`, `conformance`, `semver`, `verification`, `deploy-obs`, `docs-check`), requires `changes` and `checks` to succeed, and fails if any other job ends in `failure` or `cancelled` while cleanly accepting path-filtered `skipped` jobs.

## Security & Supply-Chain Invariants

All 6 workflows enforce:

- **Zero template injection:** no `${{ ... }}` interpolation inside any `run:` block (values pass through `env:`).
- **SHA-pinned actions & digest-pinned containers:** every external `uses:` is pinned to a 40-character commit SHA and every Docker `services:` image is pinned to an `@sha256:` multi-arch digest.
- **No persisted git credentials:** every `actions/checkout` sets `persist-credentials: false`.
- **Minimal token permissions:** default top-level `contents: read` (or `read-all` for Scorecard); write permissions exist only on isolated jobs that require them (`docs.yml::deploy`, `nightly.yml::publish-metrics`, and release/publish jobs in `release.yml`).
- **Explicit job timeouts & safe concurrency:** every job sets `timeout-minutes`; concurrency never cancels `main` or tag releases.
- **Cold releases:** `release.yml` uses zero `Swatinem/rust-cache` steps and builds the ACTS image with `no-cache: true`.
- **Prebuilt tool installs:** `zizmor`, `cargo-deny`, `cargo-hack`, `cargo-nextest`, `cargo-llvm-cov`, `mdbook`, and `cargo-cyclonedx` are installed via SHA-pinned `taiki-e/install-action`, and `actionlint` (Go binary) is installed via SHA-256-verified `scripts/ci/fetch_verified.sh` (replacing the legacy `scripts/ci/install_nextest.sh` and `scripts/ci/install_mdbook.sh` wrappers).

## Retired Legacy Workflows

The previous 19-workflow layout (`acts.yml`, `benchmarks.yml`, `codeql.yml`, `coverage.yml`, `dco.yml`, `deploy.yml`, `fuzz.yml`, `itk-nightly.yml`, `itk.yml`, `observability.yml`, `official-tck.yml`, `osv.yml`, `soak.yml`, `tck.yml`, `verification.yml`) has been consolidated into the 6 workflows above with no loss of conformance, security, PostgreSQL, formal verification, or observability coverage.

## Running Core Checks Locally

```bash
cargo fmt --all -- --check
RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets --all-features -- -D warnings
RUSTFLAGS="-D warnings" cargo nextest run --profile ci --workspace --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features
```

## License

Apache-2.0
