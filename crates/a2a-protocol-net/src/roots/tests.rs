// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The root store reads `SSL_CERT_FILE` and `SSL_CERT_DIR` as curl and Go do.
//! The environment itself is read once per process (a test cannot rewrite it
//! under `forbid(unsafe_code)`), so these drive `read_env_roots` with paths;
//! the client's `tests/proxy_and_cert_env.rs` and the server's
//! `tests/outbound_proxy_and_roots.rs`, `tests/ssl_cert_file_log.rs` and
//! `tests/telemetry_ssl_cert_file.rs` drive the real variables, each in a
//! process of its own. Until 0.16.0 the client (`tls.rs`) and the server
//! (`net/roots/tests.rs`) each tested their own copy.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use rustls_pki_types::pem::PemObject as _;

use super::*;

/// A fresh scratch directory under the system temp directory.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("a2a-net-roots-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A self-signed certificate for `name`, as PEM.
fn pem_for(name: &str) -> String {
    let key = rcgen::KeyPair::generate().unwrap();
    rcgen::CertificateParams::new(vec![name.to_owned()])
        .unwrap()
        .self_signed(&key)
        .unwrap()
        .pem()
}

fn der(pem: &str) -> CertificateDer<'static> {
    CertificateDer::from_pem_slice(pem.as_bytes()).unwrap()
}

fn os(p: &Path) -> OsString {
    p.as_os_str().to_owned()
}

#[test]
fn nothing_named_adds_nothing() {
    assert_eq!(read_env_roots(None, None).len(), 0);
}

#[test]
fn the_default_config_builds_and_is_shared() {
    // Built once per process (audit N-B-6); a clone shares it.
    let _ = default_tls_config();
    let a = default_tls_config();
    let b = default_tls_config();
    assert!(Arc::ptr_eq(a.crypto_provider(), b.crypto_provider()));
}

