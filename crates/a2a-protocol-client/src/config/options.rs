// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Grouped configuration sub-structs for [`ClientBuilder`](crate::ClientBuilder).
//!
//! - [`Timeouts`]: unary, blocking-send, connect, and stream timeouts.
//! - [`TlsOptions`]: TLS roots, mutual TLS identity, post-quantum TLS policy,
//!   and credential/webhook transport security rules.
//! - `GrpcOptions` (`grpc` feature): bare-address policy, HTTP/2 keep-alive,
//!   wire compression, message-size ceiling, and gRPC TLS configuration.

use std::time::Duration;

#[cfg(feature = "grpc")]
use super::GrpcBareAddressScheme;
use super::stream_defaults::{DEFAULT_STREAM_FIRST_EVENT_TIMEOUT, DEFAULT_STREAM_IDLE_TIMEOUT};

/// Default per-request timeout for non-streaming calls (30 seconds).
pub(crate) const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Default TCP connection timeout (10 seconds).
pub(crate) const DEFAULT_CONNECTION_TIMEOUT: Duration = Duration::from_secs(10);
/// Default timeout for establishing a stream (30 seconds).
pub(crate) const DEFAULT_STREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

// ── Timeouts ──────────────────────────────────────────────────────────────────

/// Grouped timeout settings for [`ClientBuilder::with_timeouts`](crate::ClientBuilder::with_timeouts)
/// and [`ClientConfig::with_timeouts`](crate::ClientConfig::with_timeouts).
///
/// # Example
///
/// ```rust
/// use std::time::Duration;
/// use a2a_protocol_client::Timeouts;
///
/// let timeouts = Timeouts::new()
///     .with_request_timeout(Duration::from_secs(15))
///     .with_stream_idle_timeout(Some(Duration::from_secs(120)));
/// assert_eq!(timeouts.request_timeout, Duration::from_secs(15));
/// assert_eq!(timeouts.stream_idle_timeout, Some(Duration::from_secs(120)));
/// ```
#[derive(Clone, Copy, Eq)]
#[non_exhaustive]
pub struct Timeouts {
    /// Per-request timeout for non-streaming calls (except blocking `SendMessage`).
    /// Defaults to 30 seconds.
    pub request_timeout: Duration,
    /// Timeout for a blocking `SendMessage` waiting for the agent's turn to end.
    /// Defaults to [`DEFAULT_SEND_TIMEOUT`](crate::transport::DEFAULT_SEND_TIMEOUT) (10 minutes).
    pub send_timeout: Duration,
    /// TCP connection timeout. Defaults to 10 seconds.
    pub connection_timeout: Duration,
    /// Timeout for establishing a stream (headers or error body). Defaults to 30 seconds.
    pub stream_connect_timeout: Duration,
    /// Timeout waiting for the first stream event or keep-alive. Defaults to 5 minutes.
    pub stream_first_event_timeout: Duration,
    /// Maximum idle gap between stream bytes; `None` disables the bound. Defaults to 5 minutes.
    pub stream_idle_timeout: Option<Duration>,
    /// Tracks whether [`Self::with_connection_timeout`] was explicitly called so
    /// [`ClientBuilder::with_timeouts`](crate::ClientBuilder::with_timeouts) can
    /// detect pool conflicts even when set to the 10-second default.
    pub(crate) connection_timeout_set: bool,
}

impl std::fmt::Debug for Timeouts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Timeouts")
            .field("request_timeout", &self.request_timeout)
            .field("send_timeout", &self.send_timeout)
            .field("connection_timeout", &self.connection_timeout)
            .field("stream_connect_timeout", &self.stream_connect_timeout)
            .field(
                "stream_first_event_timeout",
                &self.stream_first_event_timeout,
            )
            .field("stream_idle_timeout", &self.stream_idle_timeout)
            .finish_non_exhaustive()
    }
}

impl PartialEq for Timeouts {
    fn eq(&self, other: &Self) -> bool {
        self.request_timeout == other.request_timeout
            && self.send_timeout == other.send_timeout
            && self.connection_timeout == other.connection_timeout
            && self.stream_connect_timeout == other.stream_connect_timeout
            && self.stream_first_event_timeout == other.stream_first_event_timeout
            && self.stream_idle_timeout == other.stream_idle_timeout
    }
}

