// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Post-quantum TLS 1.3 policies, FIPS 140-3 runtime enforcement, and
//! cryptographic-inventory telemetry for completed handshakes.
//!
//! By default, outbound and inbound TLS configurations prefer hybrid
//! post-quantum key exchange (`X25519MLKEM768`, NIST FIPS 203 + X25519) while
//! permitting interoperability with classical TLS peers
//! ([`PostQuantumTlsPolicy::HybridPreferred`]). Stricter deployments can
//! require post-quantum key exchange ([`PostQuantumTlsPolicy::HybridRequired`])
//! or enforce NSA CNSA 2.0 transport parameters (`TLSv1.3`, `MLKEM1024`,
//! `TLS13_AES_256_GCM_SHA384`) via [`PostQuantumTlsPolicy::Cnsa20`].
//!
//! Completed handshakes can be inspected with [`observe_tls_negotiation`],
//! which emits structured `tracing` warnings whenever a connection falls back
//! to classical-only key exchange to support cryptographic-inventory tracking
//! (NSA PP-26-4956).

use std::fmt;
use std::sync::Arc;

use rustls::crypto::{CryptoProvider, SupportedKxGroup};
use rustls::{CipherSuite, CommonState, NamedGroup, ProtocolVersion, SupportedProtocolVersion};

/// Post-quantum TLS 1.3 negotiation policy.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PostQuantumTlsPolicy {
    /// Prefer post-quantum / hybrid key exchange (`X25519MLKEM768`) ahead of
    /// classical groups while allowing fallback to classical TLS 1.3 and
    /// TLS 1.2 peers.
    ///
    /// Classical-only fallbacks are flagged by [`observe_tls_negotiation`].
    #[default]
    HybridPreferred,
    /// Require TLS 1.3 and a post-quantum or hybrid post-quantum key exchange
    /// group (`X25519MLKEM768`, `secp256r1MLKEM768`, `MLKEM1024`, or
    /// `MLKEM768`). Classical-only peers and TLS 1.2 are refused.
    HybridRequired,
    /// Enforce NSA CNSA 2.0 transport parameters: TLS 1.3 only, `MLKEM1024`
    /// key exchange (NIST FIPS 203 Category 5), and
    /// `TLS13_AES_256_GCM_SHA384`.
    Cnsa20,
}

/// Failure returned when a [`CryptoProvider`] cannot satisfy a
/// [`PostQuantumTlsPolicy`] or FIPS 140-3 requirement.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TlsPolicyError {
    /// The base provider exposes no post-quantum or hybrid key exchange group
    /// required by `policy`.
    MissingPostQuantumKxGroup {
        /// The policy that could not be satisfied.
        policy: PostQuantumTlsPolicy,
    },
    /// The base provider does not expose `MLKEM1024` key exchange required by
    /// [`PostQuantumTlsPolicy::Cnsa20`].
    MissingMlKem1024,
    /// The base provider does not expose `TLS13_AES_256_GCM_SHA384` required
    /// by [`PostQuantumTlsPolicy::Cnsa20`].
    MissingAes256GcmSha384,
    /// The provider is not operating in FIPS 140-3 validated mode.
    FipsModeRequired,
    /// `rustls` rejected the protocol version / provider combination.
    Rustls(String),
}

impl fmt::Display for TlsPolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingPostQuantumKxGroup { policy } => write!(
                f,
                "TLS policy {policy:?} requires a post-quantum key exchange group \
                 (e.g. X25519MLKEM768), but the active rustls CryptoProvider exposes none"
            ),
            Self::MissingMlKem1024 => write!(
                f,
                "TLS policy Cnsa20 requires MLKEM1024 key exchange, \
                 but the active rustls CryptoProvider does not expose it"
            ),
            Self::MissingAes256GcmSha384 => write!(
                f,
                "TLS policy Cnsa20 requires TLS13_AES_256_GCM_SHA384, \
                 but the active rustls CryptoProvider does not expose it"
            ),
            Self::FipsModeRequired => write!(
                f,
                "FIPS 140-3 mode is required, but the active rustls CryptoProvider \
                 is not operating in FIPS mode (enable aws-lc-rs/fips and rustls/fips)"
            ),
            Self::Rustls(detail) => write!(f, "TLS policy configuration error: {detail}"),
        }
    }
}

