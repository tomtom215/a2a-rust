// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Internal cryptographic backend shim selecting `aws-lc-rs` by default
//! (`crypto-aws-lc-rs`) and falling back to `ring` when only `crypto-ring`
//! is enabled.

#[cfg(feature = "crypto-aws-lc-rs")]
#[allow(unused_imports)]
pub use aws_lc_rs::{aead, digest, error, hkdf, hmac, rand, signature};
#[cfg(all(not(feature = "crypto-aws-lc-rs"), feature = "crypto-ring"))]
#[allow(unused_imports)]
pub use ring::{aead, digest, error, hkdf, hmac, rand, signature};

#[cfg(test)]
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
