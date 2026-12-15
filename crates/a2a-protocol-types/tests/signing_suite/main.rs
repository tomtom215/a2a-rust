// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Agent card signing, RFC 8785 canonicalization, JKU, and post-quantum signing tests.

#![cfg(any(feature = "signing", feature = "signing-ring"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

mod card_signature_as_received;
mod kms_jws_signer;
mod post_quantum_signing;
mod rfc8785_vectors;
mod signing_jku;
mod signing_tests;
mod tck_card_signing;
