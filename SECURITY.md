<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Security Policy

## Supported Versions

Security fixes are released on top of the latest published minor line. Older
`0.x` lines do not receive backports — upgrade to the latest release to stay
patched. (This table is updated as part of every release; `.github/workflows/release.yml`
checks that it covers the version being tagged.)

| Version | Supported          |
| ------- | ------------------ |
| 0.17.x  | :white_check_mark: |
| < 0.17  | :x:                |

### How long a line is supported

Exactly as long as it is the latest minor line. When a new minor release ships,
the previous `0.x` line stops receiving fixes, security fixes included; there is
no overlap window or long-term-support branch during `0.x`. A vulnerability fix
ships as a patch release on the current line (`0.14.1` for GHSA-hr9h-6jvf-wvg6
is the precedent). See [`STABILITY.md`](STABILITY.md) for what changes at `1.0`.

## Scope

This policy covers all **11 publishable crates** in this repository:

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

Unpublished workspace members (`a2a-protocol-discovery`, `tools/a2a-cli` /
`a2a-rust-cli`, `tools/a2a-codegen`, examples, benchmarks, book tests, and
`a2a-tck-sut`) have `publish = false`; vulnerability reports affecting them are
still welcome.

## Post-Quantum Cryptography & Cryptographic Posture

`a2a-rust` enforces a **strict no-custom-crypto policy**: all cryptographic
primitives delegate to audited standard libraries (`aws-lc-rs`, `ring`, and
`rustls`) implementing published RFC and NIST/CNSA 2.0 standards. No custom
ciphers, KDFs, or ad-hoc wire envelopes are implemented in-tree.

- **Cryptographic Backends & FIPS 140-3:**
  - `crypto-aws-lc-rs` (**default**): backed by `aws-lc-rs`, providing hybrid
    post-quantum TLS 1.3 and FIPS 204 ML-DSA signing/verification.
  - `crypto-ring` (**opt-in**): pure fallback via `ring` for targets where
    `aws-lc-rs` is unavailable (such as `wasm32` or no-C toolchains), keeping
    `aws-lc-rs` out of the normal dependency graph.
  - **FIPS 140-3 mode (opt-in):** downstream binaries activate FIPS 140-3 via
    Cargo feature unification (`aws-lc-rs/fips` and `rustls/fips`) and can call
    `require_fips(&provider)` at startup to fail closed
    (`TlsPolicyError::FipsModeRequired`) if the active `CryptoProvider` is not
    operating in FIPS mode.
- **Post-Quantum TLS 1.3 (`PostQuantumTlsPolicy`):**
  - `PostQuantumTlsPolicy::HybridPreferred` (**default**): prefers hybrid
    post-quantum key exchange (`X25519MLKEM768`, NIST FIPS 203 + X25519) ahead
    of classical groups while maintaining interoperability with classical TLS
    1.3 and TLS 1.2 peers. Completed handshakes can be inspected via
    `observe_tls_negotiation`, emitting structured `tracing` warnings on
    classical-only fallback to support cryptographic-inventory tracking.
  - `PostQuantumTlsPolicy::HybridRequired`: requires TLS 1.3 and a post-quantum
    or hybrid key exchange group (`X25519MLKEM768`, `secp256r1MLKEM768`,
    `MLKEM1024`, or `MLKEM768`); classical-only peers and TLS 1.2 are refused.
  - `PostQuantumTlsPolicy::Cnsa20`: enforces NSA CNSA 2.0 transport parameters
    — TLS 1.3 only, `MLKEM1024` key exchange (FIPS 203 Category 5), and
    `TLS13_AES_256_GCM_SHA384`.
- **Post-Quantum Digital Signatures (RFC 9964 / FIPS 204):**
  - Supports `ML-DSA-44` (Category 2), `ML-DSA-65` (Category 3), and
    `ML-DSA-87` (Category 5 / CNSA 2.0) using `"kty": "AKP"` JWKs alongside
    classical `ES256`, `ES384`, `EdDSA` (Ed25519), and `RS256`.
  - Supports dual-signed Agent Cards (classical + post-quantum JWS signatures),
    signed audit checkpoints, content provenance, and JWT verification governed
    by `SignaturePolicy::{HybridOrClassical, PostQuantumOnly, Cnsa20}`.
- **Symmetric Encryption, Hashing & Key Hygiene:**
  - Data at rest (encrypted task stores, push configs, audit privacy/WALs, and
    step journals) uses `AES-256-GCM` with NIST SP 800-38D per-key `2^32` seal
    limits and `Zeroizing` buffers for key material and sensitive plaintexts.
  - CNSA 2.0 hashing and derivation (`SHA-384`, `HMAC-SHA-384`, `HKDF-SHA-384`)
    are supported alongside `SHA-256` (e.g., `AuditPrivacy::new_sha384` using
    `a2a-sealed:v2:` and `hmac-sha384:`).