impl std::error::Error for TlsPolicyError {}

/// Returns `true` when `group` is a post-quantum or hybrid post-quantum key
/// exchange group (`X25519MLKEM768`, `secp256r1MLKEM768`, `MLKEM768`, or
/// `MLKEM1024`).
#[must_use]
pub const fn is_post_quantum_kx_group(group: NamedGroup) -> bool {
    matches!(
        group,
        NamedGroup::X25519MLKEM768
            | NamedGroup::secp256r1MLKEM768
            | NamedGroup::MLKEM768
            | NamedGroup::MLKEM1024
    )
}

/// Preference rank used to order key exchange groups with hybrid/PQ groups
/// ahead of classical groups.
#[must_use]
pub(crate) const fn pq_kx_preference_rank(group: NamedGroup) -> u8 {
    match group {
        NamedGroup::X25519MLKEM768 => 0,
        NamedGroup::secp256r1MLKEM768 => 1,
        NamedGroup::MLKEM1024 => 2,
        NamedGroup::MLKEM768 => 3,
        _ => 4,
    }
}

fn is_pq_preferred_order(groups: &[&'static dyn SupportedKxGroup]) -> bool {
    groups
        .windows(2)
        .all(|pair| pq_kx_preference_rank(pair[0].name()) <= pq_kx_preference_rank(pair[1].name()))
}

/// Derives a [`CryptoProvider`] enforcing `policy` from `base`.
///
/// - [`PostQuantumTlsPolicy::HybridPreferred`]: preserves `base` (without
///   re-allocating when `base.kx_groups` is already ordered PQ-first) and
///   orders post-quantum/hybrid key exchange groups ahead of classical groups.
/// - [`PostQuantumTlsPolicy::HybridRequired`]: retains only post-quantum and
///   hybrid key exchange groups; fails closed when `base` provides none.
/// - [`PostQuantumTlsPolicy::Cnsa20`]: retains only `MLKEM1024` key exchange
///   and `TLS13_AES_256_GCM_SHA384`; fails closed if either is absent.
///
/// # Errors
///
/// Returns [`TlsPolicyError`] when `base` does not provide the key exchange
/// groups or cipher suites required by `policy`.
pub fn provider_for_policy(
    base: Arc<CryptoProvider>,
    policy: PostQuantumTlsPolicy,
) -> Result<Arc<CryptoProvider>, TlsPolicyError> {
    match policy {
        PostQuantumTlsPolicy::HybridPreferred => {
            if is_pq_preferred_order(&base.kx_groups) {
                return Ok(base);
            }
            let mut provider = (*base).clone();
            provider
                .kx_groups
                .sort_by_key(|group| pq_kx_preference_rank(group.name()));
            Ok(Arc::new(provider))
        }
        PostQuantumTlsPolicy::HybridRequired => {
            let mut kx_groups: Vec<&'static dyn SupportedKxGroup> = base
                .kx_groups
                .iter()
                .copied()
                .filter(|group| is_post_quantum_kx_group(group.name()))
                .collect();
            if kx_groups.is_empty() {
                return Err(TlsPolicyError::MissingPostQuantumKxGroup { policy });
            }
            kx_groups.sort_by_key(|group| pq_kx_preference_rank(group.name()));
            let mut provider = (*base).clone();
            provider.kx_groups = kx_groups;
            Ok(Arc::new(provider))
        }
        PostQuantumTlsPolicy::Cnsa20 => {
            let kx_groups: Vec<&'static dyn SupportedKxGroup> = base
                .kx_groups
                .iter()
                .copied()
                .filter(|group| group.name() == NamedGroup::MLKEM1024)
                .collect();
            if kx_groups.is_empty() {
                return Err(TlsPolicyError::MissingMlKem1024);
            }
            let cipher_suites: Vec<rustls::SupportedCipherSuite> = base
                .cipher_suites
                .iter()
                .copied()
                .filter(|cs| cs.suite() == CipherSuite::TLS13_AES_256_GCM_SHA384)
                .collect();
            if cipher_suites.is_empty() {
                return Err(TlsPolicyError::MissingAes256GcmSha384);
            }
            let mut provider = (*base).clone();
            provider.kx_groups = kx_groups;
            provider.cipher_suites = cipher_suites;
            Ok(Arc::new(provider))
        }
    }
}

static TLS13_ONLY: &[&SupportedProtocolVersion] = &[&rustls::version::TLS13];

/// Returns the rustls protocol version slice permitted by `policy`.
///
/// - [`PostQuantumTlsPolicy::HybridPreferred`]: TLS 1.3 and TLS 1.2
///   (`rustls::DEFAULT_VERSIONS`) for classical fallback interoperability.
/// - [`PostQuantumTlsPolicy::HybridRequired`] and
///   [`PostQuantumTlsPolicy::Cnsa20`]: TLS 1.3 only.
#[must_use]
pub const fn protocol_versions_for_policy(
    policy: PostQuantumTlsPolicy,
) -> &'static [&'static SupportedProtocolVersion] {
    match policy {
        PostQuantumTlsPolicy::HybridPreferred => rustls::DEFAULT_VERSIONS,
        PostQuantumTlsPolicy::HybridRequired | PostQuantumTlsPolicy::Cnsa20 => TLS13_ONLY,
    }
}

