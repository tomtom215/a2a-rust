<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Releasing

Maintainer runbook for cutting and publishing a release of the `a2a-rust` workspace.

## Publishable Crates (11)

The workspace publishes 11 crates in lockstep via `cargo publish --workspace --locked` (with non-publishable members excluded in `.github/workflows/release.yml`):

1. `a2a-protocol-types`
2. `a2a-protocol-net`
3. `a2a-protocol-extensions`
4. `a2a-protocol-telemetry`
5. `a2a-protocol-client`
6. `a2a-protocol-server`
7. `a2a-audit`
8. `a2a-swarm`
9. `a2a-tool-loop`
10. `a2a-skills`
11. `a2a-protocol-sdk`

`a2a-protocol-discovery`, `tools/a2a-cli` (`a2a-rust-cli`), `tools/a2a-codegen`, examples, benchmarks, book tests, and `a2a-tck-sut` have `publish = false` and are excluded from `cargo package` / `cargo publish`.

## Prerequisites

- Commit access to `main` and an SSH signing key listed in `.github/release-signers/allowed_signers`.
- **crates.io Trusted Publishing** configured for each publishable crate (*Settings* → *Trusted Publishing* → owner `tomtom215`, repository `a2a-rust`, workflow `release.yml`, environment `crates-io`).
  - Note: crates.io Trusted Publishing OIDC tokens cannot create a brand-new crate name; first-time publication of a new crate requires a short-lived `CARGO_REGISTRY_TOKEN` in the `crates-io` GitHub environment (or manual first publish of the attested `.crate`), after which Trusted Publishing handles all subsequent versions.
- All required checks in [`.github/workflows/ci.yml`](../.github/workflows/ci.yml) (`CI / gate`) passing on `main`.
- No external `protoc` installation is required: protobuf bindings are generated offline in pure Rust via `tools/a2a-codegen` (`protox`) and committed to the repository.

## Release Checklist

### 1. Prepare the release PR

1. Bump the version in all 11 publishable `crates/*/Cargo.toml` manifests (including sibling path+version dependency requirements) and `tools/a2a-cli/Cargo.toml`.
2. Update `examples/deploy-agent/deployment.yaml` image tag to `X.Y.Z`.
3. Update `CITATION.cff` (`version` and `date-released`).
4. Update the Supported Versions table in `SECURITY.md` if starting a new minor line.
5. Move `[Unreleased]` entries in `CHANGELOG.md` under a dated `## [X.Y.Z] - YYYY-MM-DD` heading.
6. Run local pre-flight checks:

```bash
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --locked --workspace --no-deps --all-features
cargo run --locked --manifest-path tools/a2a-codegen/Cargo.toml -- --check
./scripts/check_proto_copies.sh
./scripts/check_lockfiles.sh
./scripts/check_sql_driver_isolation.sh
cargo test --locked --workspace --all-features
```

7. Verify workspace packaging locally (always use `--workspace`, never `-p <crate>`, so Cargo resolves sibling versioned path dependencies locally):

```bash
cargo package --locked --workspace \
  --exclude a2a-protocol-discovery --exclude a2a-example-harness \
  --exclude hello-agent --exclude echo-agent --exclude agent-team \
  --exclude multi-lang-team --exclude tool-loop-agent --exclude live-model \
  --exclude resilient-agent --exclude swarm --exclude langfuse-agent \
  --exclude a2a-benchmarks --exclude a2a-book-tests \
  --exclude a2a-tck-sut --exclude a2a-cli
```

8. Open a signed-off PR (`git commit -s`), wait for `CI / gate`, and merge to `main`.

### 2. Cut and push the SSH-signed annotated tag

```bash
git checkout main && git pull --ff-only
git tag -s "vX.Y.Z" -m "Release vX.Y.Z"
./scripts/verify_tag_signature.sh "vX.Y.Z"
git push origin "vX.Y.Z"
```

### 3. Automated release pipeline (`.github/workflows/release.yml`)

Pushing `vX.Y.Z` triggers the 100% cold release pipeline (zero `rust-cache`):

1. **Validate:** verifies the tag is annotated, on `main`, SSH-signed by `.github/release-signers`, and matches all 11 publishable crate manifests, `tools/a2a-cli/Cargo.toml`, `examples/deploy-agent/deployment.yaml`, `CHANGELOG.md`, `CITATION.cff`, and `SECURITY.md`.
2. **Cold verify:** runs full Linux (+ PostgreSQL 18 + `cargo-deny`), macOS, Windows, MSRV, and cold ACTS conformance (`a2aproject/a2a-itk`).
3. **Package & Attest:** runs `cargo package --locked --workspace`, computes `SHA256SUMS`, generates per-crate CycloneDX 1.5 SBOMs, attaches SLSA build-provenance and SBOM attestations (`actions/attest-build-provenance`, `actions/attest-sbom`), and creates the GitHub Release.
4. **Publish:** approves and runs `cargo publish --workspace --locked` via OIDC Trusted Publishing (`crates-io` environment).
5. **Docs & optional artifacts:** dispatches `.github/workflows/docs.yml` to build and publish versioned documentation to `https://a2a-rust.com`, and optionally builds signed CLI binaries (`a2a-rust-cli`) and multi-arch GHCR `deploy-agent` images.

### 4. Verify published artifacts

```bash
# Verify GitHub release attestation for any .crate archive
gh attestation verify a2a-protocol-sdk-X.Y.Z.crate --repo tomtom215/a2a-rust

# Verify checksums
sha256sum -c SHA256SUMS
```

## Versioning & Path to 1.0.0

Versioning rules, deprecation windows, MSRV policy, and `1.0.0` graduation criteria are defined in [`STABILITY.md`](../STABILITY.md).

## Troubleshooting

- **Publish interrupted mid-workspace:** `cargo publish --workspace --locked` skips crates whose exact version already exists on crates.io, so re-running the publish job resumes safely.
- **Critical defect discovered after publish:** crates.io releases are immutable; yank affected versions (`cargo yank --version X.Y.Z <crate>`) and ship a patch release `X.Y.(Z+1)`.
