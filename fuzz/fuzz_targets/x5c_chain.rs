// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Fuzz target for JWK `x5c` X.509 certificate chain parsing and validation.
//!
//! Drives both arbitrary JSON JWKS documents carrying `x5c` and direct raw
//! DER byte chunks encoded into `x5c` entries so libFuzzer reaches X.509 DER
//! parsing and RFC 5280 chain validation immediately.
//!
//! Run with: `cargo +nightly fuzz run x5c_chain`

#![no_main]

use a2a_protocol_types::signing::{Jwk, Jwks, VerifyingKey};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // Path 1: untrusted JSON JWKS containing arbitrary `x5c` entries.
    if let Ok(jwks) = serde_json::from_slice::<Jwks>(data) {
        let _ = jwks.candidates(None, "ES256");
        let _ = jwks.candidates(None, "EdDSA");
    }

    // Path 2: raw DER bytes split on 0xFF into up to 4 chain entries,
    // attached to a synthetic Ed25519 JWK so X.509 parsing always executes.
    let key = VerifyingKey::EdDsa(vec![0x42; 32]);
    let mut jwk = Jwk::from_verifying_key(&key, Some("fuzz"));
    let mut chain = Vec::new();
    for chunk in data.split(|&b| b == 0xFF).take(4) {
        chain.push(STANDARD.encode(chunk));
    }
    jwk.x5c = Some(chain);
    let jwks = Jwks::new(vec![jwk]);
    let _ = jwks.candidates(Some("fuzz"), "EdDSA");
});
