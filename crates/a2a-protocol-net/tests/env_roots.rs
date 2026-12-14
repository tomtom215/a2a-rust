// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! `env_roots` and `root_cert_store` read the real `SSL_CERT_FILE`, once per
//! process. The unit tests drive `read_env_roots` with paths; this binary
//! drives the variable itself, in a process of its own, so a mutant that
//! returns no roots from the process environment is caught in this crate and
//! not only by the client's and the server's integration tests.
//!
//! One test in this binary, because it writes the process environment.

#![cfg(any(feature = "tls-rustls", feature = "tls-rustls-ring"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

use a2a_protocol_net::roots::{env_roots, root_cert_store};
use rustls_pki_types::CertificateDer;
use rustls_pki_types::pem::PemObject as _;

#[test]
fn the_certificate_ssl_cert_file_names_is_trusted_besides_mozillas() {
    let key = rcgen::KeyPair::generate().unwrap();
    let pem = rcgen::CertificateParams::new(vec!["private.ca.test".to_owned()])
        .unwrap()
        .self_signed(&key)
        .unwrap()
        .pem();
    let dir = std::env::temp_dir().join(format!("a2a-net-env-roots-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let bundle = dir.join("ca.pem");
    std::fs::write(&bundle, &pem).unwrap();
    // SAFETY: this binary holds this one test, and nothing else reads or
    // writes the environment while it is set: the test harness has started no
    // other thread that touches it, and the variables are read below, after
    // the writes, by this thread.
    unsafe {
        std::env::set_var("SSL_CERT_FILE", &bundle);
        std::env::remove_var("SSL_CERT_DIR");
    }

    let expected = CertificateDer::from_pem_slice(pem.as_bytes()).unwrap();
    assert_eq!(env_roots(), [expected]);
    assert_eq!(
        root_cert_store().len(),
        webpki_roots::TLS_SERVER_ROOTS.len() + 1,
        "Mozilla's roots and the one SSL_CERT_FILE names"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