impl Timeouts {
    /// Creates a [`Timeouts`] with the SDK defaults.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            send_timeout: crate::transport::DEFAULT_SEND_TIMEOUT,
            connection_timeout: DEFAULT_CONNECTION_TIMEOUT,
            stream_connect_timeout: DEFAULT_STREAM_CONNECT_TIMEOUT,
            stream_first_event_timeout: DEFAULT_STREAM_FIRST_EVENT_TIMEOUT,
            stream_idle_timeout: Some(DEFAULT_STREAM_IDLE_TIMEOUT),
            connection_timeout_set: false,
        }
    }

    /// Sets [`request_timeout`](Self::request_timeout).
    #[must_use]
    pub const fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Sets [`send_timeout`](Self::send_timeout).
    #[must_use]
    pub const fn with_send_timeout(mut self, timeout: Duration) -> Self {
        self.send_timeout = timeout;
        self
    }

    /// Sets [`connection_timeout`](Self::connection_timeout).
    #[must_use]
    pub const fn with_connection_timeout(mut self, timeout: Duration) -> Self {
        self.connection_timeout = timeout;
        self.connection_timeout_set = true;
        self
    }

    /// Sets [`stream_connect_timeout`](Self::stream_connect_timeout).
    #[must_use]
    pub const fn with_stream_connect_timeout(mut self, timeout: Duration) -> Self {
        self.stream_connect_timeout = timeout;
        self
    }

    /// Sets [`stream_first_event_timeout`](Self::stream_first_event_timeout).
    #[must_use]
    pub const fn with_stream_first_event_timeout(mut self, timeout: Duration) -> Self {
        self.stream_first_event_timeout = timeout;
        self
    }

    /// Sets [`stream_idle_timeout`](Self::stream_idle_timeout).
    #[must_use]
    pub const fn with_stream_idle_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.stream_idle_timeout = timeout;
        self
    }
}

impl Default for Timeouts {
    fn default() -> Self {
        Self::new()
    }
}

// ── TlsOptions ────────────────────────────────────────────────────────────────

#[derive(Clone, Default)]
pub(crate) enum TlsMode {
    /// Keep the client's default TLS behavior.
    #[default]
    Default,
    /// Disable TLS (plain HTTP only; `https://` endpoints are refused).
    Disabled,
    /// Use an explicit `rustls::ClientConfig`.
    #[cfg(feature = "tls-rustls")]
    Custom(std::sync::Arc<rustls::ClientConfig>),
    /// Build a `rustls::ClientConfig` from extra roots, mTLS identity, and
    /// post-quantum policy when the client is built.
    #[cfg(feature = "tls-rustls")]
    Builder(crate::tls::TlsConfigBuilder),
}

/// Grouped TLS and transport-security options for
/// [`ClientBuilder::with_tls_options`](crate::ClientBuilder::with_tls_options).
///
/// Combines TLS configuration (disabled, default rustls, explicit
/// `rustls::ClientConfig`, or PEM roots / mutual TLS identity / post-quantum
/// policy behind `tls-rustls`, applied to HTTP and WebSocket bindings; gRPC
/// TLS is configured via `GrpcOptions::with_tls_config`) with
/// credential-transport and webhook HTTPS policies. Private key bytes are held
/// inside `Zeroizing` buffers and are never written by [`std::fmt::Debug`].
///
/// # Example
///
/// ```rust
/// use a2a_protocol_client::TlsOptions;
///
/// let tls = TlsOptions::new()
///     .require_https_credentials()
///     .require_https_webhooks(true);
/// assert_eq!(tls.https_webhooks_required(), Some(true));
/// ```
#[derive(Clone, Default)]
#[non_exhaustive]
pub struct TlsOptions {
    pub(crate) mode: TlsMode,
    pub(crate) allow_plaintext_credentials: Option<bool>,
    pub(crate) require_https_webhooks: Option<bool>,
}

impl std::fmt::Debug for TlsOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut s = f.debug_struct("TlsOptions");
        match &self.mode {
            TlsMode::Default => s.field("mode", &"default"),
            TlsMode::Disabled => s.field("mode", &"disabled"),
            #[cfg(feature = "tls-rustls")]
            TlsMode::Custom(_) => s.field("mode", &"custom"),
            #[cfg(feature = "tls-rustls")]
            TlsMode::Builder(builder) => s.field("mode", builder),
        };
        s.field(
            "allow_plaintext_credentials",
            &self.allow_plaintext_credentials,
        )
        .field("require_https_webhooks", &self.require_https_webhooks)
        .finish()
    }
}

