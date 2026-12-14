// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Internal cryptographic backend shim selecting `aws-lc-rs` by default
//! (`crypto-aws-lc-rs`) and falling back to `ring` when only `crypto-ring`
//! is enabled.

#[cfg(feature = "crypto-aws-lc-rs")]
pub use aws_lc_rs::{digest, error, rand, signature};
// When both backends are enabled simultaneously (for example under
// `--all-features`), `aws-lc-rs` takes precedence; keep `ring` referenced so
// Cargo's `unused_dependencies` lint does not flag the opt-in `crypto-ring`
// dependency.
#[cfg(all(feature = "crypto-aws-lc-rs", feature = "crypto-ring"))]
use ring as _;
#[cfg(all(not(feature = "crypto-aws-lc-rs"), feature = "crypto-ring"))]
pub use ring::{digest, error, rand, signature};

/// Parses a PKCS#8 DER-encoded ECDSA private key across both backends
/// (`aws-lc-rs` takes 2 arguments; `ring` takes 3 with an RNG).
#[allow(dead_code)]
pub fn ecdsa_key_pair_from_pkcs8(
    alg: &'static signature::EcdsaSigningAlgorithm,
    pkcs8: &[u8],
    rng: &dyn rand::SecureRandom,
) -> Result<signature::EcdsaKeyPair, error::KeyRejected> {
    #[cfg(feature = "crypto-aws-lc-rs")]
    {
        let _ = rng;
        signature::EcdsaKeyPair::from_pkcs8(alg, pkcs8)
    }
    #[cfg(all(not(feature = "crypto-aws-lc-rs"), feature = "crypto-ring"))]
    {
        signature::EcdsaKeyPair::from_pkcs8(alg, pkcs8, rng)
    }
}

#[cfg(test)]
#[allow(dead_code)]
pub fn rsa_modulus_len(pair: &signature::RsaKeyPair) -> usize {
    #[cfg(feature = "crypto-aws-lc-rs")]
    {
        pair.public_modulus_len()
    }
    #[cfg(all(not(feature = "crypto-aws-lc-rs"), feature = "crypto-ring"))]
    {
        pair.public().modulus_len()
    }
}