#[test]
fn a_file_adds_every_certificate_in_it() {
    let dir = scratch("file");
    let bundle = dir.join("bundle.pem");
    std::fs::write(
        &bundle,
        format!("{}{}", pem_for("a.test"), pem_for("b.test")),
    )
    .unwrap();
    assert_eq!(read_env_roots(Some(&os(&bundle)), None).len(), 2);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_file_without_a_certificate_adds_nothing() {
    let dir = scratch("nocert");
    let junk = dir.join("junk.pem");
    std::fs::write(&junk, "not a certificate\n").unwrap();
    assert_eq!(read_env_roots(Some(&os(&junk)), None).len(), 0);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A PEM block that does not decode is skipped; the good block beside it, in
/// the same file, is kept.
#[test]
fn an_invalid_pem_block_is_skipped_and_the_valid_one_kept() {
    let dir = scratch("badpem");
    let good = pem_for("good.test");
    let bundle = dir.join("mixed.pem");
    std::fs::write(
        &bundle,
        format!("-----BEGIN CERTIFICATE-----\n!!!not base64!!!\n-----END CERTIFICATE-----\n{good}"),
    )
    .unwrap();
    assert_eq!(read_env_roots(Some(&os(&bundle)), None), vec![der(&good)]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_unreadable_path_is_skipped_and_the_rest_is_kept() {
    let dir = scratch("missing");
    let good = dir.join("good.pem");
    std::fs::write(&good, pem_for("good.test")).unwrap();
    let missing = dir.join("absent.pem");
    // `std::env::join_paths` writes the platform's separator (`:` or `;`).
    let both = std::env::join_paths([missing, good]).unwrap();
    assert_eq!(read_env_roots(Some(&both), None).len(), 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_directory_is_read_in_name_order_and_non_pem_files_are_skipped() {
    let dir = scratch("dir");
    let (a, b) = (pem_for("a.test"), pem_for("b.test"));
    // Written in the opposite order to the names, so a listing in creation
    // order would put b first.
    std::fs::write(dir.join("b.pem"), &b).unwrap();
    std::fs::write(dir.join("a.pem"), &a).unwrap();
    std::fs::write(dir.join("README"), "hashed links live here too\n").unwrap();
    std::fs::create_dir(dir.join("subdir")).unwrap();
    let found = read_env_roots(None, Some(&os(&dir)));
    // README sorts before a.pem but holds no certificate; then a, then b.
    assert_eq!(found, vec![der(&a), der(&b)], "README and subdir skipped");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `SSL_CERT_FILE` and `SSL_CERT_DIR` together: both add, neither replaces
/// the other, and the files named outright come first, then each directory
/// in the order the list names them.
#[test]
fn a_file_and_directories_all_add_the_file_first() {
    let dir = scratch("both");
    let (f, d1, d2) = (pem_for("f.test"), pem_for("d1.test"), pem_for("d2.test"));
    let file = dir.join("file.pem");
    std::fs::write(&file, &f).unwrap();
    let (one, two) = (dir.join("one"), dir.join("two"));
    std::fs::create_dir(&one).unwrap();
    std::fs::create_dir(&two).unwrap();
    // `two` sorts after `one` but is named first: the list's order wins.
    std::fs::write(two.join("a.pem"), &d2).unwrap();
    std::fs::write(one.join("a.pem"), &d1).unwrap();
    let dirs = std::env::join_paths([&two, &one]).unwrap();
    assert_eq!(
        read_env_roots(Some(&os(&file)), Some(&dirs)),
        vec![der(&f), der(&d2), der(&d1)]
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_empty_entry_in_the_list_is_ignored() {
    let dir = scratch("emptyentry");
    let good = dir.join("good.pem");
    std::fs::write(&good, pem_for("good.test")).unwrap();
    // `good.pem::` and `::good.pem` are legal lists, as in `PATH`.
    let list = std::env::join_paths([&good, &PathBuf::new(), &good]).unwrap();
    assert_eq!(read_env_roots(Some(&list), None).len(), 2);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_unreadable_directory_is_skipped() {
    let dir = scratch("nodir");
    let gone = dir.join("gone");
    assert_eq!(read_env_roots(None, Some(&os(&gone))).len(), 0);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_certificate_from_the_environment_is_trusted_beside_mozillas() {
    let dir = scratch("store");
    let bundle = dir.join("ca.pem");
    std::fs::write(&bundle, pem_for("private.test")).unwrap();
    let extra = read_env_roots(Some(&os(&bundle)), None);
    assert_eq!(extra.len(), 1);
    let mozilla = with_env_roots(&[]).len();
    assert!(mozilla > 100, "Mozilla's roots are there: {mozilla}");
    assert_eq!(with_env_roots(&extra).len(), mozilla + 1);
    // This process names none, so the store is Mozilla's alone.
    assert_eq!(root_cert_store().len(), mozilla + env_roots().len());
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A private CA the environment names is what lets a handshake with a server
/// it signed succeed; without it the same handshake is refused.
#[tokio::test]
async fn a_private_ca_from_the_environment_verifies_its_server() {
    let (server, _, ca) = crate::connector::tests::tls_pair();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let _ = acceptor.accept(tcp).await;
        }
    });
    let handshake = |roots: rustls::RootCertStore| async move {
        let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
        tokio_rustls::TlsConnector::from(Arc::new(config_with_roots(roots)))
            .connect(
                rustls_pki_types::ServerName::try_from("localhost").unwrap(),
                tcp,
            )
            .await
            .map(drop)
    };
    handshake(with_env_roots(&[ca]))
        .await
        .expect("trusted through the environment's CA");
    let refused = handshake(with_env_roots(&[]))
        .await
        .expect_err("Mozilla's alone");
    assert!(
        format!("{refused:?}").contains("UnknownIssuer"),
        "{refused:?}"
    );
}

/// A file named by `SSL_CERT_FILE` that holds a certificate adds it; one
/// that holds none adds nothing and is warned of, once (audit B-18). A
/// file found in `SSL_CERT_DIR` that holds none is the usual state of a
/// directory of hashed links, and is only a debug record.
#[cfg(feature = "tracing")]
#[test]
fn a_cert_file_without_a_certificate_is_warned_of() {
    let dir = scratch("warn");
    let certs = dir.join("certs");
    std::fs::create_dir_all(&certs).unwrap();
    let empty = dir.join("empty.pem");
    std::fs::write(&empty, "not a certificate\n").unwrap();
    let full = dir.join("full.pem");
    std::fs::write(&full, pem_for("localhost")).unwrap();
    std::fs::write(certs.join("not-pem.0"), "\u{0}\u{1}binary").unwrap();

    let mut found = Vec::new();
    let warned_for_empty = crate::test_tracing::warnings_in(|| {
        found = read_env_roots(Some(empty.as_os_str()), None);
    });
    assert_eq!((found.len(), warned_for_empty), (0, 1));
    let warned_for_full = crate::test_tracing::warnings_in(|| {
        found = read_env_roots(Some(full.as_os_str()), None);
    });
    assert_eq!((found.len(), warned_for_full), (1, 0));

    let warned_for_dir = crate::test_tracing::warnings_in(|| {
        found = read_env_roots(None, Some(certs.as_os_str()));
    });
    assert_eq!(
        (found.len(), warned_for_dir),
        (0, 0),
        "a directory of non-PEM files"
    );
    let debugs_for_dir = crate::test_tracing::debugs_in(|| {
        found = read_env_roots(None, Some(certs.as_os_str()));
    });
    assert_eq!(debugs_for_dir, 1);
    std::fs::remove_dir_all(&dir).unwrap();
}