impl TlsOptions {
    /// Creates a [`TlsOptions`] using the client's default TLS behavior.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            mode: TlsMode::Default,
            allow_plaintext_credentials: None,
            require_https_webhooks: None,
        }
    }

    /// Disables TLS: plain HTTP only, refusing `https://` endpoints at build time.
    #[must_use]
    pub const fn disabled() -> Self {
        Self {
            mode: TlsMode::Disabled,
            allow_plaintext_credentials: None,
            require_https_webhooks: None,
        }
    }

    /// Disables TLS on this option set (plain HTTP only).
    #[cfg_attr(not(feature = "tls-rustls"), allow(clippy::missing_const_for_fn))]
    #[must_use]
    pub fn without_tls(mut self) -> Self {
        self.mode = TlsMode::Disabled;
        self
    }

    /// Uses an explicit [`rustls::ClientConfig`] (`tls-rustls` feature).
    #[cfg(feature = "tls-rustls")]
    #[must_use]
    pub fn custom(config: rustls::ClientConfig) -> Self {
        Self::new().with_tls_config(config)
    }

    /// Replaces the TLS configuration with `config` (`tls-rustls` feature).
    #[cfg(feature = "tls-rustls")]
    #[must_use]
    pub fn with_tls_config(mut self, config: rustls::ClientConfig) -> Self {
        self.mode = TlsMode::Custom(std::sync::Arc::new(config));
        self
    }

    /// Adds PEM-encoded CA certificates (e.g. a private CA or pinned leaf)
    /// alongside the default root store (`tls-rustls` feature).
    #[cfg(feature = "tls-rustls")]
    #[must_use]
    pub fn with_extra_roots_pem(mut self, pem: impl Into<Vec<u8>>) -> Self {
        let builder = self.take_or_new_builder().with_extra_roots_pem(pem);
        self.mode = TlsMode::Builder(builder);
        self
    }

    /// Configures a PEM-encoded client certificate chain and private key for
    /// mutual TLS (`tls-rustls` feature).
    #[cfg(feature = "tls-rustls")]
    #[must_use]
    pub fn with_client_identity_pem(
        mut self,
        cert_chain_pem: impl Into<Vec<u8>>,
        key_pem: impl Into<Vec<u8>>,
    ) -> Self {
        let builder = self
            .take_or_new_builder()
            .with_client_identity_pem(cert_chain_pem, key_pem);
        self.mode = TlsMode::Builder(builder);
        self
    }

    /// Sets the [`PostQuantumTlsPolicy`](crate::tls::PostQuantumTlsPolicy)
    /// enforced by the built TLS configuration (`tls-rustls` feature).
    #[cfg(feature = "tls-rustls")]
    #[must_use]
    pub fn with_post_quantum_policy(mut self, policy: crate::tls::PostQuantumTlsPolicy) -> Self {
        let builder = self.take_or_new_builder().with_post_quantum_policy(policy);
        self.mode = TlsMode::Builder(builder);
        self
    }

    /// Refuses sending credentials over `http://` or `ws://` to non-loopback
    /// hosts (default fail-closed behavior).
    #[must_use]
    pub const fn require_https_credentials(mut self) -> Self {
        self.allow_plaintext_credentials = Some(false);
        self
    }

    /// Opts in to sending credentials over `http://` or `ws://` to non-loopback
    /// hosts with a warn-once log.
    #[must_use]
    pub const fn allow_plaintext_credentials(mut self) -> Self {
        self.allow_plaintext_credentials = Some(true);
        self
    }

    /// Controls whether non-loopback `http://` push-notification webhook URLs
    /// are refused before sending.
    #[must_use]
    pub const fn require_https_webhooks(mut self, require: bool) -> Self {
        self.require_https_webhooks = Some(require);
        self
    }

    /// Returns whether HTTPS webhooks were explicitly configured on this option set.
    #[must_use]
    pub const fn https_webhooks_required(&self) -> Option<bool> {
        self.require_https_webhooks
    }

    /// Materializes a `rustls::ClientConfig` when custom TLS settings were
    /// configured, or returns `Ok(None)` when default/disabled mode is active.
    ///
    /// # Errors
    ///
    /// Returns [`crate::ClientError::Transport`] if PEM parsing or the selected
    /// post-quantum TLS policy fails validation.
    #[cfg(feature = "tls-rustls")]
    pub fn build_rustls_config(&self) -> crate::ClientResult<Option<rustls::ClientConfig>> {
        match &self.mode {
            TlsMode::Default | TlsMode::Disabled => Ok(None),
            TlsMode::Custom(cfg) => Ok(Some((**cfg).clone())),
            TlsMode::Builder(builder) => builder.clone().build().map(Some),
        }
    }

    #[cfg(feature = "tls-rustls")]
    fn take_or_new_builder(&mut self) -> crate::tls::TlsConfigBuilder {
        match std::mem::take(&mut self.mode) {
            TlsMode::Builder(builder) => builder,
            _ => crate::tls::TlsConfigBuilder::new(),
        }
    }
}

