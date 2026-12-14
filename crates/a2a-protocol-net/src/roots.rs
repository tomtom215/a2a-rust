// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What outbound TLS trusts.
//!
//! Mozilla's roots (`webpki-roots`) plus, when set, the PEM certificates in
//! the files `SSL_CERT_FILE` names and in the directories `SSL_CERT_DIR` names
//! (each a `:`-separated list on Unix, `;` on Windows, as `PATH`): the
//! variables curl, OpenSSL and Go read. That is how a container image's CA
//! bundle (`SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt`), a
//! TLS-inspecting proxy's root or a cluster's private CA reaches every
//! outbound client without code. A file that cannot be read or parsed is
//! reported and skipped; it never removes Mozilla's roots. Both variables add:
//! neither replaces the other, and the files named outright come first.
//!
//! The variables are read once per process: a bundle rewritten while the
//! process runs is not seen until it restarts.

use std::sync::Arc;

use rustls::ClientConfig;
use rustls::crypto::CryptoProvider;
use rustls_pki_types::CertificateDer;

/// Returns the `ring`-backed [`CryptoProvider`] every TLS handshake here uses.
///
/// Centralized here so `rustls` 0.23.48's deprecation of the `ring` provider
/// (in favour of post-quantum-capable providers such as `aws-lc-rs`) is
/// isolated to one explicit compatibility seam while the workspace keeps its
/// pure-Rust/no-`aws-lc-sys` root dependency graph.
#[must_use]
#[allow(deprecated)] // rustls 0.23.48 deprecates ring::default_provider; centralized compatibility seam
pub fn default_crypto_provider() -> CryptoProvider {
    rustls::crypto::ring::default_provider()
}

/// Returns an [`Arc`] to the `ring`-backed [`CryptoProvider`] every TLS
/// handshake here uses.
///
/// Why this exists: starting in rustls 0.23, when *more than one* crypto
/// provider is compiled into the process (for example, `ring` from our own
/// Cargo.toml plus `aws-lc-rs` pulled in transitively through
/// `rustls-platform-verifier` used by downstream crates), calling
/// [`ClientConfig::builder`] panics with a
/// `Could not automatically determine the process-level CryptoProvider`
/// error because rustls refuses to pick one for you. Passing the provider
/// explicitly via [`ClientConfig::builder_with_provider`] makes the
/// configuration deterministic regardless of what else is in the graph.
#[must_use]
pub fn ring_provider() -> Arc<CryptoProvider> {
    Arc::new(default_crypto_provider())
}

/// Returns the process-default rustls [`CryptoProvider`] when one has been
/// installed via [`CryptoProvider::install_default`], falling back to
/// [`ring_provider`] otherwise.
///
/// Honoring an installed process-default provider lets applications supply
/// FIPS 140-3 or post-quantum (`X25519MLKEM768`) providers once at startup
/// without having every SDK TLS config silently overridden by `ring`, while
/// remaining deterministic (never panicking) when multiple providers are linked
/// and none was installed as the default.
#[must_use]
pub fn crypto_provider() -> Arc<CryptoProvider> {
    CryptoProvider::get_default()
        .cloned()
        .unwrap_or_else(ring_provider)
}

/// A config with `store` as its roots and no client certificate.
///
/// Uses [`crypto_provider`], honoring any process-default [`CryptoProvider`]
/// installed by the host application and falling back to `ring`.
///
/// # Panics
///
/// Only if the active [`CryptoProvider`] does not support rustls's safe default
/// protocol versions (TLS 1.2 and 1.3).
#[must_use]
pub fn config_with_roots(store: rustls::RootCertStore) -> ClientConfig {
    ClientConfig::builder_with_provider(crypto_provider())
        .with_safe_default_protocol_versions()
        .expect("crypto provider supports the rustls default protocol versions")
        .with_root_certificates(store)
        .with_no_client_auth()
}

/// A [`ClientConfig`] trusting [`root_cert_store`]: TLS 1.2 and 1.3 on the
/// active [`crypto_provider`], with no client certificate.
///
/// # Panics
///
/// As [`config_with_roots`]: only if the active [`CryptoProvider`] does not
/// support rustls's safe default protocol versions.
#[must_use]
pub fn default_tls_config() -> ClientConfig {
    // Built once per process: the roots are (`SSL_CERT_FILE` is read once),
    // and the card, JWKS and token fetches each asked for a fresh config,
    // about 150 certificates extended into a new store, per call (audit
    // N-B-6). A `ClientConfig` clones by reference counting.
    static DEFAULT: std::sync::LazyLock<ClientConfig> =
        std::sync::LazyLock::new(|| config_with_roots(root_cert_store()));
    DEFAULT.clone()
}