## Reporting a Vulnerability

If you discover a security vulnerability in this project, please report it
privately. **Do not open a public GitHub issue.**

### Preferred Channels

1. **GitHub Security Advisories (preferred):** Open a draft advisory at
   <https://github.com/tomtom215/a2a-rust/security/advisories/new>. The report
   stays private to you and the maintainer and is encrypted in transit by GitHub.
2. **Email:** Send a report to **tomf@tomtomtech.net**.

### PGP Key

**Not available.** No PGP key is published for this project, so email reports
are not end-to-end encrypted. Prefer **GitHub Security Advisories** above; if
you must use email for sensitive details, send an initial notice without payload
details and request a private channel first.

### What to Include

- Description of the vulnerability and potential impact.
- Steps to reproduce or a minimal proof of concept.
- Affected crate(s), feature flags, and version(s).
- Any suggested fix, if available.

## Release Artifact Verification

| Artifact | Signed / Attested? | How to verify |
|---|---|---|
| Git tags `v0.15.0` and later | **Yes (SSH-signed)** | `release.yml` requires an SSH signature from `.github/release-signers/` on `main`. Verify with `./scripts/verify_tag_signature.sh <tag>`. |
| Git tags `v0.8.0` … `v0.14.1` | **Annotated, unsigned** | Carries tagger identity and date (`git cat-file -t <tag>`), not cryptographically signed. |
| Git tags `v0.2.0` … `v0.7.0` | **No (lightweight)** | Historical unannotated tags. |
| Release `.crate` archives & SBOMs | **Yes (SLSA + CycloneDX)** | Attested in `.github/workflows/release.yml`; verify with `gh attestation verify` and `sha256sum -c SHA256SUMS` (see [`docs/releasing.md`](docs/releasing.md)). |
| crates.io downloads | **Integrity checksum** | Cargo verifies the crates.io SHA-256 checksum; pair with the GitHub release `SHA256SUMS` and SLSA attestation for repository provenance. |

## For Manufacturers Integrating These Crates (EU Cyber Resilience Act)

This section describes what the project provides and is not legal advice.

These crates are free, unmonetized open-source software maintained by an
individual (Recital 18 of Regulation (EU) 2024/2847). To support downstream
manufacturer due diligence (Art. 13(5), Art. 13(6), Annex I Part II(1)):

| Need | Provided by this project |
|---|---|
| Component due diligence (Art. 13(5)) | Per-crate CycloneDX 1.5 SBOMs and SLSA build-provenance attestations on GitHub releases ([`docs/releasing.md`](docs/releasing.md)), `SHA256SUMS`, `docs/openssf-best-practices.md`, and this policy. |
| Downstream SBOM (Annex I Part II(1)) | Per-crate CycloneDX 1.5 SBOMs attached to each release. |
| Vulnerability monitoring | `cargo-deny` (`ci.yml`), CodeQL & OSV-Scanner across all 11 tracked `Cargo.lock` files (`security.yml`), OpenSSF Scorecard (`scorecard.yml`), and GitHub Security Advisories. |
| Vulnerability reporting (Art. 13(6)) | Private channels above; note Article 13(6) in your report for standard 3-business-day acknowledgement. |
| Extended support window | Not offered during `0.x`; pin a version and backport in your own fork or track the latest minor line. |

Your statutory reporting deadlines (e.g., CSIRT/ENISA notifications under
Article 14) always take precedence over our default embargo window.

## Advisories in Downstream Dependencies

Your application's `Cargo.lock` controls which transitive dependency versions
you compile. This repository checks its own lockfiles via `cargo deny check`
(`.github/workflows/ci.yml`) and OSV-Scanner (`.github/workflows/security.yml`)
and refreshes direct floors at release time. Downstream users should run
`cargo audit` or `cargo deny check advisories` against their own lockfiles.

## Disclosure Timeline

We follow a **90-day coordinated disclosure** timeline:

1. **Day 0** — Report received; acknowledged within 3 business days.
2. **Days 1–14** — Triage, reproduction, and severity assessment.
3. **Days 15–90** — Fix development, testing, and release coordination.
4. **Day 90** — Public disclosure with a CVE/GHSA identifier where applicable.

## Credit

Reporters are gratefully credited in release notes and security advisories
unless anonymity is requested.
