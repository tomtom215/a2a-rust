<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Roadmap

Latest published release: **`0.16.0`** (2026-11-19). Next minor release in preparation on `main`: **`0.17.0`** (workspace MSRV **1.94**, edition 2024; `a2a-protocol-types` MSRV **1.88**).

No dates are promised here. Sequencing follows verified engineering milestones and [`STABILITY.md`](STABILITY.md).

## Completed on `main` (Preparing `0.17.0`)

- **Post-Quantum Cryptography & CNSA 2.0 Posture:** Default `aws-lc-rs` backend (`crypto-aws-lc-rs`) with opt-in `crypto-ring` fallback; `PostQuantumTlsPolicy::{HybridPreferred, HybridRequired, Cnsa20}` (`X25519MLKEM768`, `secp256r1MLKEM768`, `MLKEM1024`, `MLKEM768`); RFC 9964 / FIPS 204 `ML-DSA-44`/`ML-DSA-65`/`ML-DSA-87` (`"kty": "AKP"`, dual-signed Agent Cards, `SignaturePolicy`); CNSA 2.0 `SHA-384`/`HMAC-SHA-384`/`HKDF-SHA-384`; AES-256-GCM with NIST SP 800-38D `2^32` seal limit and `Zeroizing` key material; fail-closed FIPS 140-3 runtime guard (`require_fips`).
- **Modular 11-Crate Workspace & Architecture:** Extracted `a2a-protocol-extensions`, `a2a-protocol-net`, `a2a-protocol-telemetry`, `a2a-audit`, `a2a-swarm`, `a2a-tool-loop`, and `a2a-skills` alongside `a2a-protocol-types`, `a2a-protocol-client`, `a2a-protocol-server`, and `a2a-protocol-sdk`. Unified storage & cipher traits (`AeadCipher`), added `Plugin`, `AgentCatalog`, `AgentRouter`, Tower `Service` dispatchers, Axum combined routers, async KMS `JwsSigner`/`KeyProvider`, and grouped quickstart configs (`A2aClient`).
- **Multi-Version Protocol Support:** Opt-in `compat-v0` backwards compatibility (`v0.3.0` client & server across JSON-RPC, REST `/v1/...`, gRPC `a2a.v1.A2AService`, dual-version Agent Cards; `v0.2.x`/`v0.1.0` client shims) and early A2A `v1.1` preview primitives (`dev-1.1` proto, `user_artifacts`, `SendLiveMessage`, `TaskView`, generation/long-poll/timeline) with `1.1 > 1.0 > 0.3 > 0.2 > 0.1` version negotiation.
- **Hermetic Pure-Rust Protobuf Codegen:** `tools/a2a-codegen` generates domain types and committed `prost`/`tonic` stubs via `protox` with zero external `protoc` and `#![forbid(unsafe_code)]` across library crates.
- **Hardened Security, Auth & Performance:** AuthN-before-tenant pipeline, DPoP/SPIFFE/mTLS-JWT/`private_key_jwt`, Standard Webhooks, SSRF/DNS-pinning unification, zero-DOM gRPC hot path, opt-in wire compression (`gzip`/`zstd`/`br`), and consolidated 6-workflow CI/CD gated by `CI / gate`.

## Upcoming Milestones

### `0.17.0` — Release Stabilization & Publication

- Complete release-gate verification across Linux, macOS, Windows, live PostgreSQL 18, official `a2a-tck`, Go `a2a-inspector`, and `a2a-itk` ACTS.
- Publish the full 11-crate workspace to crates.io (including first-time publication and Trusted Publishing setup for the newly extracted crates) with CycloneDX 1.5 SBOMs and SLSA build-provenance attestations.
- Publish refreshed book documentation and `0.16 → 0.17` upgrade guidance on [`https://a2a-rust.com`](https://a2a-rust.com).

### `0.18.0` — A2A `v1.1.0` Finalization & API Stability

- Align `v1.1` wire types, gRPC/REST bindings, and conformance suites with upstream A2A `v1.1.0` once tagged by `a2aproject/A2A`.
- Publish `a2a-protocol-discovery` to crates.io once registered for Trusted Publishing (currently `publish = false`).
- Ship a zero-breaking-change minor release toward the `1.0.0` stability requirement.

### `1.0.0` — Long-Term API Stability

Per [`STABILITY.md`](STABILITY.md), `1.0.0` is cut once all of the following hold across **two consecutive minor releases**:

- Zero breaking API or wire changes, with no pending breaking changes on the roadmap.
- Official `a2a-tck` reports zero MUST failures outside documented upstream harness gaps, and nightly `a2a-itk` ACTS & cross-SDK interop runs remain green or attributed upstream.
- `cargo-semver-checks` passes across all publishable crates with all features enabled.
- MSRV has remained stable for at least six months.

## Demand-Gated Future Work

These items are intentionally unscheduled and will be prioritized only with concrete adopter demand:

- **Cross-network agent discovery:** service-registry integration beyond single-link LAN mDNS (`a2a-protocol-discovery`).
- **Additional storage/broker backends:** external crates implementing the unsealed `TaskStore`, `EventBus`, `PushOutbox`, `AuditStore`, and `HaltStore` traits.
- **Prebuilt CLI distribution:** publishing signed release archives and Homebrew/winget packages for `a2a-rust-cli` (`tools/a2a-cli`, currently `publish = false`; workflow support is already wired in `.github/workflows/release.yml` behind `PUBLISH_CLI_BINARIES`).
- **Additional maintainers:** growing beyond a single maintainer ([`MAINTAINERS.md`](MAINTAINERS.md), [`GOVERNANCE.md`](GOVERNANCE.md)).

## License

Apache-2.0
