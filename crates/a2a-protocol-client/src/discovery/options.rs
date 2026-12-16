// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Request options and HTTP client construction for agent card discovery.

use std::collections::HashMap;
#[cfg(feature = "tls-rustls")]
use std::sync::Arc;
use std::time::Duration;

use super::CARD_FETCH_BUDGET;
#[cfg(doc)]
use super::{fetch_card_from_url, resolve_agent_card};
use crate::transport::HttpClient;

/// What a card fetch sends and how long it may take.
///
/// [`resolve_agent_card`] and [`fetch_card_from_url`] send no headers and
/// allow the whole call 30 seconds. Both were fixed until 0.12, which meant a
/// card behind authentication could not be fetched at all and the budget
/// could not be shortened for a peer that is expected to answer at once. The
/// `_with_options` variants take one of these instead.
///
/// The timeout is one deadline for connect, headers and body together — see
/// the note on the default — not a per-phase bound.
///
/// ```
/// use std::time::Duration;
/// use a2a_protocol_client::discovery::CardFetchOptions;
///
/// let options = CardFetchOptions::default()
///     .with_header("authorization", "Bearer s3cret")
///     .with_timeout(Duration::from_secs(5));
/// assert_eq!(options.timeout(), Duration::from_secs(5));
/// assert_eq!(options.headers().len(), 1);
/// assert!(!format!("{options:?}").contains("s3cret"));
/// ```
///
/// Its `Debug` prints header names, never values.
#[derive(Clone)]
pub struct CardFetchOptions {
    pub(super) headers: HashMap<String, String>,
    /// See [`with_jwks_header`](Self::with_jwks_header).
    #[cfg(feature = "signing")]
    pub(super) jwks_headers: HashMap<String, String>,
    pub(super) timeout: Duration,
    /// Keys a signed card must verify against; see
    /// [`with_signature_keys`](Self::with_signature_keys).
    #[cfg(feature = "signing")]
    pub(super) signature_keys: Option<a2a_protocol_types::signing::Jwks>,
    /// See [`with_require_signature`](Self::with_require_signature).
    #[cfg(feature = "signing")]
    pub(super) require_signature: bool,
    /// Post-quantum / classical signature verification policy; see
    /// [`with_signature_policy`](Self::with_signature_policy).
    #[cfg(feature = "signing")]
    pub(super) signature_policy: a2a_protocol_types::SignaturePolicy,
    /// Whether credential-bearing headers may be sent over plaintext `http://`
    /// to non-loopback hosts. Default: `false` (fail-closed).
    pub(super) allow_plaintext_credentials: bool,
    /// See [`with_tls_config`](Self::with_tls_config).
    #[cfg(feature = "tls-rustls")]
    pub(super) tls: Option<Arc<rustls::ClientConfig>>,
}

impl std::fmt::Debug for CardFetchOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut f = f.debug_struct("CardFetchOptions");
        f.field("header_names", &crate::redact::names(self.headers.keys()))
            .field("timeout", &self.timeout);
        if self.allow_plaintext_credentials {
            f.field("allow_plaintext_credentials", &true);
        }
        #[cfg(feature = "signing")]
        f.field(
            "jwks_header_names",
            &crate::redact::names(self.jwks_headers.keys()),
        );
        #[cfg(feature = "signing")]
        f.field("signature_keys", &self.signature_keys)
            .field("require_signature", &self.require_signature)
            .field("signature_policy", &self.signature_policy);
        // Whether a configuration was set, never what is in it.
        #[cfg(feature = "tls-rustls")]
        f.field("tls_config", &self.tls.is_some());
        f.finish()
    }
}

impl Default for CardFetchOptions {
    /// No headers; the 30-second budget the plain functions use.
    fn default() -> Self {
        Self {
            headers: HashMap::new(),
            #[cfg(feature = "signing")]
            jwks_headers: HashMap::new(),
            timeout: CARD_FETCH_BUDGET,
            allow_plaintext_credentials: false,
            #[cfg(feature = "signing")]
            signature_keys: None,
            #[cfg(feature = "signing")]
            require_signature: true,
            #[cfg(feature = "signing")]
            signature_policy: a2a_protocol_types::SignaturePolicy::HybridOrClassical,
            #[cfg(feature = "tls-rustls")]
            tls: None,
        }
    }
}

