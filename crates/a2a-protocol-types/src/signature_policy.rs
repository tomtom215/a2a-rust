// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Post-quantum and classical JWS/JWT signature algorithm policy.
//!
//! Defines [`SignaturePolicy`] and algorithm classification helpers shared
//! across agent-card signing, JWT authentication, audit checkpoints, and
//! content provenance verification.

use crate::error::{A2aError, A2aResult};

/// RFC 9964 JWS algorithm identifier for FIPS 204 ML-DSA-44 (NIST Category 2).
pub const ALG_ML_DSA_44: &str = "ML-DSA-44";

/// RFC 9964 JWS algorithm identifier for FIPS 204 ML-DSA-65 (NIST Category 3;
/// recommended default post-quantum signing algorithm).
pub const ALG_ML_DSA_65: &str = "ML-DSA-65";

/// RFC 9964 JWS algorithm identifier for FIPS 204 ML-DSA-87 (NIST Category 5;
/// CNSA 2.0 compliant).
pub const ALG_ML_DSA_87: &str = "ML-DSA-87";

/// Returns `true` when `alg` is a recognized post-quantum JWS algorithm
/// (`ML-DSA-44`, `ML-DSA-65`, or `ML-DSA-87`, RFC 9964).
#[must_use]
pub fn is_post_quantum_alg(alg: &str) -> bool {
    matches!(alg, ALG_ML_DSA_44 | ALG_ML_DSA_65 | ALG_ML_DSA_87)
}

/// Returns `true` when `alg` satisfies CNSA 2.0 digital signature requirements
/// (`ML-DSA-87`, NIST Category 5).
#[must_use]
pub fn is_cnsa20_alg(alg: &str) -> bool {
    alg == ALG_ML_DSA_87
}

/// Cryptographic policy governing which JWS/JWT signature algorithms a verifier
/// accepts.
///
/// Defaults to [`SignaturePolicy::HybridOrClassical`] for backwards-compatible
/// migration alongside classical peers. Deployments enforcing post-quantum
/// authentication select [`SignaturePolicy::PostQuantumOnly`] or
/// [`SignaturePolicy::Cnsa20`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SignaturePolicy {
    /// Accepts both post-quantum (`ML-DSA-44`, `ML-DSA-65`, `ML-DSA-87`) and
    /// classical (`EdDSA`, `ES256`, `ES384`, `ES512`, `RS256`, `PS256`, and
    /// `HS256` where explicitly configured) algorithms.
    ///
    /// Verifiers report or log classical-only verification to support
    /// cryptographic-inventory tracking during post-quantum migration.
    #[default]
    HybridOrClassical,
    /// Accepts only post-quantum signature algorithms (`ML-DSA-44`,
    /// `ML-DSA-65`, `ML-DSA-87`). Classical-only tokens, Agent Cards,
    /// provenance envelopes, and audit checkpoints are hard-rejected.
    PostQuantumOnly,
    /// Accepts only NIST Category 5 post-quantum signatures (`ML-DSA-87`)
    /// conforming to CNSA 2.0 requirements.
    Cnsa20,
}

impl SignaturePolicy {
    /// Returns `true` if `alg` is permitted by this policy.
    ///
    /// Unknown algorithms (including `"none"`) are always rejected regardless
    /// of policy.
    #[must_use]
    pub fn allows_alg(self, alg: &str) -> bool {
        match self {
            Self::HybridOrClassical => {
                is_post_quantum_alg(alg)
                    || matches!(
                        alg,
                        "EdDSA" | "ES256" | "ES384" | "ES512" | "RS256" | "PS256" | "HS256"
                    )
            }
            Self::PostQuantumOnly => is_post_quantum_alg(alg),
            Self::Cnsa20 => is_cnsa20_alg(alg),
        }
    }

    /// Checks whether `alg` satisfies this policy, returning an
    /// `InvalidParams` error describing the policy violation when refused.
    ///
    /// # Errors
    ///
    /// Returns [`A2aError`] with `InvalidParams` if `alg` is disallowed by
    /// this policy.
    pub fn check_alg(self, alg: &str) -> A2aResult<()> {
        if self.allows_alg(alg) {
            return Ok(());
        }
        let requirement = match self {
            Self::HybridOrClassical => {
                "a supported signature algorithm (ML-DSA-44, ML-DSA-65, ML-DSA-87, EdDSA, ES256, ES384, ES512, RS256, PS256, or HS256)"
            }
            Self::PostQuantumOnly => {
                "a post-quantum signature algorithm (ML-DSA-44, ML-DSA-65, or ML-DSA-87)"
            }
            Self::Cnsa20 => "CNSA 2.0 signature algorithm ML-DSA-87",
        };
        Err(A2aError::invalid_params(format!(
            "signature algorithm {alg:?} is rejected by policy {self:?}; requires {requirement}"
        )))
    }

    /// Returns `true` when `alg` is accepted only as a classical fallback
    /// under [`SignaturePolicy::HybridOrClassical`] (useful for cryptographic
    /// inventory telemetry).
    #[must_use]
    pub fn is_classical_fallback(self, alg: &str) -> bool {
        self == Self::HybridOrClassical && self.allows_alg(alg) && !is_post_quantum_alg(alg)
    }
}