/// Async counterpart of [`default_tls_config`] that loads `SSL_CERT_FILE` /
/// `SSL_CERT_DIR` on Tokio's blocking thread pool so async worker threads never
/// execute blocking `std::fs` calls.
#[must_use]
pub async fn default_tls_config_async() -> ClientConfig {
    tokio::task::spawn_blocking(default_tls_config)
        .await
        .unwrap_or_else(|_| default_tls_config())
}

/// Async counterpart of [`env_roots`] that offloads the one-time
/// `SSL_CERT_FILE` / `SSL_CERT_DIR` disk read onto Tokio's blocking pool.
#[must_use]
pub async fn env_roots_async() -> &'static [CertificateDer<'static>] {
    tokio::task::spawn_blocking(env_roots)
        .await
        .unwrap_or_else(|_| env_roots())
}

/// Mozilla's roots, plus those the environment names (module docs).
#[must_use]
pub fn root_cert_store() -> rustls::RootCertStore {
    with_env_roots(env_roots())
}

/// Mozilla's roots plus `extra`.
fn with_env_roots(extra: &[CertificateDer<'static>]) -> rustls::RootCertStore {
    let mut store = rustls::RootCertStore::empty();
    store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    for cert in extra {
        // Each was parsed once; a duplicate of a Mozilla root is harmless.
        let _ = store.add(cert.clone());
    }
    store
}

/// The certificates `SSL_CERT_FILE` and `SSL_CERT_DIR` name, read once per
/// process.
#[must_use]
pub fn env_roots() -> &'static [CertificateDer<'static>] {
    static ROOTS: std::sync::OnceLock<Vec<CertificateDer<'static>>> = std::sync::OnceLock::new();
    ROOTS.get_or_init(|| {
        read_env_roots(
            std::env::var_os("SSL_CERT_FILE").as_deref(),
            std::env::var_os("SSL_CERT_DIR").as_deref(),
        )
    })
}

/// The certificates in each file of `files` and in each directory of `dirs`
/// (both `:`-separated on Unix, `;` on Windows, as `PATH`): the files first,
/// then each directory's files in name order.
#[must_use]
pub fn read_env_roots(
    files: Option<&std::ffi::OsStr>,
    dirs: Option<&std::ffi::OsStr>,
) -> Vec<CertificateDer<'static>> {
    use rustls_pki_types::pem::PemObject;

    // Files named outright, and files found in directories: a file named
    // outright that holds no certificate is a mistake (a wrong path, a bundle
    // in another format) and is warned of, while a directory of hashed links
    // holds non-PEM files as a matter of course.
    let named: Vec<std::path::PathBuf> = files
        .map(|f| std::env::split_paths(f).collect())
        .unwrap_or_default();
    let mut found_in_dirs: Vec<std::path::PathBuf> = Vec::new();
    for dir in dirs
        .map(|d| std::env::split_paths(d).collect::<Vec<_>>())
        .unwrap_or_default()
    {
        match std::fs::read_dir(&dir) {
            Ok(entries) => {
                let mut found: Vec<_> = entries
                    .filter_map(Result::ok)
                    .map(|e| e.path())
                    .filter(|p| p.is_file())
                    .collect();
                found.sort();
                found_in_dirs.extend(found);
            }
            Err(_e) => {
                trace_warn!(dir = %dir.display(), error = %_e, "SSL_CERT_DIR: cannot read; skipped");
            }
        }
    }
    let mut certs = Vec::new();
    let paths = named
        .iter()
        .map(|p| (p, true))
        .chain(found_in_dirs.iter().map(|p| (p, false)));
    for (path, named_outright) in paths.filter(|(p, _)| !p.as_os_str().is_empty()) {
        match std::fs::read(path) {
            Ok(pem) => {
                let before = certs.len();
                // Only what parses is kept.
                certs.extend(CertificateDer::pem_slice_iter(&pem).filter_map(Result::ok));
                if certs.len() == before {
                    if named_outright {
                        trace_warn!(
                            file = %path.display(),
                            "SSL_CERT_FILE: the file holds no PEM certificate; it adds no trusted root"
                        );
                    } else {
                        trace_debug!(file = %path.display(), "SSL_CERT_DIR: no PEM certificate in file");
                    }
                }
            }
            Err(_e) => {
                trace_warn!(file = %path.display(), error = %_e, "SSL_CERT_*: cannot read; skipped");
            }
        }
    }
    certs
}

#[cfg(test)]
mod tests;