impl CardFetchOptions {
    /// Verifies the card's server against `tls` instead of the roots
    /// [`default_tls_config`](crate::tls::default_tls_config) trusts: an agent
    /// behind a private CA, or one that asks for a client certificate
    /// ([`tls_config_from_pem`](crate::tls::tls_config_from_pem) builds one
    /// from PEM). `jwks::fetch_jwks` (feature `signing`) honours it too, so
    /// the key server a signed card's keys come from can be private as well.
    ///
    /// Until 2026-10-31 the card resolver and the JWK Set fetch had no TLS
    /// option at all: only `SSL_CERT_FILE` reached them, so an agent behind a
    /// private CA could be called (`ClientBuilder::with_tls_config`) but not
    /// discovered in code (audit B-03).
    #[cfg(feature = "tls-rustls")]
    #[must_use]
    pub fn with_tls_config(mut self, tls: rustls::ClientConfig) -> Self {
        self.tls = Some(Arc::new(tls));
        self
    }

    /// The HTTP client a fetch with these options uses.
    #[cfg(feature = "tls-rustls")]
    pub(crate) fn https_client(&self) -> crate::tls::HttpsClient {
        self.tls
            .as_deref()
            .map_or_else(crate::tls::build_https_client, |tls| {
                crate::tls::build_https_client_with_config(tls.clone())
            })
    }

    /// The HTTP client a fetch with these options uses, with `host` pinned to
    /// `addrs` so DNS cannot rebind between SSRF validation and TCP connect.
    #[cfg(all(feature = "tls-rustls", feature = "signing"))]
    pub(crate) fn https_client_pinned(
        &self,
        host: &str,
        addrs: Vec<std::net::SocketAddr>,
    ) -> crate::tls::HttpsClient {
        let tls = self
            .tls
            .as_deref()
            .cloned()
            .unwrap_or_else(crate::tls::default_tls_config);
        crate::https_client::build_pinned_addrs_https_client(
            tls,
            Duration::from_secs(10),
            host,
            addrs,
        )
    }