/// Verifies at runtime that `provider` is operating in FIPS 140-3 validated
/// mode (`provider.fips()`).
///
/// Downstream FIPS binaries activate FIPS via Cargo feature unification
/// (`aws-lc-rs/fips` and `rustls/fips`) and can call this guard at startup to
/// fail closed if the binary was built without FIPS mode active.
///
/// # Errors
///
/// Returns [`TlsPolicyError::FipsModeRequired`] when `provider.fips()` is
/// `false`.
pub fn require_fips(provider: &CryptoProvider) -> Result<(), TlsPolicyError> {
    if provider.fips() {
        Ok(())
    } else {
        Err(TlsPolicyError::FipsModeRequired)
    }
}

/// Cryptographic parameters negotiated on a TLS handshake, for
/// cryptographic-inventory reporting (NSA PP-26-4956).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TlsNegotiationReport {
    /// Negotiated TLS protocol version, if the handshake has agreed one.
    pub protocol_version: Option<ProtocolVersion>,
    /// Negotiated TLS cipher suite, if the handshake has agreed one.
    pub cipher_suite: Option<CipherSuite>,
    /// Negotiated key exchange group, if a key exchange completed.
    pub key_exchange_group: Option<NamedGroup>,
    /// `true` when `key_exchange_group` is a post-quantum or hybrid
    /// post-quantum group ([`is_post_quantum_kx_group`]).
    pub is_post_quantum: bool,
}

/// Inspects a TLS connection state and returns its negotiated parameters.
///
/// Emits a structured `tracing::warn!` whenever a completed handshake
/// negotiated classical-only key exchange (supporting NSA PP-26-4956
/// cryptographic-inventory auditing).
#[must_use]
pub fn observe_tls_negotiation(state: &CommonState, role: &str) -> TlsNegotiationReport {
    let _ = role;
    let protocol_version = state.protocol_version();
    let cipher_suite = state.negotiated_cipher_suite().map(|cs| cs.suite());
    let key_exchange_group = state
        .negotiated_key_exchange_group()
        .map(SupportedKxGroup::name);
    let is_post_quantum = key_exchange_group.is_some_and(is_post_quantum_kx_group);

    let report = TlsNegotiationReport {
        protocol_version,
        cipher_suite,
        key_exchange_group,
        is_post_quantum,
    };

    if !state.is_handshaking() && protocol_version.is_some() {
        if is_post_quantum {
            trace_debug!(
                role = role,
                protocol_version = ?protocol_version,
                cipher_suite = ?cipher_suite,
                key_exchange_group = ?key_exchange_group,
                is_post_quantum = true,
                "TLS handshake negotiated post-quantum key exchange"
            );
        } else {
            trace_warn!(
                role = role,
                protocol_version = ?protocol_version,
                cipher_suite = ?cipher_suite,
                key_exchange_group = ?key_exchange_group,
                is_post_quantum = false,
                "TLS handshake negotiated classical-only key exchange (non-post-quantum fallback)"
            );
        }
    }

    report
}
