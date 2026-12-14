// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Internal cryptographic backend shim selecting `aws-lc-rs` by default
//! (`crypto-aws-lc-rs`) and falling back to `ring` when only `crypto-ring`
//! is enabled.

#[cfg(feature = "crypto-aws-lc-rs")]
pub use aws_lc_rs::{digest, error, rand, signature};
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