    /// Adds one header to the request. An invalid name or value is reported
    /// by the fetch as [`ClientError::Transport`](crate::error::ClientError::Transport), not here.
    #[must_use]
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.insert(name.into(), value.into());
        self
    }

    /// Verifies a signed card against `keys` before returning it (spec §14:
    /// clients SHOULD verify signatures when present). A card that carries
    /// signatures is returned only if at least one verifies against a key in
    /// `keys`, matched by `kid`; otherwise the fetch fails with
    /// [`ClientError::Protocol`](crate::error::ClientError::Protocol).
    ///
    /// An unsigned card fails the fetch too, unless
    /// [`with_require_signature(false)`](Self::with_require_signature) says
    /// otherwise: anyone able to alter a card on its way can also remove its
    /// signatures, so a fetch that returned an unsigned card would return the
    /// altered one unverified.
    ///
    /// The keys are the caller's trust decision: from a trusted store, or
    /// from [`fetch_jwks`](crate::jwks::fetch_jwks) on a URL the caller
    /// trusts. A `jku` named inside the card is not followed, since the card
    /// being checked cannot vouch for its own keys.
    #[cfg(feature = "signing")]
    #[must_use]
    pub fn with_signature_keys(mut self, keys: a2a_protocol_types::signing::Jwks) -> Self {
        self.signature_keys = Some(keys);
        self
    }

    /// Whether a fetch with [`with_signature_keys`](Self::with_signature_keys)
    /// refuses a card that carries no signature. Default: `true`.
    ///
    /// `false` verifies signatures only when present, which is all §14 asks,
    /// for a caller whose agents are not all signed: a signed card must still
    /// verify, and an unsigned one is returned as it is. It accepts a card
    /// whose signatures were removed on the way, too; the caller decides
    /// whether an unsigned card is good enough. Without signature keys
    /// nothing is verified and this has no effect.
    #[cfg(feature = "signing")]
    #[must_use]
    pub const fn with_require_signature(mut self, require: bool) -> Self {
        self.require_signature = require;
        self
    }

    /// Sets the [`SignaturePolicy`](a2a_protocol_types::SignaturePolicy)
    /// enforced when verifying signed agent cards against
    /// [`with_signature_keys`](Self::with_signature_keys).
    ///
    /// Default: [`SignaturePolicy::HybridOrClassical`](a2a_protocol_types::SignaturePolicy::HybridOrClassical).
    /// Set [`SignaturePolicy::PostQuantumOnly`](a2a_protocol_types::SignaturePolicy::PostQuantumOnly)
    /// to require an RFC 9964 ML-DSA signature (`ML-DSA-44`, `ML-DSA-65`, or
    /// `ML-DSA-87`), or [`SignaturePolicy::Cnsa20`](a2a_protocol_types::SignaturePolicy::Cnsa20)
    /// to require `ML-DSA-87`.
    #[cfg(feature = "signing")]
    #[must_use]
    pub const fn with_signature_policy(
        mut self,
        policy: a2a_protocol_types::SignaturePolicy,
    ) -> Self {
        self.signature_policy = policy;
        self
    }

    /// Returns the configured [`SignaturePolicy`](a2a_protocol_types::SignaturePolicy).
    #[cfg(feature = "signing")]
    #[must_use]
    pub const fn signature_policy(&self) -> a2a_protocol_types::SignaturePolicy {
        self.signature_policy
    }

    /// Adds one header to a JWK Set fetch ([`fetch_jwks`](crate::jwks::fetch_jwks))
    /// and to nothing else.
    ///
    /// A key server is another trust domain than the agent: the headers of
    /// [`with_header`](Self::with_header), an `Authorization` or a `Cookie` for
    /// the card, are never sent to it. Set here what a key server itself asks
    /// for, such as a bearer token for a private key store. An invalid name or
    /// value is reported by the fetch as [`ClientError::Transport`](crate::error::ClientError::Transport), not here.
    ///
    /// Until 2026-11-06 `fetch_jwks` sent the headers of `with_header` to the
    /// key server too (RFC 8725 section 3.10 advises against cookies in a key
    /// fetch); a caller that relied on that sets them here.
    #[cfg(feature = "signing")]
    #[must_use]
    pub fn with_jwks_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.jwks_headers.insert(name.into(), value.into());
        self
    }

    /// Replaces the headers sent with the request.
    #[must_use]
    pub fn with_headers(mut self, headers: HashMap<String, String>) -> Self {
        self.headers = headers;
        self
    }

    /// Sets the budget for the whole fetch: connect, headers and body.
    #[must_use]
    pub const fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Refuses sending credential-bearing headers over plaintext `http://` to
    /// non-loopback hosts (the default).
    #[must_use]
    pub const fn require_https_credentials(mut self) -> Self {
        self.allow_plaintext_credentials = false;
        self
    }

    /// Explicitly opts in to sending credential-bearing headers over plaintext
    /// `http://` to non-loopback hosts (for local or tunneled development only).
    #[must_use]
    pub const fn allow_plaintext_credentials(mut self) -> Self {
        self.allow_plaintext_credentials = true;
        self
    }

    /// The headers the request will carry.
    #[must_use]
    pub const fn headers(&self) -> &HashMap<String, String> {
        &self.headers
    }

    /// The headers a JWK Set fetch will carry besides `Accept`; see
    /// [`with_jwks_header`](Self::with_jwks_header).
    #[cfg(feature = "signing")]
    #[must_use]
    pub const fn jwks_headers(&self) -> &HashMap<String, String> {
        &self.jwks_headers
    }

    /// The budget for the whole fetch.
    #[must_use]
    pub const fn timeout(&self) -> Duration {
        self.timeout
    }
}

/// The HTTP client a fetch with these options uses, in either feature
/// set: with `tls-rustls`, [`CardFetchOptions::https_client`]; without
/// it, a plain-HTTP client with the same 10 s connect timeout.
#[cfg(feature = "tls-rustls")]
pub(crate) fn http_client(options: &CardFetchOptions) -> HttpClient {
    options.https_client()
}

/// Without `tls-rustls` the options carry no TLS configuration: a plain-HTTP
/// client with the same 10 s connect timeout.
// No test can kill cargo-mutants' `Default::default()` here (ADR 0006): the
// gate builds with every feature, where this function is compiled out, and
// in a build without `tls-rustls`, the only one that has it, hyper-util's
// `Client` has no `Default` (E0277, checked 2026-11-06), so the mutant does
// not compile.
#[cfg(not(feature = "tls-rustls"))]
pub(crate) fn http_client(_options: &CardFetchOptions) -> HttpClient {
    crate::transport::plain_http_client(Duration::from_secs(10))
}