// ── GrpcOptions ───────────────────────────────────────────────────────────────

/// Grouped gRPC transport options for
/// [`ClientBuilder::with_grpc_options`](crate::ClientBuilder::with_grpc_options)
/// (`grpc` feature).
///
/// # Example
///
/// ```rust
/// use std::time::Duration;
/// use a2a_protocol_client::{GrpcBareAddressScheme, GrpcCompression, GrpcOptions};
///
/// let grpc = GrpcOptions::new()
///     .with_bare_address_scheme(GrpcBareAddressScheme::Http)
///     .with_keep_alive(Duration::from_secs(60), Duration::from_secs(20))
///     .with_send_compression(GrpcCompression::Gzip)
///     .with_max_message_size(8 * 1024 * 1024);
/// assert_eq!(grpc.max_message_size, Some(8 * 1024 * 1024));
/// ```
#[cfg(feature = "grpc")]
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct GrpcOptions {
    /// Optional override for how a bare `host:port` gRPC target without a
    /// scheme is dialled. When `None`, preserves the builder's setting
    /// (default [`GrpcBareAddressScheme::HttpsExceptLoopback`]).
    pub bare_address_scheme: Option<GrpcBareAddressScheme>,
    /// Optional HTTP/2 PING keep-alive `(interval, timeout)`.
    pub keep_alive: Option<(Duration, Duration)>,
    /// Optional outbound gRPC request compression encoding.
    pub send_compression: Option<crate::transport::GrpcCompression>,
    /// Inbound gRPC response compression encodings advertised to the server.
    pub accept_compression: Vec<crate::transport::GrpcCompression>,
    /// Optional override for the maximum gRPC message size in bytes.
    /// When `None`, inherits [`ClientConfig::max_response_size`](crate::ClientConfig::max_response_size).
    pub max_message_size: Option<usize>,
    /// Optional TLS configuration for gRPC channels (`grpc-tls` feature).
    #[cfg(feature = "grpc-tls")]
    pub tls_config: Option<crate::transport::grpc::ClientTlsConfig>,
}

#[cfg(feature = "grpc")]
impl GrpcOptions {
    /// Creates a [`GrpcOptions`] with the SDK defaults.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets [`bare_address_scheme`](Self::bare_address_scheme).
    #[must_use]
    pub const fn with_bare_address_scheme(mut self, scheme: GrpcBareAddressScheme) -> Self {
        self.bare_address_scheme = Some(scheme);
        self
    }

    /// Sets [`keep_alive`](Self::keep_alive) (`(interval, timeout)`).
    #[must_use]
    pub const fn with_keep_alive(mut self, interval: Duration, timeout: Duration) -> Self {
        self.keep_alive = Some((interval, timeout));
        self
    }

    /// Sets [`send_compression`](Self::send_compression).
    #[must_use]
    pub const fn with_send_compression(
        mut self,
        encoding: crate::transport::GrpcCompression,
    ) -> Self {
        self.send_compression = Some(encoding);
        self
    }

    /// Sets [`accept_compression`](Self::accept_compression).
    #[must_use]
    pub fn with_accept_compression(
        mut self,
        encodings: impl IntoIterator<Item = crate::transport::GrpcCompression>,
    ) -> Self {
        self.accept_compression = encodings.into_iter().collect();
        self
    }

    /// Sets [`max_message_size`](Self::max_message_size) in bytes.
    #[must_use]
    pub const fn with_max_message_size(mut self, max_bytes: usize) -> Self {
        self.max_message_size = Some(max_bytes);
        self
    }

    /// Sets [`tls_config`](Self::tls_config) (`grpc-tls` feature).
    #[cfg(feature = "grpc-tls")]
    #[must_use]
    pub fn with_tls_config(mut self, tls: crate::transport::grpc::ClientTlsConfig) -> Self {
        self.tls_config = Some(tls);
        self
    }
}
