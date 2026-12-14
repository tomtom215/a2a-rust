// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Isolated binary verifying that an application-installed process-default
//! [`rustls::crypto::CryptoProvider`] is honoured by `a2a_protocol_net::roots`
//! instead of being silently overridden by the crate's built-in provider.

#![cfg(any(feature = "tls-rustls", feature = "tls-rustls-ring"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

use std::sync::Arc;

use rustls::crypto::CryptoProvider;

#[test]
fn installed_process_default_crypto_provider_is_honored() {
    let mut custom = a2a_protocol_net::roots::default_crypto_provider();
    // Keep a single TLS 1.3 suite so the custom provider is unmistakably
    // distinct from `default_crypto_provider()`.
    custom.cipher_suites.truncate(1);
    assert_eq!(custom.cipher_suites.len(), 1);
    custom
        .install_default()
        .expect("install custom process-default CryptoProvider");

    let installed = CryptoProvider::get_default().expect("default installed");

    let cfg = a2a_protocol_net::roots::config_with_roots(rustls::RootCertStore::empty());
    assert!(
        Arc::ptr_eq(cfg.crypto_provider(), installed),
        "config_with_roots must honor CryptoProvider::get_default() instead of allocating a fresh provider"
    );
    assert_eq!(
        cfg.crypto_provider().cipher_suites.len(),
        1,
        "custom provider cipher suite policy must be preserved"
    );

    let default_cfg = a2a_protocol_net::roots::default_tls_config();
    assert!(
        Arc::ptr_eq(default_cfg.crypto_provider(), installed),
        "default_tls_config must honor CryptoProvider::get_default()"
    );
}
