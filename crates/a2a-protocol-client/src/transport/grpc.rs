// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! gRPC transport implementation for the A2A client.
//!
//! [`GrpcTransport`] speaks the canonical `lf.a2a.v1.A2AService` — the
//! protobuf-native A2A v1.0 binding — and is wire-compatible with servers
//! from the official Go, Python, and Java A2A SDKs as well as this crate's
//! own [`GrpcDispatcher`](https://docs.rs/a2a-protocol-server). JSON params
//! from the client core are converted to typed protobuf messages via
//! [`a2a_protocol_types::proto`] before hitting the wire.
//!
//! Releases before 0.7 tunneled JSON inside a protobuf `bytes` envelope on
//! a non-standard service; that client was removed in 0.7 and the matching
//! server tunnel in 0.8. The canonical service is the only gRPC surface.
//!
//! # Configuration
//!
//! Use [`GrpcTransportConfig`] to control timeouts and message sizes.
//!
//! # Example
//!
//! ```rust,no_run
//! # async fn example() -> Result<(), a2a_protocol_client::error::ClientError> {
//! use a2a_protocol_client::transport::grpc::GrpcTransport;
//! use a2a_protocol_client::ClientBuilder;
//!
//! let transport = GrpcTransport::connect("http://localhost:50051").await?;
//! let client = ClientBuilder::new("http://localhost:50051")
//!     .with_custom_transport(transport)
//!     .build()?;
//! # Ok(())
//! # }
//! ```

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use a2a_protocol_types::proto as apb;
use a2a_protocol_types::proto::convert::ConvertError;
use tokio::sync::mpsc;
/// The tonic channel, URI, and generic gRPC service types taken by
/// [`GrpcTransport::from_channel`] and [`GrpcTransport::from_service`],
/// re-exported so callers need no direct `tonic` dependency.
pub use tonic::client::GrpcService;
pub use tonic::transport::{Channel, Uri};

pub use crate::config::GrpcBareAddressScheme;
use crate::error::{ClientError, ClientResult};
use crate::streaming::EventStream;
use crate::transport::Transport;
/// The tonic TLS types [`GrpcTransportConfig::with_tls_config`] takes,
/// re-exported so a caller needs no direct tonic dependency.
#[cfg(feature = "grpc-tls")]
pub use tonic::transport::{Certificate, ClientTlsConfig, Identity};

/// Wire compression algorithm for gRPC messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum GrpcCompression {
    /// `gzip` compression (RFC 1952).
    Gzip,
    /// `zstd` compression (RFC 8878).
    Zstd,
}

impl GrpcCompression {
    #[must_use]
    pub(crate) const fn to_tonic(self) -> tonic::codec::CompressionEncoding {
        match self {
            Self::Gzip => tonic::codec::CompressionEncoding::Gzip,
            Self::Zstd => tonic::codec::CompressionEncoding::Zstd,
        }
    }
}

fn dedup_compression(encodings: impl IntoIterator<Item = GrpcCompression>) -> Vec<GrpcCompression> {
    let mut out = Vec::new();
    for enc in encodings {
        if !out.contains(&enc) {
            out.push(enc);
        }
    }
    out
}

// Committed tonic client glue for `lf.a2a.v1.A2AService`.
// Message types live in `a2a_protocol_types::proto` via `extern_path`.
#[cfg(feature = "compat-v0")]
mod a2a_v03;
mod lf_a2a_v1;
#[cfg(feature = "compat-v0")]
mod v03;

use lf_a2a_v1::a2a_service_client::A2aServiceClient;

// ── GrpcTransportConfig ─────────────────────────────────────────────────────

/// The gRPC client's TLS configuration when the caller gives none: tonic's
/// bundled roots plus those `SSL_CERT_FILE` and `SSL_CERT_DIR` name, the roots
/// the HTTP bindings, the card fetch and the JWKS fetch trust.
///
/// `ca_certificate` adds to the enabled roots, it does not replace them
/// (tonic 0.14 `service/tls.rs` builds one store from all of them). The
/// environment's roots are read only with the `tls-rustls` feature, which is
/// what reads them for every other path.
#[cfg(feature = "grpc-tls")]
fn default_client_tls() -> ClientTlsConfig {
    #[allow(unused_mut)]
    let mut tls = ClientTlsConfig::new().with_enabled_roots();
    #[cfg(feature = "tls-rustls")]
    for pem in crate::tls::env_roots_pem() {
        tls = tls.ca_certificate(Certificate::from_pem(pem));
    }
    tls
}

/// A gRPC TLS configuration from PEM, keeping the default roots.
///
/// The roots a client trusts by default, plus every certificate in
/// `extra_roots_pem`, and the client certificate chain and private key in
/// `client_identity_pem` (mutual TLS).
///
/// The gRPC counterpart of [`tls::tls_config_from_pem`](crate::tls::tls_config_from_pem),
/// which validates the same bytes: use that first to refuse a PEM that does not
/// parse. A configuration given to
/// [`ClientBuilder::with_grpc_tls_config`](crate::ClientBuilder::with_grpc_tls_config)
/// or [`GrpcTransportConfig::with_tls_config`] is exact, so one built here keeps
/// the default roots by starting from them.
#[cfg(feature = "grpc-tls")]
#[must_use]
pub fn tls_config_from_pem(
    extra_roots_pem: Option<&[u8]>,
    client_identity_pem: Option<(&[u8], &[u8])>,
) -> ClientTlsConfig {
    let mut tls = default_client_tls();
    if let Some(pem) = extra_roots_pem {
        tls = tls.ca_certificate(Certificate::from_pem(pem));
    }
    if let Some((chain, key)) = client_identity_pem {
        tls = tls.identity(Identity::from_pem(chain, key));
    }
    tls
}

/// How much later than the client's own timer the deadline sent to the server
/// (`grpc-timeout`) expires.
///
/// Both are the same setting. Were they equal, tonic's would sometimes fire
/// first, and that surfaces as `Cancelled: Timeout expired`, a
/// `Protocol(Internal)` error that reads as the peer's and names no setting;
/// the client's own timer produces [`ClientError::Timeout`] saying which
/// setting to raise. The server still learns a deadline, for work nobody is
/// waiting on any more.
const DEADLINE_GRACE: Duration = Duration::from_millis(500);

/// Configuration for the gRPC transport.
///
/// # Example
///
/// ```rust
/// use a2a_protocol_client::transport::grpc::GrpcTransportConfig;
/// use std::time::Duration;
///
/// let config = GrpcTransportConfig::default()
///     .with_timeout(Duration::from_secs(60))
///     .with_max_message_size(8 * 1024 * 1024);
/// ```
///
/// `#[non_exhaustive]`: build it with [`Default`] and the `with_*` setters.
/// Struct literals and `..Default::default()` are not available outside this
/// crate, so a field added later does not break callers.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct GrpcTransportConfig {
    /// Request timeout for unary calls. Default: 30 seconds.
    pub timeout: Duration,
    /// How long a blocking `SendMessage` waits for the agent's turn.
    /// Default: [`DEFAULT_SEND_TIMEOUT`](super::DEFAULT_SEND_TIMEOUT).
    pub send_timeout: Duration,
    /// Connection timeout. Default: 10 seconds.
    pub connect_timeout: Duration,
    /// Maximum inbound message size. Default: 4 MiB.
    pub max_message_size: usize,
    /// Channel capacity for streaming responses. Default: 64.
    pub stream_channel_capacity: usize,
    /// How often an HTTP/2 PING is sent on the connection, quiet or not, so
    /// that a load balancer's idle timeout does not close a long, silent stream
    /// and a peer that vanished is found out. `None`, the default, sends none:
    /// a PING is hop-by-hop, so it keeps only the hop to the nearest proxy
    /// open, and a server that limits PINGs (grpc-go answers a client that
    /// pings more often than every 5 minutes with `GOAWAY`) refuses a short
    /// interval. Set it to what the path allows.
    pub http2_keep_alive_interval: Option<Duration>,
    /// How long to wait for the answer to such a PING before the connection
    /// is dropped. Used only with
    /// [`http2_keep_alive_interval`](Self::http2_keep_alive_interval).
    /// Default: 20 seconds.
    pub http2_keep_alive_timeout: Duration,
    /// How a bare `host[:port]` address is connected. See
    /// [`GrpcBareAddressScheme`].
    pub bare_address_scheme: GrpcBareAddressScheme,
    /// TLS settings for `https://` endpoints (explicit or derived from a bare
    /// address). `None` verifies the server against the bundled Mozilla root
    /// store (`webpki-roots`), which is what a public agent needs; set one to
    /// pin a private CA or a client certificate.
    #[cfg(feature = "grpc-tls")]
    pub tls_config: Option<tonic::transport::ClientTlsConfig>,
    /// Optional wire compression algorithm applied to outbound gRPC requests.
    /// Default: `None` (uncompressed).
    pub send_compression: Option<GrpcCompression>,
    /// Inbound gRPC response compression encodings advertised via
    /// `grpc-accept-encoding`. Decompressed frames remain bounded by
    /// [`max_message_size`](Self::max_message_size). Default: empty (off).
    pub accept_compression: Vec<GrpcCompression>,
    /// A2A wire protocol version spoken by this gRPC transport.
    ///
    /// Defaults to [`ProtocolVersion::V1_0`](a2a_protocol_types::ProtocolVersion::V1_0)
    /// (`lf.a2a.v1.A2AService`). Setting `ProtocolVersion::V0_3` with the
    /// `compat-v0` feature speaks `a2a.v1.A2AService`.
    pub protocol_version: a2a_protocol_types::ProtocolVersion,
}

impl Default for GrpcTransportConfig {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(30),
            send_timeout: super::DEFAULT_SEND_TIMEOUT,
            connect_timeout: Duration::from_secs(10),
            max_message_size: 4 * 1024 * 1024,
            stream_channel_capacity: 64,
            http2_keep_alive_interval: None,
            http2_keep_alive_timeout: Duration::from_secs(20),
            bare_address_scheme: GrpcBareAddressScheme::default(),
            #[cfg(feature = "grpc-tls")]
            tls_config: None,
            send_compression: None,
            accept_compression: Vec::new(),
            protocol_version: a2a_protocol_types::ProtocolVersion::V1_0,
        }
    }
}

impl GrpcTransportConfig {
    /// Sends an HTTP/2 PING every `interval` and drops the connection if
    /// none is answered within `timeout` (see
    /// [`http2_keep_alive_interval`](Self::http2_keep_alive_interval)).
    #[must_use]
    pub const fn with_http2_keep_alive(mut self, interval: Duration, timeout: Duration) -> Self {
        self.http2_keep_alive_interval = Some(interval);
        self.http2_keep_alive_timeout = timeout;
        self
    }

    /// Sets the unary request timeout.
    #[must_use]
    pub const fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Sets [`send_timeout`](Self::send_timeout).
    #[must_use]
    pub const fn with_send_timeout(mut self, timeout: Duration) -> Self {
        self.send_timeout = timeout;
        self
    }

    /// Sets the connection timeout.
    #[must_use]
    pub const fn with_connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// Sets the maximum inbound message size.
    #[must_use]
    pub const fn with_max_message_size(mut self, size: usize) -> Self {
        self.max_message_size = size;
        self
    }

    /// Sets the channel capacity for streaming responses (clamped to at least 1).
    #[must_use]
    pub const fn with_stream_channel_capacity(mut self, capacity: usize) -> Self {
        self.stream_channel_capacity = if capacity == 0 { 1 } else { capacity };
        self
    }

    /// Sets how a bare `host[:port]` address is connected.
    #[must_use]
    pub const fn with_bare_address_scheme(mut self, scheme: GrpcBareAddressScheme) -> Self {
        self.bare_address_scheme = scheme;
        self
    }

    /// Sets the TLS configuration used for `https://` endpoints.
    #[cfg(feature = "grpc-tls")]
    #[must_use]
    pub fn with_tls_config(mut self, tls: tonic::transport::ClientTlsConfig) -> Self {
        self.tls_config = Some(tls);
        self
    }

    /// Compresses outbound gRPC request frames using `encoding`.
    #[must_use]
    pub const fn with_send_compression(mut self, encoding: GrpcCompression) -> Self {
        self.send_compression = Some(encoding);
        self
    }

    /// Advertises `encodings` in `grpc-accept-encoding` for compressed gRPC
    /// responses (deduplicated preserving order). Decompressed responses remain
    /// strictly bounded by [`max_message_size`](Self::max_message_size).
    #[must_use]
    pub fn with_accept_compression(
        mut self,
        encodings: impl IntoIterator<Item = GrpcCompression>,
    ) -> Self {
        self.accept_compression = dedup_compression(encodings);
        self
    }

    /// Sets [`protocol_version`](Self::protocol_version).
    #[must_use]
    pub const fn with_protocol_version(
        mut self,
        version: a2a_protocol_types::ProtocolVersion,
    ) -> Self {
        self.protocol_version = version;
        self
    }
}

/// Turns what an Agent Card advertises into a URI tonic can dial.
///
/// Three inputs are accepted: an `http://` or `https://` URL (used verbatim),
/// and a bare gRPC target `host[:port]`, which gets the scheme `policy`
/// chooses. Anything else — another scheme, a path, userinfo — is an error
/// naming the input, because a card that says `ws://…` or `grpc://…` for
/// its gRPC interface is wrong and silently guessing hides that.
pub(crate) fn normalize_endpoint(
    endpoint: &str,
    policy: GrpcBareAddressScheme,
) -> ClientResult<String> {
    if endpoint.is_empty() {
        return Err(ClientError::InvalidEndpoint(
            "gRPC address must not be empty".into(),
        ));
    }
    if let Some((scheme, rest)) = endpoint.split_once("://") {
        if scheme.eq_ignore_ascii_case("http") {
            return Ok(format!("http://{rest}"));
        }
        if scheme.eq_ignore_ascii_case("https") {
            return Ok(format!("https://{rest}"));
        }
        return Err(ClientError::InvalidEndpoint(format!(
            "gRPC address must be `host:port` or an http(s) URL, got a `{scheme}` URL: {endpoint}"
        )));
    }
    // A gRPC target is an authority and nothing more. `Authority` would also
    // accept `user:pw@host`; a credential in a card's address is never right.
    let authority: hyper::http::uri::Authority = endpoint.parse().map_err(|e| {
        ClientError::InvalidEndpoint(format!(
            "gRPC address must be `host:port` or an http(s) URL: {endpoint}: {e}"
        ))
    })?;
    if endpoint.contains('@') {
        return Err(ClientError::InvalidEndpoint(format!(
            "gRPC address must not carry userinfo: {endpoint}"
        )));
    }
    let scheme = match policy {
        GrpcBareAddressScheme::Http => "http",
        GrpcBareAddressScheme::Https => "https",
        GrpcBareAddressScheme::HttpsExceptLoopback => {
            if crate::loopback::is_loopback_host(authority.host()) {
                "http"
            } else {
                "https"
            }
        }
    };
    Ok(format!("{scheme}://{authority}"))
}

// ── GrpcTransport ───────────────────────────────────────────────────────────

/// gRPC transport for A2A clients.
///
/// Connects to a canonical A2A gRPC endpoint and translates A2A method
/// calls into typed protobuf RPCs. Implements the [`Transport`] trait for
/// use with [`crate::A2aClient`].
///
/// The type parameter `T` defaults to [`tonic::transport::Channel`] for
/// standard TCP/TLS connections via [`GrpcTransport::connect`] or
/// [`GrpcTransport::from_channel`]. Supply any Tower [`GrpcService`] via
/// [`GrpcTransport::from_service`] or [`GrpcTransport::from_service_with_origin`]
/// to run over custom transports (Unix domain sockets, Envoy xDS / ALTS
/// meshes, corporate Tower middleware stacks, or in-process services).
pub struct GrpcTransport<T = Channel> {
    inner: Arc<Inner<T>>,
}

impl<T> Clone for GrpcTransport<T> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<T> std::fmt::Debug for GrpcTransport<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GrpcTransport")
            .field("service", &std::any::type_name::<T>())
            .field("origin", &self.inner.origin)
            .field("endpoint", &self.inner.endpoint)
            .field("config", &self.inner.config)
            .field("stream_connect_timeout", &self.inner.stream_connect_timeout)
            .finish()
    }
}

struct Inner<T> {
    /// The underlying tonic channel or generic [`GrpcService`]. Tonic channels
    /// are internally multiplexed and cheaply cloneable — no Mutex is needed.
    /// Each request clones the service to create a fresh client, enabling full
    /// concurrent throughput.
    service: T,
    /// Optional HTTP/2 origin (`:scheme` / `:authority`) passed to
    /// `A2aServiceClient::with_origin` when the underlying service does not
    /// supply its own authority (for example in-process or Unix-socket Tower
    /// services).
    origin: Option<Uri>,
    endpoint: String,
    config: GrpcTransportConfig,
    /// Bound on *opening* a stream: until the server accepts the call.
    ///
    /// Held here rather than on [`GrpcTransportConfig`] because that type was
    /// a plain `pub struct` with public fields when this was added: a field
    /// would have broken every struct-literal construction of it. The same
    /// reason `GrpcDispatcher`'s connection knobs live on the dispatcher
    /// rather than on the server's `GrpcConfig`.
    ///
    /// `None` means "use `config.timeout`", see
    /// [`GrpcTransport::with_stream_connect_timeout`].
    stream_connect_timeout: Option<Duration>,
}

impl GrpcTransport<Channel> {
    /// Wraps an already-established [`tonic::transport::Channel`] with default
    /// [`GrpcTransportConfig`] settings.
    ///
    /// Use this when the caller constructs or manages the channel externally
    /// (for example with custom load-balancing, Unix domain sockets, ALTS,
    /// Envoy xDS, or custom `rustls::ClientConfig` connectors). All transport
    /// timeouts, message-size limits, and wire compression settings on
    /// [`GrpcTransportConfig`] remain enforced; pass a custom config via
    /// [`from_channel_with_config`](Self::from_channel_with_config).
    #[must_use]
    pub fn from_channel(channel: Channel) -> Self {
        Self::from_channel_with_config(channel, "grpc://channel", GrpcTransportConfig::default())
    }

    /// Wraps an already-established [`tonic::transport::Channel`] with an
    /// explicit telemetry endpoint label and [`GrpcTransportConfig`].
    ///
    /// `endpoint` is recorded on client spans and returned by
    /// [`endpoint`](Self::endpoint) and [`Transport::server_url`]. All
    /// configured timeouts, message-size limits, and compression settings in
    /// `config` are applied to every RPC sent over `channel`.
    #[must_use]
    pub fn from_channel_with_config(
        channel: Channel,
        endpoint: impl Into<String>,
        config: GrpcTransportConfig,
    ) -> Self {
        Self::from_service(channel, endpoint, config)
    }

    /// Connects to a gRPC endpoint with default configuration.
    ///
    /// `endpoint` is what an Agent Card's gRPC interface advertises: a gRPC
    /// target `host:port` (the form the specification's proto names), or an
    /// `http://`/`https://` URL. A bare target is dialled per
    /// [`GrpcBareAddressScheme`]'s default — TLS unless the host is loopback.
    /// `https://` needs the `grpc-tls` feature and fails with a message
    /// saying so without it.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::InvalidEndpoint`] for an address in none of
    /// those forms, and [`ClientError::Transport`] if the connection fails.
    pub async fn connect(endpoint: impl Into<String>) -> ClientResult<Self> {
        Self::connect_with_config(endpoint, GrpcTransportConfig::default()).await
    }

    /// Connects to a gRPC endpoint with custom configuration.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::Transport`] if the connection fails.
    pub async fn connect_with_config(
        endpoint: impl Into<String>,
        config: GrpcTransportConfig,
    ) -> ClientResult<Self> {
        crate::builder::selection::validate_binding_protocol_version(
            crate::config::BINDING_GRPC,
            config.protocol_version,
        )?;
        let raw = endpoint.into();
        let endpoint_str = normalize_endpoint(&raw, config.bare_address_scheme)?;
        // A bare target the policy chose to dial with TLS: the usual failure is
        // a plaintext peer on a private network, so say what to set.
        let tls_by_policy = !raw.contains("://")
            && endpoint_str
                .split_once("://")
                .is_some_and(|(s, _)| s.eq_ignore_ascii_case("https"));

        let endpoint = tonic::transport::Channel::from_shared(endpoint_str.clone())
            .map_err(|e| ClientError::InvalidEndpoint(format!("invalid gRPC endpoint: {e}")))?
            .connect_timeout(config.connect_timeout)
            .tcp_nodelay(true)
            // No `Endpoint::timeout`: tonic applies the shorter of it and a
            // request's own `grpc-timeout`, so a channel-wide request timeout
            // capped a blocking send at 30 s whatever deadline it sent (audit
            // NEW-g-api-1). Every call is bounded without it: unary calls by
            // the request's `grpc-timeout` and `execute_unary`'s own timeout,
            // streams by `stream_open_bound`.
            //
            // The same TCP keepalive the HTTP transports dial with — see
            // `connector::TCP_KEEPALIVE_TIME`. TCP-level, so unlike HTTP/2
            // PINGs it cannot trip a server's ping-abuse policy (grpc-go
            // answers pings more frequent than 5 minutes with GOAWAY).
            .tcp_keepalive(Some(super::connector::TCP_KEEPALIVE_TIME))
            .tcp_keepalive_interval(Some(super::connector::TCP_KEEPALIVE_INTERVAL))
            .tcp_keepalive_retries(Some(super::connector::TCP_KEEPALIVE_RETRIES));
        let endpoint = match config.http2_keep_alive_interval {
            Some(every) => endpoint
                .http2_keep_alive_interval(every)
                .keep_alive_timeout(config.http2_keep_alive_timeout)
                .keep_alive_while_idle(true),
            None => endpoint,
        };
        let endpoint = Self::apply_tls(endpoint, &endpoint_str, &config)?;
        let channel = Self::dial(&endpoint, &endpoint_str, &raw, tls_by_policy, &config).await?;

        Ok(Self {
            inner: Arc::new(Inner {
                service: channel,
                origin: None,
                endpoint: endpoint_str,
                config,
                stream_connect_timeout: None,
            }),
        })
    }

    /// Attaches TLS to an `https://` endpoint, or refuses one this build
    /// cannot secure.
    ///
    /// Without `grpc-tls`, tonic has no TLS connector at all: it would open a
    /// plaintext TCP connection to the TLS port and fail on the handshake
    /// with an error that reads like a transport fault. Refusing up front
    /// names the actual problem. `Channel::from_shared` does *not* apply
    /// tonic's automatic `https` → TLS rule (that lives in `Endpoint::new`,
    /// which `from_shared` bypasses), so the TLS config is attached here
    /// explicitly.
    ///
    /// One function with the feature split inside it rather than two
    /// `#[cfg]`-gated twins: a twin compiled out under `--all-features` is
    /// invisible to every test, and `cargo mutants` reports its mutants as
    /// survivors that nothing can kill.
    fn apply_tls(
        endpoint: tonic::transport::Endpoint,
        endpoint_str: &str,
        config: &GrpcTransportConfig,
    ) -> ClientResult<tonic::transport::Endpoint> {
        if !endpoint_str
            .split_once("://")
            .is_some_and(|(s, _)| s.eq_ignore_ascii_case("https"))
        {
            return Ok(endpoint);
        }
        #[cfg(feature = "grpc-tls")]
        {
            // A configuration the caller gave is theirs and exact. Without one,
            // tonic's bundled roots plus those `SSL_CERT_FILE` and
            // `SSL_CERT_DIR` name, as the HTTP bindings, the card fetch and the
            // JWKS fetch trust: a private CA installed for the process reached
            // every path but this one (audit B-20). `ca_certificate` adds to
            // the enabled roots; it does not replace them (tonic 0.14
            // `service/tls.rs` builds one store from all of them).
            let tls = config.tls_config.clone().unwrap_or_else(default_client_tls);
            endpoint.tls_config(tls).map_err(|e| {
                ClientError::Transport(format!("gRPC TLS configuration rejected: {e}"))
            })
        }
        #[cfg(not(feature = "grpc-tls"))]
        {
            let _ = (endpoint, config);
            Err(ClientError::Transport(format!(
                "gRPC over TLS needs the `grpc-tls` feature of a2a-protocol-client; \
                 this build has no TLS connector for {endpoint_str}"
            )))
        }
    }

    /// Formats a `tonic` connect error, adding a bare-address TLS hint when the
    /// policy chose `https://` implicitly.
    fn format_connect_error(
        err: &tonic::transport::Error,
        raw: &str,
        tls_by_policy: bool,
        bare_address_scheme: GrpcBareAddressScheme,
    ) -> ClientError {
        if tls_by_policy {
            ClientError::Transport(format!(
                "gRPC connect failed: {err} (`{raw}` was dialled with TLS by \
                 {bare_address_scheme:?}; if this peer speaks plaintext, set \
                 GrpcBareAddressScheme::Http)"
            ))
        } else {
            ClientError::Transport(format!("gRPC connect failed: {err}"))
        }
    }

    /// Connects `endpoint`: straight, or through the proxy `HTTPS_PROXY` /
    /// `HTTP_PROXY` names for it, as a `CONNECT` tunnel with tonic's TLS and
    /// HTTP/2 inside (`crate::proxy::grpc_tunnel`). The connection to the
    /// proxy gets the socket options tonic's own connector would have set.
    async fn dial(
        endpoint: &tonic::transport::Endpoint,
        endpoint_str: &str,
        raw: &str,
        tls_by_policy: bool,
        config: &GrpcTransportConfig,
    ) -> ClientResult<tonic::transport::Channel> {
        #[cfg(feature = "tls-rustls")]
        if let Ok(dst) = endpoint_str.parse::<hyper::Uri>() {
            let tcp = super::connector::http_connector(config.connect_timeout);
            match crate::proxy::grpc_tunnel(&dst, tcp) {
                Ok(Some(tunnel)) => {
                    return endpoint.connect_with_connector(tunnel).await.map_err(|e| {
                        Self::format_connect_error(
                            &e,
                            raw,
                            tls_by_policy,
                            config.bare_address_scheme,
                        )
                    });
                }
                Ok(None) => {}
                Err(msg) => return Err(ClientError::Transport(msg)),
            }
        }
        #[cfg(not(feature = "tls-rustls"))]
        let _ = endpoint_str;
        endpoint.connect().await.map_err(|e| {
            Self::format_connect_error(&e, raw, tls_by_policy, config.bare_address_scheme)
        })
    }

    #[cfg(test)]
    fn add_metadata<M>(
        req: &mut tonic::Request<M>,
        extra_headers: &HashMap<String, String>,
    ) -> ClientResult<()> {
        add_metadata(
            req,
            extra_headers,
            a2a_protocol_types::ProtocolVersion::V1_0,
        )
    }

    fn status_to_error(status: &tonic::Status) -> ClientError {
        status_to_error(status)
    }
}

impl<T> GrpcTransport<T> {
    /// Bounds **opening** a stream — until the server accepts the call —
    /// separately from [`GrpcTransportConfig::timeout`].
    ///
    /// `ClientBuilder` has carried a `with_stream_connect_timeout` knob since
    /// long before this method, documented as "per-request timeout for
    /// establishing the SSE stream", and the sync `build()` path even refuses a
    /// zero value for it. The gRPC path never received it: `build_grpc` passed
    /// `request_timeout` and `connection_timeout` and dropped the third.
    ///
    /// Until 2026-09-22 this bounded the stream's *first event* instead, as
    /// the HTTP transports' connect timeout also did; an agent that accepted
    /// the call and then thought for longer than it was cut off. The first
    /// event now has its own bound
    /// ([`DEFAULT_STREAM_FIRST_EVENT_TIMEOUT`](crate::config::DEFAULT_STREAM_FIRST_EVENT_TIMEOUT),
    /// or [`ClientConfig::stream_first_event_timeout`](crate::ClientConfig::stream_first_event_timeout)
    /// through `A2aClient`), and this knob bounds what its name says.
    ///
    /// Unset means `config.timeout`, which is what opening a stream was
    /// bounded by before, so a caller constructing this transport directly
    /// sees no change there.
    #[must_use]
    pub fn with_stream_connect_timeout(mut self, timeout: Duration) -> Self
    where
        T: Clone,
    {
        let inner = Arc::new(Inner {
            service: self.inner.service.clone(),
            origin: self.inner.origin.clone(),
            endpoint: self.inner.endpoint.clone(),
            config: self.inner.config.clone(),
            stream_connect_timeout: Some(timeout),
        });
        self.inner = inner;
        self
    }

    /// The bound applied to opening a stream.
    ///
    /// Extracted so the *choice of knob* is testable. That choice is what
    /// regressed once already: the wrong knob is indistinguishable from the
    /// right one whenever the two are equal, which they are by default.
    fn stream_open_bound(&self) -> Duration {
        self.inner
            .stream_connect_timeout
            .unwrap_or(self.inner.config.timeout)
    }

    /// Returns the endpoint URL this transport targets.
    #[must_use]
    pub fn endpoint(&self) -> &str {
        &self.inner.endpoint
    }

    /// Returns the active [`GrpcTransportConfig`].
    #[must_use]
    pub fn config(&self) -> &GrpcTransportConfig {
        &self.inner.config
    }

    fn request<M>(
        &self,
        message: M,
        extra_headers: &HashMap<String, String>,
        with_deadline: bool,
    ) -> ClientResult<tonic::Request<M>> {
        let mut req = tonic::Request::new(message);
        if with_deadline {
            req.set_timeout(self.inner.config.timeout.saturating_add(DEADLINE_GRACE));
        }
        add_metadata(&mut req, extra_headers, self.inner.config.protocol_version)?;
        Ok(req)
    }
}

impl<T> GrpcTransport<T>
where
    T: GrpcService<tonic::body::Body> + Clone + Send + Sync + 'static,
    T::Error: Into<tonic::codegen::StdError>,
    T::Future: Send,
    T::ResponseBody: tonic::codegen::Body<Data = tonic::codegen::Bytes> + Send + 'static,
    <T::ResponseBody as tonic::codegen::Body>::Error: Into<tonic::codegen::StdError> + Send,
{
    /// Wraps any Tower [`GrpcService`] (for example a [`Channel`] wrapped in
    /// Tower middleware layers, an ALTS/xDS load-balanced service, a Unix
    /// domain socket channel, or an in-process tonic service).
    ///
    /// `endpoint` is recorded on client spans and returned by
    /// [`endpoint`](Self::endpoint). Message-size limits, timeouts, and wire
    /// compression settings in `config` are applied to every RPC.
    ///
    /// If `service` requires an explicit HTTP/2 `:scheme`/`:authority` (common
    /// for in-process services or custom Tower layers that do not wrap a
    /// [`Channel`]), use [`from_service_with_origin`](Self::from_service_with_origin).
    #[must_use]
    pub fn from_service(
        service: T,
        endpoint: impl Into<String>,
        config: GrpcTransportConfig,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                service,
                origin: None,
                endpoint: endpoint.into(),
                config,
                stream_connect_timeout: None,
            }),
        }
    }

    /// Wraps any Tower [`GrpcService`] and stamps `origin` onto every outgoing
    /// gRPC request via `A2aServiceClient::with_origin`.
    ///
    /// `origin.to_string()` is used as the telemetry endpoint label returned
    /// by [`endpoint`](Self::endpoint).
    #[must_use]
    pub fn from_service_with_origin(service: T, origin: Uri, config: GrpcTransportConfig) -> Self {
        let endpoint = origin.to_string();
        Self {
            inner: Arc::new(Inner {
                service,
                origin: Some(origin),
                endpoint,
                config,
                stream_connect_timeout: None,
            }),
        }
    }

    // ── internals ────────────────────────────────────────────────────────

    fn client(&self) -> A2aServiceClient<T> {
        // FIX(C1): Clone the tonic channel/service instead of locking a Mutex.
        // Tonic channels and Tower services are cheaply cloneable, enabling
        // full concurrent throughput without serialization.
        let svc = self.inner.service.clone();
        let mut client = match &self.inner.origin {
            Some(origin) => A2aServiceClient::with_origin(svc, origin.clone()),
            None => A2aServiceClient::new(svc),
        }
        .max_decoding_message_size(self.inner.config.max_message_size)
        .max_encoding_message_size(self.inner.config.max_message_size);
        if let Some(enc) = self.inner.config.send_compression {
            client = client.send_compressed(enc.to_tonic());
        }
        for &enc in &self.inner.config.accept_compression {
            client = client.accept_compressed(enc.to_tonic());
        }
        client
    }

    async fn execute_typed_unary(
        &self,
        request: &super::TypedRequest,
        extra_headers: &HashMap<String, String>,
    ) -> ClientResult<super::TypedResponse> {
        crate::builder::selection::validate_binding_protocol_version(
            crate::config::BINDING_GRPC,
            self.inner.config.protocol_version,
        )?;
        if self.inner.config.protocol_version.is_v0() {
            return Err(ClientError::Config(format!(
                "typed gRPC fast path is only supported for A2A >= 1.0 (got {})",
                self.inner.config.protocol_version
            )));
        }
        let _method = request.method_name();
        trace_info!(
            method = _method,
            endpoint = %self.inner.endpoint,
            "sending typed gRPC request"
        );

        let mut client = self.client();
        let waits = request.waits_for_turn();
        let budget = if waits {
            self.inner.config.send_timeout
        } else {
            self.inner.config.timeout
        };
        tokio::time::timeout(
            budget,
            self.dispatch_typed_unary(&mut client, request, extra_headers),
        )
        .await
        .map_err(|_| {
            trace_error!(method = _method, "gRPC request timed out");
            super::timed_out(waits, budget)
        })?
    }

    #[allow(clippy::too_many_lines)]
    async fn dispatch_typed_unary(
        &self,
        client: &mut A2aServiceClient<T>,
        request: &super::TypedRequest,
        extra_headers: &HashMap<String, String>,
    ) -> ClientResult<super::TypedResponse> {
        use super::{TypedRequest, TypedResponse};

        let method = request.method_name();
        match request {
            TypedRequest::SendMessage(p) => {
                let waits = request.waits_for_turn();
                let req =
                    apb::SendMessageRequest::try_from(p.as_ref().clone()).map_err(convert_error)?;
                let mut req = self.request(req, extra_headers, true)?;
                if waits {
                    req.set_timeout(
                        self.inner
                            .config
                            .send_timeout
                            .saturating_add(DEADLINE_GRACE),
                    );
                }
                let resp = client
                    .send_message(req)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                let domain: a2a_protocol_types::responses::SendMessageResponse = resp
                    .into_inner()
                    .try_into()
                    .map_err(|e| invalid_response(method, &e))?;
                Ok(TypedResponse::SendMessage(Box::new(domain)))
            }
            TypedRequest::GetTask(p) => {
                let req = apb::GetTaskRequest::try_from(p.clone()).map_err(convert_error)?;
                let resp = client
                    .get_task(self.request(req, extra_headers, true)?)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                let domain: a2a_protocol_types::task::Task = resp
                    .into_inner()
                    .try_into()
                    .map_err(|e| invalid_response(method, &e))?;
                Ok(TypedResponse::Task(Box::new(domain)))
            }
            TypedRequest::ListTasks(p) => {
                let req = apb::ListTasksRequest::try_from(p.clone()).map_err(convert_error)?;
                let resp = client
                    .list_tasks(self.request(req, extra_headers, true)?)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                let domain: a2a_protocol_types::responses::TaskListResponse = resp
                    .into_inner()
                    .try_into()
                    .map_err(|e| invalid_response(method, &e))?;
                Ok(TypedResponse::TaskList(Box::new(domain)))
            }
            TypedRequest::CancelTask(p) => {
                let req = apb::CancelTaskRequest::try_from(p.clone()).map_err(convert_error)?;
                let resp = client
                    .cancel_task(self.request(req, extra_headers, true)?)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                let domain: a2a_protocol_types::task::Task = resp
                    .into_inner()
                    .try_into()
                    .map_err(|e| invalid_response(method, &e))?;
                Ok(TypedResponse::Task(Box::new(domain)))
            }
            TypedRequest::CreateTaskPushNotificationConfig(p) => {
                let req = apb::TaskPushNotificationConfig::from(p.as_ref().clone());
                let resp = client
                    .create_task_push_notification_config(self.request(req, extra_headers, true)?)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                let domain: a2a_protocol_types::push::TaskPushNotificationConfig =
                    resp.into_inner().into();
                Ok(TypedResponse::PushConfig(Box::new(domain)))
            }
            TypedRequest::GetTaskPushNotificationConfig(p) => {
                let req = apb::GetTaskPushNotificationConfigRequest::from(p.clone());
                let resp = client
                    .get_task_push_notification_config(self.request(req, extra_headers, true)?)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                let domain: a2a_protocol_types::push::TaskPushNotificationConfig =
                    resp.into_inner().into();
                Ok(TypedResponse::PushConfig(Box::new(domain)))
            }
            TypedRequest::ListTaskPushNotificationConfigs(p) => {
                let req = apb::ListTaskPushNotificationConfigsRequest::try_from(p.clone())
                    .map_err(convert_error)?;
                let resp = client
                    .list_task_push_notification_configs(self.request(req, extra_headers, true)?)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                let domain: a2a_protocol_types::responses::ListPushConfigsResponse =
                    resp.into_inner().into();
                Ok(TypedResponse::PushConfigList(Box::new(domain)))
            }
            TypedRequest::DeleteTaskPushNotificationConfig(p) => {
                let req = apb::DeleteTaskPushNotificationConfigRequest::from(p.clone());
                client
                    .delete_task_push_notification_config(self.request(req, extra_headers, true)?)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                Ok(TypedResponse::Empty)
            }
            TypedRequest::GetExtendedAgentCard(p) => {
                let req = apb::GetExtendedAgentCardRequest::from(p.clone());
                let resp = client
                    .get_extended_agent_card(self.request(req, extra_headers, true)?)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                let domain: a2a_protocol_types::agent_card::AgentCard = resp
                    .into_inner()
                    .try_into()
                    .map_err(|e| invalid_response(method, &e))?;
                Ok(TypedResponse::ExtendedAgentCard(Box::new(domain)))
            }
            TypedRequest::SendStreamingMessage(_) | TypedRequest::SubscribeToTask(_) => Err(
                ClientError::Transport(format!("{method} is a streaming method")),
            ),
        }
    }

    async fn execute_typed_streaming(
        &self,
        request: &super::TypedRequest,
        extra_headers: &HashMap<String, String>,
    ) -> ClientResult<EventStream> {
        use super::TypedRequest;

        crate::builder::selection::validate_binding_protocol_version(
            crate::config::BINDING_GRPC,
            self.inner.config.protocol_version,
        )?;
        if self.inner.config.protocol_version.is_v0() {
            return Err(ClientError::Config(format!(
                "typed gRPC fast path is only supported for A2A >= 1.0 (got {})",
                self.inner.config.protocol_version
            )));
        }

        let method = request.method_name();
        trace_info!(
            method,
            endpoint = %self.inner.endpoint,
            "opening typed gRPC stream"
        );

        let mut client = self.client();
        let stream = tokio::time::timeout(self.stream_open_bound(), async {
            match request {
                TypedRequest::SendStreamingMessage(p) => {
                    let req = apb::SendMessageRequest::try_from(p.as_ref().clone())
                        .map_err(convert_error)?;
                    client
                        .send_streaming_message(self.request(req, extra_headers, false)?)
                        .await
                        .map(tonic::Response::into_inner)
                        .map_err(|s| status_to_error(&s))
                }
                TypedRequest::SubscribeToTask(p) => {
                    let req = apb::SubscribeToTaskRequest::from(p.clone());
                    client
                        .subscribe_to_task(self.request(req, extra_headers, false)?)
                        .await
                        .map(tonic::Response::into_inner)
                        .map_err(|s| status_to_error(&s))
                }
                _ => Err(ClientError::Protocol(a2a_protocol_types::A2aError::new(
                    a2a_protocol_types::ErrorCode::MethodNotFound,
                    format!("unknown streaming gRPC method: {method}"),
                ))),
            }
        })
        .await
        .map_err(|_| {
            trace_error!(method, "gRPC stream connect timed out");
            ClientError::Timeout("gRPC stream connect timed out".into())
        })??;

        let cap = self.inner.config.stream_channel_capacity.max(1);
        let (tx, rx) = mpsc::channel(cap);

        let task_handle = tokio::spawn(async move {
            grpc_stream_reader_task(stream, tx).await;
        });

        Ok(
            EventStream::from_typed(rx, Some(task_handle.abort_handle()), 200)
                .with_first_event_timeout(crate::config::DEFAULT_STREAM_FIRST_EVENT_TIMEOUT),
        )
    }

    async fn execute_unary(
        &self,
        method: &str,
        params: serde_json::Value,
        extra_headers: &HashMap<String, String>,
    ) -> ClientResult<serde_json::Value> {
        crate::builder::selection::validate_binding_protocol_version(
            crate::config::BINDING_GRPC,
            self.inner.config.protocol_version,
        )?;
        #[cfg(feature = "compat-v0")]
        if self.inner.config.protocol_version.is_v0() {
            return self.execute_v03_unary(method, params, extra_headers).await;
        }
        trace_info!(
            method,
            endpoint = %self.inner.endpoint,
            "sending gRPC request"
        );

        let mut client = self.client();
        let waits = super::waits_for_turn(method, &params);
        let budget = if waits {
            self.inner.config.send_timeout
        } else {
            self.inner.config.timeout
        };
        tokio::time::timeout(
            budget,
            self.dispatch_unary(&mut client, method, params, extra_headers),
        )
        .await
        .map_err(|_| {
            trace_error!(method, "gRPC request timed out");
            super::timed_out(waits, budget)
        })?
    }

    /// Routes one unary method: JSON params → typed request → RPC → typed
    /// response → JSON result.
    ///
    /// A flat dispatch table over the nine unary methods — long but with no
    /// nesting; splitting it would only scatter the per-method type wiring.
    #[allow(clippy::too_many_lines)]
    async fn dispatch_unary(
        &self,
        client: &mut A2aServiceClient<T>,
        method: &str,
        params: serde_json::Value,
        extra_headers: &HashMap<String, String>,
    ) -> ClientResult<serde_json::Value> {
        match method {
            "SendMessage" => {
                let waits = super::waits_for_turn(method, &params);
                let p: a2a_protocol_types::params::MessageSendParams = parse_params(params)?;
                let req = apb::SendMessageRequest::try_from(p).map_err(convert_error)?;
                let mut req = self.request(req, extra_headers, true)?;
                // The deadline sent to the server is the send's, not the
                // 30 s every other call has: a blocking send is answered when
                // the turn ends (`DEFAULT_SEND_TIMEOUT`).
                if waits {
                    req.set_timeout(
                        self.inner
                            .config
                            .send_timeout
                            .saturating_add(DEADLINE_GRACE),
                    );
                }
                let resp = client
                    .send_message(req)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                let domain: a2a_protocol_types::responses::SendMessageResponse = resp
                    .into_inner()
                    .try_into()
                    .map_err(|e| invalid_response(method, &e))?;
                to_json(&domain)
            }
            "GetTask" => {
                let p: a2a_protocol_types::params::TaskQueryParams = parse_params(params)?;
                let req = apb::GetTaskRequest::try_from(p).map_err(convert_error)?;
                let resp = client
                    .get_task(self.request(req, extra_headers, true)?)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                let domain: a2a_protocol_types::task::Task = resp
                    .into_inner()
                    .try_into()
                    .map_err(|e| invalid_response(method, &e))?;
                to_json(&domain)
            }
            "ListTasks" => {
                let p: a2a_protocol_types::params::ListTasksParams = parse_params(params)?;
                let req = apb::ListTasksRequest::try_from(p).map_err(convert_error)?;
                let resp = client
                    .list_tasks(self.request(req, extra_headers, true)?)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                let domain: a2a_protocol_types::responses::TaskListResponse = resp
                    .into_inner()
                    .try_into()
                    .map_err(|e| invalid_response(method, &e))?;
                to_json(&domain)
            }
            "CancelTask" => {
                let p: a2a_protocol_types::params::CancelTaskParams = parse_params(params)?;
                let req = apb::CancelTaskRequest::try_from(p).map_err(convert_error)?;
                let resp = client
                    .cancel_task(self.request(req, extra_headers, true)?)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                let domain: a2a_protocol_types::task::Task = resp
                    .into_inner()
                    .try_into()
                    .map_err(|e| invalid_response(method, &e))?;
                to_json(&domain)
            }
            "CreateTaskPushNotificationConfig" => {
                let p: a2a_protocol_types::push::TaskPushNotificationConfig = parse_params(params)?;
                let req = apb::TaskPushNotificationConfig::from(p);
                let resp = client
                    .create_task_push_notification_config(self.request(req, extra_headers, true)?)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                let domain: a2a_protocol_types::push::TaskPushNotificationConfig =
                    resp.into_inner().into();
                to_json(&domain)
            }
            "GetTaskPushNotificationConfig" => {
                let p: a2a_protocol_types::params::GetPushConfigParams = parse_params(params)?;
                let req = apb::GetTaskPushNotificationConfigRequest::from(p);
                let resp = client
                    .get_task_push_notification_config(self.request(req, extra_headers, true)?)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                let domain: a2a_protocol_types::push::TaskPushNotificationConfig =
                    resp.into_inner().into();
                to_json(&domain)
            }
            "ListTaskPushNotificationConfigs" => {
                let p: a2a_protocol_types::params::ListPushConfigsParams = parse_params(params)?;
                let req = apb::ListTaskPushNotificationConfigsRequest::try_from(p)
                    .map_err(convert_error)?;
                let resp = client
                    .list_task_push_notification_configs(self.request(req, extra_headers, true)?)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                let domain: a2a_protocol_types::responses::ListPushConfigsResponse =
                    resp.into_inner().into();
                to_json(&domain)
            }
            "DeleteTaskPushNotificationConfig" => {
                let p: a2a_protocol_types::params::DeletePushConfigParams = parse_params(params)?;
                let req = apb::DeleteTaskPushNotificationConfigRequest::from(p);
                client
                    .delete_task_push_notification_config(self.request(req, extra_headers, true)?)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                Ok(serde_json::json!({}))
            }
            "GetExtendedAgentCard" => {
                // The client core may pass `null` for parameterless calls.
                let params = if params.is_null() {
                    serde_json::json!({})
                } else {
                    params
                };
                let p: a2a_protocol_types::params::GetExtendedAgentCardParams =
                    parse_params(params)?;
                let req = apb::GetExtendedAgentCardRequest::from(p);
                let resp = client
                    .get_extended_agent_card(self.request(req, extra_headers, true)?)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                let domain: a2a_protocol_types::agent_card::AgentCard = resp
                    .into_inner()
                    .try_into()
                    .map_err(|e| invalid_response(method, &e))?;
                to_json(&domain)
            }
            other => Err(ClientError::Protocol(a2a_protocol_types::A2aError::new(
                a2a_protocol_types::ErrorCode::MethodNotFound,
                format!("unknown gRPC method: {other}"),
            ))),
        }
    }

    async fn execute_streaming(
        &self,
        method: &str,
        params: serde_json::Value,
        extra_headers: &HashMap<String, String>,
    ) -> ClientResult<EventStream> {
        crate::builder::selection::validate_binding_protocol_version(
            crate::config::BINDING_GRPC,
            self.inner.config.protocol_version,
        )?;
        #[cfg(feature = "compat-v0")]
        if self.inner.config.protocol_version.is_v0() {
            return self
                .execute_v03_streaming(method, params, extra_headers)
                .await;
        }
        trace_info!(
            method,
            endpoint = %self.inner.endpoint,
            "opening gRPC stream"
        );

        let mut client = self.client();
        let stream = tokio::time::timeout(self.stream_open_bound(), async {
            match method {
                "SendStreamingMessage" => {
                    let p: a2a_protocol_types::params::MessageSendParams = parse_params(params)?;
                    let req = apb::SendMessageRequest::try_from(p).map_err(convert_error)?;
                    client
                        // Streams outlive the unary deadline; only the
                        // connect phase is bounded by the outer timeout.
                        .send_streaming_message(self.request(req, extra_headers, false)?)
                        .await
                        .map(tonic::Response::into_inner)
                        .map_err(|s| status_to_error(&s))
                }
                "SubscribeToTask" => {
                    let p: a2a_protocol_types::params::TaskIdParams = parse_params(params)?;
                    let req = apb::SubscribeToTaskRequest::from(p);
                    client
                        .subscribe_to_task(self.request(req, extra_headers, false)?)
                        .await
                        .map(tonic::Response::into_inner)
                        .map_err(|s| status_to_error(&s))
                }
                other => Err(ClientError::Protocol(a2a_protocol_types::A2aError::new(
                    a2a_protocol_types::ErrorCode::MethodNotFound,
                    format!("unknown streaming gRPC method: {other}"),
                ))),
            }
        })
        .await
        .map_err(|_| {
            trace_error!(method, "gRPC stream connect timed out");
            ClientError::Timeout("gRPC stream connect timed out".into())
        })??;

        let cap = self.inner.config.stream_channel_capacity.max(1);
        let (tx, rx) = mpsc::channel(cap);

        let task_handle = tokio::spawn(async move {
            grpc_stream_reader_task(stream, tx).await;
        });

        // gRPC does not use HTTP status codes for application responses;
        // a successful stream establishment is analogous to HTTP 200.
        //
        // The timeout above only bounds opening the stream. The first event
        // has its own bound, so a server that accepts the call and then goes
        // silent cannot hang the consumer, while one that thinks before its
        // first event is not cut off at the open bound. `A2aClient` replaces
        // this with `ClientConfig`'s value.
        Ok(
            EventStream::from_typed(rx, Some(task_handle.abort_handle()), 200)
                .with_first_event_timeout(crate::config::DEFAULT_STREAM_FIRST_EVENT_TIMEOUT),
        )
    }

    /// Opens a native full-duplex gRPC `SendLiveMessage` bidirectional stream.
    async fn execute_live_stream(
        &self,
        opening: a2a_protocol_types::params::StreamRequest,
        extra_headers: &HashMap<String, String>,
    ) -> ClientResult<crate::streaming::LiveSession> {
        crate::builder::selection::validate_binding_protocol_version(
            crate::config::BINDING_GRPC,
            self.inner.config.protocol_version,
        )?;
        if self.inner.config.protocol_version.is_v0() {
            return Err(ClientError::Protocol(
                a2a_protocol_types::A2aError::unsupported_operation(
                    "SendLiveMessage requires A2A >= 1.1",
                ),
            ));
        }

        let opening_pb = apb::StreamRequest::try_from(opening).map_err(convert_error)?;
        let cap = self.inner.config.stream_channel_capacity.max(1);
        let (uplink_tx, uplink_rx) = mpsc::channel::<apb::StreamRequest>(cap);
        uplink_tx
            .send(opening_pb)
            .await
            .map_err(|_| ClientError::Transport("failed to enqueue opening live request".into()))?;

        let mut client = self.client();
        let req = self.request(
            tokio_stream::wrappers::ReceiverStream::new(uplink_rx),
            extra_headers,
            false,
        )?;
        let stream = tokio::time::timeout(self.stream_open_bound(), client.send_live_message(req))
            .await
            .map_err(|_| ClientError::Timeout("gRPC live stream connect timed out".into()))?
            .map(tonic::Response::into_inner)
            .map_err(|s| status_to_error(&s))?;

        let (down_tx, down_rx) = mpsc::channel(cap);
        let task_handle = tokio::spawn(async move {
            grpc_stream_reader_task(stream, down_tx).await;
        });

        let downlink = EventStream::from_typed(down_rx, Some(task_handle.abort_handle()), 200)
            .with_first_event_timeout(crate::config::DEFAULT_STREAM_FIRST_EVENT_TIMEOUT);
        let uplink = crate::streaming::LiveUplinkHandle::new(Arc::new(GrpcLiveUplink {
            tx: tokio::sync::Mutex::new(Some(uplink_tx)),
        }));
        Ok(crate::streaming::LiveSession::new(downlink, uplink))
    }
}

#[derive(Debug)]
struct GrpcLiveUplink {
    tx: tokio::sync::Mutex<Option<mpsc::Sender<apb::StreamRequest>>>,
}

impl crate::streaming::LiveUplink for GrpcLiveUplink {
    fn send<'a>(
        &'a self,
        request: a2a_protocol_types::params::StreamRequest,
    ) -> Pin<
        Box<
            dyn Future<Output = ClientResult<Option<a2a_protocol_types::events::StreamResponse>>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            let pb_req = apb::StreamRequest::try_from(request).map_err(convert_error)?;
            let sender = {
                let guard = self.tx.lock().await;
                guard.clone()
            };
            let Some(tx) = sender else {
                return Err(ClientError::Transport(
                    "gRPC live exchange uplink is closed".into(),
                ));
            };
            tx.send(pb_req).await.map_err(|_| {
                ClientError::Transport("gRPC live exchange uplink closed by peer".into())
            })?;
            Ok(None)
        })
    }

    fn close<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            let _ = self.tx.lock().await.take();
        })
    }
}

impl<T> Transport for GrpcTransport<T>
where
    T: GrpcService<tonic::body::Body> + Clone + Send + Sync + 'static,
    T::Error: Into<tonic::codegen::StdError>,
    T::Future: Send,
    T::ResponseBody: tonic::codegen::Body<Data = tonic::codegen::Bytes> + Send + 'static,
    <T::ResponseBody as tonic::codegen::Body>::Error: Into<tonic::codegen::StdError> + Send,
{
    /// `grpc`, as the server records the same call. Without it a client
    /// built from this transport with `with_custom_transport` opened no
    /// `CLIENT` span and recorded no `rpc.client.call.duration`.
    fn rpc_system(&self) -> Option<&'static str> {
        Some("grpc")
    }

    /// The endpoint the channel dials, from which each call's span and
    /// duration take `server.address` and `server.port`.
    fn server_url(&self) -> Option<&str> {
        Some(&self.inner.endpoint)
    }

    /// Propagates per-request W3C trace context as gRPC metadata.
    fn propagates_trace_context(&self) -> bool {
        true
    }

    fn send_request<'a>(
        &'a self,
        method: &'a str,
        params: serde_json::Value,
        extra_headers: &'a HashMap<String, String>,
    ) -> Pin<Box<dyn Future<Output = ClientResult<serde_json::Value>> + Send + 'a>> {
        Box::pin(self.execute_unary(method, params, extra_headers))
    }

    fn send_streaming_request<'a>(
        &'a self,
        method: &'a str,
        params: serde_json::Value,
        extra_headers: &'a HashMap<String, String>,
    ) -> Pin<Box<dyn Future<Output = ClientResult<EventStream>> + Send + 'a>> {
        Box::pin(self.execute_streaming(method, params, extra_headers))
    }

    fn supports_typed(&self) -> bool {
        !self.inner.config.protocol_version.is_v0()
    }

    fn send_typed_request_with_query<'a>(
        &'a self,
        request: &'a super::TypedRequest,
        extra_headers: &'a HashMap<String, String>,
        query: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = ClientResult<super::TypedResponse>> + Send + 'a>> {
        if !query.is_empty() {
            return Box::pin(async { Err(super::query_unsupported()) });
        }
        Box::pin(self.execute_typed_unary(request, extra_headers))
    }

    fn send_typed_streaming_request_with_query<'a>(
        &'a self,
        request: &'a super::TypedRequest,
        extra_headers: &'a HashMap<String, String>,
        query: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = ClientResult<EventStream>> + Send + 'a>> {
        if !query.is_empty() {
            return Box::pin(async { Err(super::query_unsupported()) });
        }
        Box::pin(self.execute_typed_streaming(request, extra_headers))
    }

    fn open_live_stream<'a>(
        &'a self,
        opening: a2a_protocol_types::params::StreamRequest,
        extra_headers: &'a HashMap<String, String>,
        query: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = ClientResult<crate::streaming::LiveSession>> + Send + 'a>>
    {
        if !query.is_empty() {
            return Box::pin(async { Err(super::query_unsupported()) });
        }
        Box::pin(self.execute_live_stream(opening, extra_headers))
    }
}

fn add_metadata<M>(
    req: &mut tonic::Request<M>,
    extra_headers: &HashMap<String, String>,
    protocol_version: a2a_protocol_types::ProtocolVersion,
) -> ClientResult<()> {
    let md = req.metadata_mut();
    md.insert(
        "a2a-version",
        protocol_version
            .as_str()
            .parse()
            .unwrap_or_else(|_| tonic::metadata::MetadataValue::from_static("")),
    );
    for (k, v) in extra_headers {
        // Fail closed on an unparseable header rather than silently dropping
        // it: a key/value that tonic rejects (e.g. a non-ASCII byte in a
        // bearer token, an underscore in the name) must not let the RPC
        // proceed *unauthenticated*. The HTTP transports fail closed on the
        // same input. The value is never included in the error — it may be
        // a credential.
        let key = k
            .parse::<tonic::metadata::MetadataKey<_>>()
            .map_err(|e| ClientError::Transport(format!("invalid gRPC metadata key {k:?}: {e}")))?;
        let val = v
            .parse::<tonic::metadata::MetadataValue<_>>()
            .map_err(|_| {
                ClientError::Transport(format!("invalid gRPC metadata value for key {k:?}"))
            })?;
        md.insert(key, val);
    }
    Ok(())
}

fn parse_params<T: serde::de::DeserializeOwned>(params: serde_json::Value) -> ClientResult<T> {
    serde_json::from_value(params).map_err(ClientError::Serialization)
}

fn to_json<T: serde::Serialize>(value: &T) -> ClientResult<serde_json::Value> {
    serde_json::to_value(value).map_err(ClientError::Serialization)
}

/// `UNAVAILABLE`: with a `RetryInfo` detail it is the server refusing before
/// any work (one shutting down), and a send may be repeated: the HTTP
/// bindings' `503` with `Retry-After`. Without one it may come from a proxy
/// or a dropped connection after the request ran, and stays a transport error
/// a send is not repeated on.
fn unavailable_to_error(status: &tonic::Status) -> ClientError {
    use tonic_types::StatusExt as _;
    // A halt answers `UNAVAILABLE` too, with its typed detail: it is the
    // operator's decision, not a fault, and is never retried (COR-05).
    let halted = with_detail_data(
        a2a_protocol_types::A2aError::new(
            a2a_protocol_types::ErrorCode::InternalError,
            status.message(),
        ),
        status,
    );
    if a2a_protocol_extensions::halt::is_halted(&halted) {
        return ClientError::Protocol(halted);
    }
    if let Some(refused) = marked_refusal(status) {
        return refused;
    }
    status
        .get_details_retry_info()
        .and_then(|i| i.retry_delay)
        .map_or_else(
            || ClientError::HttpClient(format!("gRPC unavailable: {}", status.message())),
            |delay| ClientError::UnexpectedStatus {
                status: 503,
                body: status.message().to_owned(),
                retry_after: Some(delay.min(std::time::Duration::from_secs(3600))),
            },
        )
}

fn status_to_error(status: &tonic::Status) -> ClientError {
    if is_truncation(status) {
        // The response ended with no `grpc-status`: the peer or something
        // between went away mid-call. Retryable, like a dropped HTTP
        // connection on the other bindings (`Http`); it was a
        // non-retryable `Protocol(InternalError)`.
        return ClientError::HttpClient(format!("gRPC {}", status.message()));
    }
    match status.code() {
        // Retryable, matching how the REST and JSON-RPC bindings treat a
        // timeout.
        tonic::Code::DeadlineExceeded => {
            ClientError::Timeout(format!("gRPC deadline exceeded: {}", status.message()))
        }
        // The gRPC analogs of HTTP 401 and 403, reported as those so the
        // caller — and `BearerAuthInterceptor`, which drops a token the
        // agent refused on a 401 — sees one shape whatever the binding.
        // These were `Protocol(InvalidParams)`, which told a caller with
        // a revoked token to fix its request, and never reached the hook.
        // No ErrorInfo lookup: A2A defines no authentication reason, and
        // a refused credential is the transport's verdict, not the task's.
        tonic::Code::Unauthenticated => ClientError::UnexpectedStatus {
            status: 401,
            body: status.message().to_owned(),
            retry_after: None,
        },
        tonic::Code::PermissionDenied => ClientError::UnexpectedStatus {
            status: 403,
            body: status.message().to_owned(),
            retry_after: None,
        },
        tonic::Code::Unavailable => unavailable_to_error(status),
        // ResourceExhausted is the gRPC analog of HTTP 429 (rate limited /
        // over quota): a transient, retryable condition. Mapping it through
        // the wildcard would make it a non-retryable `Protocol(InvalidParams)`,
        // the opposite of how the HTTP transports treat 429.
        //
        // A google.rpc.RetryInfo detail is this binding's `Retry-After`:
        // this SDK's server attaches one to every rate-limit refusal
        // (dispatch/grpc/helpers.rs), and it was dropped here, so a gRPC
        // client retried on its own backoff while the HTTP ones waited as
        // asked. Clamped to the hour `parse_retry_after` allows.
        tonic::Code::ResourceExhausted => {
            use tonic_types::StatusExt as _;
            if let Some(refused) = marked_refusal(status) {
                return refused;
            }
            ClientError::UnexpectedStatus {
                status: 429,
                body: status.message().to_owned(),
                retry_after: status
                    .get_details_retry_info()
                    .and_then(|info| info.retry_delay)
                    .map(|d| d.min(std::time::Duration::from_secs(3600))),
            }
        }
        // `Cancelled` lands here too, as a non-retryable `Protocol` error.
        // It used to be a retryable `Timeout`, so a call the peer had
        // abandoned was sent again. A cancellation the caller makes
        // itself never reaches this function: dropping the call's future
        // drops its result with it.
        _ => {
            // §10.6: an A2A server attaches google.rpc.ErrorInfo to
            // status.details with the exact A2A reason. Prefer that over
            // the lossy code-based inverse mapping (FailedPrecondition
            // alone cannot distinguish TaskNotCancelable from
            // ExtensionSupportRequired, for example).
            use tonic_types::StatusExt as _;
            let code = status
                .get_details_error_info()
                .and_then(|info| {
                    a2a_protocol_types::ErrorCode::from_a2a_reason(&info.reason).or_else(|| {
                        if info.domain.is_empty()
                            || info.domain == a2a_protocol_types::error::A2A_ERROR_DOMAIN
                        {
                            standard_error_info_reason(&info.reason)
                        } else {
                            None
                        }
                    })
                })
                .unwrap_or_else(|| grpc_code_to_error_code(status.code()));
            let message = if status.code() == tonic::Code::Cancelled {
                format!("gRPC call cancelled by the peer: {}", status.message())
            } else {
                status.message().to_owned()
            };
            ClientError::Protocol(with_detail_data(
                a2a_protocol_types::A2aError::new(code, message),
                status,
            ))
        }
    }
}

// ── Background stream reader ────────────────────────────────────────────────

/// Reads canonical `StreamResponse` messages, converts them to the domain
/// representation, and feeds them to the `EventStream` as they are. Until
/// R-006 each was serialised to JSON and re-framed as JSON-RPC SSE for the
/// stream's parser to decode again.
///
/// Generic over the concrete stream type so tests can substitute an in-memory
/// `futures::stream::iter(...)` without a live gRPC connection.
async fn grpc_stream_reader_task<S>(
    mut stream: S,
    tx: mpsc::Sender<ClientResult<a2a_protocol_types::events::StreamResponse>>,
) where
    S: tonic::codegen::tokio_stream::Stream<Item = Result<apb::StreamResponse, tonic::Status>>
        + Unpin,
{
    use tonic::codegen::tokio_stream::StreamExt;

    loop {
        match stream.next().await {
            // No payload: what prost decodes from a member this client does
            // not know, a newer peer's event kind. Skipped, as the HTTP
            // bindings skip one (AA22-T5, SPC-04); it ended the stream until
            // 2026-11-29.
            Some(Ok(pb_event)) if pb_event.payload.is_none() => {
                trace_debug!(
                    "skipped a gRPC stream event of a kind this client does not recognise"
                );
            }
            Some(Ok(pb_event)) => {
                let event: a2a_protocol_types::events::StreamResponse = match pb_event
                    .try_into()
                    .map_err(|e| invalid_response("streamed event", &e))
                {
                    Ok(e) => e,
                    Err(err) => {
                        let _ = tx.send(Err(err)).await;
                        break;
                    }
                };
                if tx.send(Ok(event)).await.is_err() {
                    break;
                }
            }
            // Truncated before a final status: end the body, and let
            // `EventStream` rule on it as it does for every binding — a
            // completion after a final event, `IncompleteStream` (retryable,
            // resumable) before one. It was a non-retryable
            // `Protocol(InternalError)`, where the HTTP bindings report the
            // same cut as a retryable error.
            Some(Err(status)) if is_truncation(&status) => break,
            Some(Err(status)) => {
                // Route through `status_to_error` (not the bare code map) so a
                // mid-stream `Unavailable`/`DeadlineExceeded`/`ResourceExhausted`
                // keeps its retryable classification, matching unary calls —
                // the bare map made all of them non-retryable `Protocol` errors.
                let _ = tx.send(Err(GrpcTransport::status_to_error(&status))).await;
                break;
            }
            None => break,
        }
    }
}

// ── Helpers ─────────────────────────────────────────────────────────────────

/// A `RESOURCE_EXHAUSTED` (`429`) or `UNAVAILABLE` (`503`) that carries this
/// SDK's mark of a refusal before any work ([`a2a_protocol_extensions::acceptance`]):
/// the same HTTP-equivalent status an unmarked one gets, so a caller matching
/// on it is unaffected, with the mark in `body` as the HTTP+JSON binding
/// carries it (an AIP-193 error), where `proves_not_accepted` reads it; `None`
/// for one without the mark.
fn marked_refusal(status: &tonic::Status) -> Option<ClientError> {
    use tonic_types::StatusExt as _;
    let err = with_detail_data(
        a2a_protocol_types::A2aError::new(
            a2a_protocol_types::ErrorCode::InternalError,
            status.message(),
        ),
        status,
    );
    if !a2a_protocol_extensions::acceptance::is_not_accepted(&err) {
        return None;
    }
    let delay = status
        .get_details_retry_info()
        .and_then(|i| i.retry_delay)
        .map(|d| d.min(std::time::Duration::from_secs(3600)));
    let code = if status.code() == tonic::Code::ResourceExhausted {
        429
    } else {
        503
    };
    let body = serde_json::json!({ "error": {
        "code": code,
        "message": status.message(),
        "details": [a2a_protocol_extensions::acceptance::not_accepted_detail()],
    } });
    Some(ClientError::UnexpectedStatus {
        status: code,
        body: body.to_string(),
        retry_after: delay,
    })
}

/// `@type` of a `google.protobuf.Struct`, the detail an error's data
/// travels in.
const STRUCT_DETAIL_TYPE: &str = "type.googleapis.com/google.protobuf.Struct";

/// Maps a standard JSON-RPC `google.rpc.ErrorInfo` reason in the
/// `a2a-protocol.org` domain to its [`ErrorCode`](a2a_protocol_types::ErrorCode).
fn standard_error_info_reason(reason: &str) -> Option<a2a_protocol_types::ErrorCode> {
    use a2a_protocol_types::ErrorCode;
    match reason {
        "PARSE_ERROR" => Some(ErrorCode::ParseError),
        "INVALID_REQUEST" => Some(ErrorCode::InvalidRequest),
        "METHOD_NOT_FOUND" => Some(ErrorCode::MethodNotFound),
        "INVALID_PARAMS" => Some(ErrorCode::InvalidParams),
        "INTERNAL_ERROR" => Some(ErrorCode::InternalError),
        _ => None,
    }
}

/// `err` with the data a status's details carry (§5.1): a
/// `google.protobuf.Struct` detail becomes `data`, as the REST transport
/// decodes one, or else a `google.rpc.BadRequest` becomes the typed detail
/// the JSON bindings send. It is what keeps
/// [`A2aError::is_stream_lagged`](a2a_protocol_types::A2aError::is_stream_lagged)
/// true across a gRPC stream; the data was dropped.
fn with_detail_data(
    mut err: a2a_protocol_types::A2aError,
    status: &tonic::Status,
) -> a2a_protocol_types::A2aError {
    use a2a_protocol_types::proto::prost_types;
    use prost::Message as _;
    use tonic_types::StatusExt as _;
    let object = tonic_types::pb::Status::decode(status.details())
        .ok()
        .and_then(|carried| {
            carried
                .details
                .into_iter()
                .find(|d| d.type_url == STRUCT_DETAIL_TYPE)
        })
        .and_then(|d| prost_types::Struct::decode(d.value.as_slice()).ok())
        .and_then(|s| a2a_protocol_types::proto::convert::struct_to_json(s).ok());
    if object.is_some() {
        err.data = object;
    } else if let Some(bad) = status.get_details_bad_request() {
        let violations: Vec<_> = bad
            .field_violations
            .iter()
            .map(|v| serde_json::json!({ "field": v.field, "description": v.description }))
            .collect();
        err.data = Some(serde_json::json!({
            "@type": "type.googleapis.com/google.rpc.BadRequest",
            "fieldViolations": violations,
        }));
    } else if let Some(info) = status.get_details_error_info()
        && !info.metadata.is_empty()
    {
        err.data = Some(serde_json::json!([{
            "@type": "type.googleapis.com/google.rpc.ErrorInfo",
            "reason": info.reason,
            "domain": info.domain,
            "metadata": info.metadata,
        }]));
    }
    err
}

/// Whether tonic is reporting a response that ended without a `grpc-status`
/// trailer: `Unknown`, with the message tonic writes for exactly that case
/// (`tonic::status::infer_grpc_status`, 0.14). Matched on the text because it
/// is the only signal tonic keeps — hyper turns the stream reset that caused
/// it into a clean end of body — and pinned by `tests/scripted_peer_tests.rs`,
/// whose gRPC cut-off peer produces it, so a tonic that rewords it fails there.
fn is_truncation(status: &tonic::Status) -> bool {
    status.code() == tonic::Code::Unknown
        && status
            .message()
            .starts_with("protocol error: missing grpc-status trailer")
}

/// Maps a protobuf conversion failure of a request to a non-retryable
/// transport error.
#[allow(clippy::needless_pass_by_value)]
fn convert_error(err: ConvertError) -> ClientError {
    ClientError::Transport(format!("protobuf conversion failed: {err}"))
}

/// Maps a conversion failure of what the agent sent, the response to
/// `what`, to [`ClientError::InvalidAgentResponse`]: a field `a2a.proto`
/// marks REQUIRED absent (proto3's `""` or `0`), or a value the domain type
/// cannot hold. Until 2026-10-23 it was a transport error, as a request's
/// own conversion failure is.
fn invalid_response(what: &str, err: &ConvertError) -> ClientError {
    ClientError::InvalidAgentResponse(format!("{what} over gRPC: {err}"))
}

const fn grpc_code_to_error_code(code: tonic::Code) -> a2a_protocol_types::ErrorCode {
    // DeadlineExceeded and Cancelled fall through to the wildcard arm because
    // both map to InternalError. A dedicated arm would be redundant with the
    // wildcard — cargo-mutants flags redundant arms as "equivalent mutants".
    match code {
        tonic::Code::NotFound => a2a_protocol_types::ErrorCode::TaskNotFound,
        tonic::Code::Aborted => a2a_protocol_types::ErrorCode::TaskGenerationMismatch,
        // Unauthenticated, PermissionDenied and ResourceExhausted never reach
        // this map: `status_to_error` reports them as HTTP-equivalent
        // statuses first.
        tonic::Code::InvalidArgument => a2a_protocol_types::ErrorCode::InvalidParams,
        tonic::Code::Unimplemented => a2a_protocol_types::ErrorCode::MethodNotFound,
        tonic::Code::FailedPrecondition => a2a_protocol_types::ErrorCode::TaskNotCancelable,
        _ => a2a_protocol_types::ErrorCode::InternalError,
    }
}

// ── Tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
#[path = "grpc_refusal_tests.rs"]
mod refusal_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use a2a_protocol_types::events::TaskStatusUpdateEvent;
    use a2a_protocol_types::task::{ContextId, TaskId, TaskState, TaskStatus};

    // ── normalize_endpoint: what a card advertises → what tonic dials ──────

    use GrpcBareAddressScheme as Scheme;

    fn norm(endpoint: &str, policy: Scheme) -> ClientResult<String> {
        normalize_endpoint(endpoint, policy)
    }

    #[test]
    fn normalize_rejects_empty() {
        assert!(matches!(
            norm("", Scheme::default()),
            Err(ClientError::InvalidEndpoint(_))
        ));
    }

    #[test]
    fn normalize_rejects_other_schemes_by_name() {
        for bad in [
            "ftp://example.com",
            "ws://example.com:1",
            "grpc://example.com:443",
        ] {
            let err = norm(bad, Scheme::default()).unwrap_err();
            let msg = err.to_string();
            assert!(
                matches!(err, ClientError::InvalidEndpoint(_)) && msg.contains(bad),
                "{bad}: expected InvalidEndpoint naming the input, got {msg}"
            );
        }
    }

    #[test]
    fn normalize_passes_http_and_https_urls_through_unchanged() {
        for url in [
            "http://localhost:50051",
            "https://agent.example.com:443",
            "http://10.0.0.5:9",
        ] {
            for policy in [Scheme::HttpsExceptLoopback, Scheme::Https, Scheme::Http] {
                assert_eq!(
                    norm(url, policy).unwrap(),
                    url,
                    "policy must not touch a URL"
                );
            }
        }
    }

    /// The proto's example for a gRPC interface is `grpc.example.com:443`.
    #[test]
    fn normalize_bare_address_default_is_tls_for_a_remote_host() {
        assert_eq!(
            norm("grpc.example.com:443", Scheme::default()).unwrap(),
            "https://grpc.example.com:443"
        );
        assert_eq!(
            norm("grpc.example.com", Scheme::default()).unwrap(),
            "https://grpc.example.com",
            "a target without a port keeps the scheme's default port"
        );
    }

    #[test]
    fn normalize_bare_address_default_is_plaintext_for_loopback() {
        for local in [
            "localhost:50051",
            "LOCALHOST:50051",
            "127.0.0.1:9998",
            "127.9.8.7:1",
            "[::1]:50051",
        ] {
            let got = norm(local, Scheme::default()).unwrap();
            assert_eq!(got, format!("http://{local}"), "{local} is loopback");
        }
        // Not loopback: link-local, private, unspecified.
        for remote in [
            "10.0.0.5:50051",
            "[fe80::1]:50051",
            "0.0.0.0:50051",
            "127.example.com:1",
        ] {
            let got = norm(remote, Scheme::default()).unwrap();
            assert_eq!(got, format!("https://{remote}"), "{remote} is not loopback");
        }
    }

    #[test]
    fn normalize_explicit_policies_override_the_loopback_rule() {
        assert_eq!(
            norm("localhost:1", Scheme::Https).unwrap(),
            "https://localhost:1"
        );
        assert_eq!(
            norm("agent:50051", Scheme::Http).unwrap(),
            "http://agent:50051",
            "a Compose service name on a private network"
        );
    }

    #[test]
    fn normalize_rejects_paths_and_userinfo() {
        for bad in [
            "agent:50051/a2a",
            "user:pw@agent:50051",
            "agent:50051?x=1",
            "a b:1",
        ] {
            assert!(
                matches!(
                    norm(bad, Scheme::default()),
                    Err(ClientError::InvalidEndpoint(_))
                ),
                "{bad} is not a gRPC target"
            );
        }
    }

    #[test]
    fn config_default_timeout() {
        let cfg = GrpcTransportConfig::default();
        assert_eq!(cfg.timeout, Duration::from_secs(30));
    }

    #[test]
    fn config_builder() {
        let cfg = GrpcTransportConfig::default()
            .with_timeout(Duration::from_secs(60))
            .with_max_message_size(8 * 1024 * 1024)
            .with_stream_channel_capacity(128);
        assert_eq!(cfg.timeout, Duration::from_secs(60));
        assert_eq!(cfg.max_message_size, 8 * 1024 * 1024);
        assert_eq!(cfg.stream_channel_capacity, 128);
    }

    /// Kills `with_tls_config -> Default::default()`: the TLS config must be
    /// stored *and* the other fields already set must survive the call.
    #[cfg(feature = "grpc-tls")]
    #[test]
    fn with_tls_config_stores_it_and_keeps_the_rest() {
        let cfg = GrpcTransportConfig::default()
            .with_timeout(Duration::from_secs(60))
            .with_tls_config(
                tonic::transport::ClientTlsConfig::new().domain_name("agent.internal"),
            );
        assert!(cfg.tls_config.is_some(), "the TLS config must be stored");
        assert_eq!(
            cfg.timeout,
            Duration::from_secs(60),
            "fields set before with_tls_config must not be reset"
        );
    }

    #[test]
    fn convert_error_maps_to_non_retryable_transport() {
        let err = convert_error(ConvertError::new("part.raw", "invalid base64"));
        assert!(
            matches!(err, ClientError::Transport(_)),
            "conversion failures must be non-retryable: {err:?}"
        );
        assert!(!err.is_retryable());
    }

    #[test]
    fn grpc_code_not_found_maps_to_task_not_found() {
        assert_eq!(
            grpc_code_to_error_code(tonic::Code::NotFound),
            a2a_protocol_types::ErrorCode::TaskNotFound,
        );
    }

    #[test]
    fn grpc_code_invalid_argument_maps_to_invalid_params() {
        assert_eq!(
            grpc_code_to_error_code(tonic::Code::InvalidArgument),
            a2a_protocol_types::ErrorCode::InvalidParams,
        );
    }

    #[test]
    fn grpc_code_unimplemented_maps_to_method_not_found() {
        assert_eq!(
            grpc_code_to_error_code(tonic::Code::Unimplemented),
            a2a_protocol_types::ErrorCode::MethodNotFound,
        );
    }

    #[test]
    fn grpc_code_failed_precondition_maps_to_task_not_cancelable() {
        assert_eq!(
            grpc_code_to_error_code(tonic::Code::FailedPrecondition),
            a2a_protocol_types::ErrorCode::TaskNotCancelable,
        );
    }

    #[test]
    fn grpc_code_deadline_exceeded_maps_to_internal() {
        assert_eq!(
            grpc_code_to_error_code(tonic::Code::DeadlineExceeded),
            a2a_protocol_types::ErrorCode::InternalError,
        );
    }

    #[test]
    fn grpc_code_cancelled_maps_to_internal() {
        assert_eq!(
            grpc_code_to_error_code(tonic::Code::Cancelled),
            a2a_protocol_types::ErrorCode::InternalError,
        );
    }

    #[test]
    fn grpc_code_unknown_maps_to_internal() {
        assert_eq!(
            grpc_code_to_error_code(tonic::Code::Unknown),
            a2a_protocol_types::ErrorCode::InternalError,
        );
    }

    #[test]
    fn add_metadata_injects_a2a_version() {
        let mut req = tonic::Request::new(());
        let headers = HashMap::new();
        GrpcTransport::add_metadata(&mut req, &headers).expect("valid headers");
        let md = req.metadata();
        let version_value = md
            .get("a2a-version")
            .expect("a2a-version header should be present");
        assert_eq!(
            version_value.to_str().unwrap(),
            a2a_protocol_types::A2A_VERSION,
        );
    }

    #[test]
    fn add_metadata_injects_extra_headers() {
        let mut req = tonic::Request::new(());
        let mut headers = HashMap::new();
        headers.insert("x-custom".to_string(), "value123".to_string());
        GrpcTransport::add_metadata(&mut req, &headers).expect("valid headers");
        let md = req.metadata();
        assert_eq!(md.get("x-custom").unwrap().to_str().unwrap(), "value123",);
    }

    #[test]
    fn add_metadata_fails_closed_on_invalid_header() {
        // A header value with an embedded newline is rejected by tonic; it must
        // surface as an error, never be silently dropped (which would send the
        // RPC unauthenticated when the dropped header was `Authorization`).
        let mut req = tonic::Request::new(());
        let mut headers = HashMap::new();
        headers.insert("authorization".to_string(), "Bearer bad\nvalue".to_string());
        let result = GrpcTransport::add_metadata(&mut req, &headers);
        assert!(
            matches!(result, Err(ClientError::Transport(_))),
            "invalid metadata must fail closed, got: {result:?}"
        );
        // The secret value must not leak into the error message.
        if let Err(ClientError::Transport(msg)) = result {
            assert!(!msg.contains("Bearer bad"), "value leaked in error: {msg}");
        }
    }

    #[test]
    fn resource_exhausted_maps_to_retryable_429() {
        let status = tonic::Status::resource_exhausted("slow down");
        let err = GrpcTransport::status_to_error(&status);
        assert!(
            matches!(err, ClientError::UnexpectedStatus { status: 429, .. }),
            "ResourceExhausted should map to 429, got {err:?}"
        );
        assert!(
            err.is_retryable(),
            "gRPC ResourceExhausted must be retryable"
        );
    }

    // ── truncation ────────────────────────────────────────────────────────

    /// Only tonic's missing-trailer status is a truncation: an `Unknown` a
    /// peer sends on purpose, and the same words under another code, are not.
    #[test]
    fn only_the_missing_trailer_status_is_a_truncation() {
        let truncated = tonic::Status::unknown(
            "protocol error: missing grpc-status trailer, stream was terminated without a final status",
        );
        assert!(is_truncation(&truncated));
        assert!(matches!(
            GrpcTransport::status_to_error(&truncated),
            ClientError::HttpClient(_)
        ));
        let peer_unknown = tonic::Status::unknown("the agent did not say why");
        assert!(!is_truncation(&peer_unknown));
        assert!(matches!(
            GrpcTransport::status_to_error(&peer_unknown),
            ClientError::Protocol(_)
        ));
        let same_words = tonic::Status::internal(
            "protocol error: missing grpc-status trailer, stream was terminated without a final status",
        );
        assert!(!is_truncation(&same_words));
    }

    // ── status_to_error match arms ────────────────────────────────────────

    #[test]
    fn status_to_error_deadline_exceeded_is_timeout() {
        let status = tonic::Status::deadline_exceeded("test deadline");
        let err = GrpcTransport::status_to_error(&status);
        assert!(
            matches!(err, ClientError::Timeout(_)),
            "DeadlineExceeded should map to Timeout, got: {err:?}"
        );
    }

    #[test]
    fn status_to_error_cancelled_is_a_non_retryable_protocol_error() {
        let status = tonic::Status::cancelled("test cancel");
        let err = GrpcTransport::status_to_error(&status);
        match &err {
            ClientError::Protocol(e) => {
                assert_eq!(e.code, a2a_protocol_types::ErrorCode::InternalError);
                assert!(e.message.contains("cancelled by the peer"), "{e:?}");
                assert!(e.message.contains("test cancel"), "{e:?}");
            }
            other => panic!("Cancelled should map to Protocol, got: {other:?}"),
        }
        assert!(!err.is_retryable());
    }

    #[test]
    fn status_to_error_cancelled_keeps_an_error_info_reason() {
        use tonic_types::StatusExt as _;
        let mut details = tonic_types::ErrorDetails::new();
        details.set_error_info(
            "TASK_NOT_FOUND",
            a2a_protocol_types::error::A2A_ERROR_DOMAIN,
            std::collections::HashMap::<String, String>::new(),
        );
        let status = tonic::Status::with_error_details(tonic::Code::Cancelled, "gone", details);
        match GrpcTransport::status_to_error(&status) {
            ClientError::Protocol(e) => {
                assert_eq!(e.code, a2a_protocol_types::ErrorCode::TaskNotFound);
            }
            other => panic!("expected Protocol, got: {other:?}"),
        }
    }

    #[test]
    fn status_to_error_unauthenticated_is_401() {
        let err = GrpcTransport::status_to_error(&tonic::Status::unauthenticated("bad token"));
        match &err {
            ClientError::UnexpectedStatus {
                status,
                body,
                retry_after,
            } => {
                assert_eq!(*status, 401);
                assert_eq!(body, "bad token");
                assert!(retry_after.is_none());
            }
            other => panic!("expected a 401, got: {other:?}"),
        }
        assert!(!err.is_retryable());
    }

    #[test]
    fn status_to_error_permission_denied_is_403() {
        let err = GrpcTransport::status_to_error(&tonic::Status::permission_denied("no"));
        match &err {
            ClientError::UnexpectedStatus { status, body, .. } => {
                assert_eq!(*status, 403);
                assert_eq!(body, "no");
            }
            other => panic!("expected a 403, got: {other:?}"),
        }
        assert!(!err.is_retryable());
    }

    #[test]
    fn status_to_error_unavailable_is_http_client() {
        let status = tonic::Status::unavailable("test unavailable");
        let err = GrpcTransport::status_to_error(&status);
        assert!(
            matches!(err, ClientError::HttpClient(_)),
            "Unavailable should map to HttpClient, got: {err:?}"
        );
    }

    #[test]
    fn status_to_error_other_is_protocol() {
        let status = tonic::Status::internal("test internal");
        let err = GrpcTransport::status_to_error(&status);
        assert!(
            matches!(err, ClientError::Protocol(_)),
            "other codes should map to Protocol, got: {err:?}"
        );
    }

    /// §10.6: when the server attaches `google.rpc.ErrorInfo`, the exact A2A
    /// reason wins over the lossy status-code inverse mapping.
    /// §5.1: an error's data travels in the status details, as the server
    /// writes it, and a lagged gRPC stream reads as one.
    #[test]
    fn status_to_error_keeps_a_struct_detail_as_data() {
        use a2a_protocol_types::proto::prost_types;
        use prost::Message as _;
        let data = a2a_protocol_types::proto::convert::json_to_struct(
            serde_json::json!({ "streamLagged": 3 }),
        )
        .expect("a Struct");
        let carried = tonic_types::pb::Status {
            code: tonic::Code::Internal as i32,
            message: "lagged".into(),
            details: vec![prost_types::Any {
                type_url: STRUCT_DETAIL_TYPE.into(),
                value: data.encode_to_vec(),
            }],
        };
        let status = tonic::Status::with_details(
            tonic::Code::Internal,
            "lagged",
            carried.encode_to_vec().into(),
        );
        let ClientError::Protocol(err) = GrpcTransport::status_to_error(&status) else {
            panic!("a Protocol error");
        };
        assert!(err.is_stream_lagged(), "{err:?}");
        assert_eq!(err.dropped_event_count(), Some(3));
    }

    /// A `RESOURCE_EXHAUSTED` status's `RetryInfo` becomes the retry delay, as a
    /// 429's `Retry-After` does on the HTTP bindings; a delay past an hour is
    /// clamped, and a status without one carries none.
    #[test]
    fn resource_exhausted_keeps_the_servers_retry_delay() {
        use tonic_types::StatusExt as _;
        let delay = |d: Option<std::time::Duration>| {
            let status = d.map_or_else(
                || tonic::Status::new(tonic::Code::ResourceExhausted, "slow down"),
                |d| {
                    tonic::Status::with_error_details(
                        tonic::Code::ResourceExhausted,
                        "slow down",
                        tonic_types::ErrorDetails::with_retry_info(Some(d)),
                    )
                },
            );
            match GrpcTransport::status_to_error(&status) {
                ClientError::UnexpectedStatus {
                    status: 429,
                    retry_after,
                    ..
                } => retry_after,
                other => panic!("a 429, got {other:?}"),
            }
        };
        let secs = std::time::Duration::from_secs;
        assert_eq!(delay(Some(secs(7))), Some(secs(7)));
        assert_eq!(delay(Some(secs(86_400))), Some(secs(3600)));
        assert_eq!(delay(None), None);
    }

    /// An `UNAVAILABLE` with a `RetryInfo` is a refusal before any work, as a
    /// `503` with `Retry-After` is: a send may be repeated. Without one it
    /// stays a transport error.
    #[test]
    fn unavailable_with_a_delay_is_a_refusal_a_send_may_repeat() {
        use tonic_types::StatusExt as _;
        let status = tonic::Status::with_error_details(
            tonic::Code::Unavailable,
            "shutting down",
            tonic_types::ErrorDetails::with_retry_info(Some(std::time::Duration::from_secs(1))),
        );
        let err = GrpcTransport::status_to_error(&status);
        assert!(
            matches!(
                err,
                ClientError::UnexpectedStatus { status: 503, retry_after: Some(d), .. }
                    if d == std::time::Duration::from_secs(1)
            ),
            "{err:?}"
        );
        assert!(err.is_retryable());
        let bare = GrpcTransport::status_to_error(&tonic::Status::unavailable("gone"));
        assert!(matches!(bare, ClientError::HttpClient(_)), "{bare:?}");
    }

    #[test]
    fn status_to_error_keeps_field_violations_as_data() {
        use tonic_types::StatusExt as _;
        let details =
            tonic_types::ErrorDetails::with_bad_request_violation("message.parts", "empty");
        let status =
            tonic::Status::with_error_details(tonic::Code::InvalidArgument, "bad", details);
        let ClientError::Protocol(err) = GrpcTransport::status_to_error(&status) else {
            panic!("a Protocol error");
        };
        assert_eq!(
            err.data,
            Some(serde_json::json!({
                "@type": "type.googleapis.com/google.rpc.BadRequest",
                "fieldViolations": [{ "field": "message.parts", "description": "empty" }],
            }))
        );
    }

    #[test]
    fn status_to_error_prefers_error_info_reason() {
        use tonic_types::StatusExt as _;
        let mut details = tonic_types::ErrorDetails::new();
        details.set_error_info(
            "TASK_NOT_CANCELABLE",
            "a2a-protocol.org",
            std::collections::HashMap::<String, String>::new(),
        );
        // FailedPrecondition alone would be ambiguous between three A2A codes.
        let status = tonic::Status::with_error_details(
            tonic::Code::FailedPrecondition,
            "task done",
            details,
        );
        let err = GrpcTransport::status_to_error(&status);
        match err {
            ClientError::Protocol(a2a) => assert_eq!(
                a2a.code,
                a2a_protocol_types::ErrorCode::TaskNotCancelable,
                "ErrorInfo reason must resolve the exact A2A code"
            ),
            other => panic!("expected Protocol error, got: {other:?}"),
        }
    }

    /// Unknown `ErrorInfo` reasons fall back to the status-code mapping.
    #[test]
    fn status_to_error_unknown_reason_falls_back_to_code() {
        use tonic_types::StatusExt as _;
        let mut details = tonic_types::ErrorDetails::new();
        details.set_error_info(
            "SOMETHING_NOVEL",
            "a2a-protocol.org",
            std::collections::HashMap::<String, String>::new(),
        );
        let status = tonic::Status::with_error_details(tonic::Code::NotFound, "missing", details);
        let err = GrpcTransport::status_to_error(&status);
        match err {
            ClientError::Protocol(a2a) => assert_eq!(
                a2a.code,
                a2a_protocol_types::ErrorCode::TaskNotFound,
                "unknown reason must fall back to code-based mapping"
            ),
            other => panic!("expected Protocol error, got: {other:?}"),
        }
    }

    #[test]
    fn status_to_error_decodes_standard_error_info_reasons() {
        use a2a_protocol_types::ErrorCode;
        use tonic_types::StatusExt as _;

        for (grpc_code, reason, want) in [
            (
                tonic::Code::InvalidArgument,
                "PARSE_ERROR",
                ErrorCode::ParseError,
            ),
            (
                tonic::Code::InvalidArgument,
                "INVALID_REQUEST",
                ErrorCode::InvalidRequest,
            ),
            (
                tonic::Code::InvalidArgument,
                "INVALID_PARAMS",
                ErrorCode::InvalidParams,
            ),
            (
                tonic::Code::Unimplemented,
                "METHOD_NOT_FOUND",
                ErrorCode::MethodNotFound,
            ),
            (
                tonic::Code::Internal,
                "INTERNAL_ERROR",
                ErrorCode::InternalError,
            ),
        ] {
            let mut details = tonic_types::ErrorDetails::new();
            details.set_error_info(
                reason,
                a2a_protocol_types::error::A2A_ERROR_DOMAIN,
                std::collections::HashMap::<String, String>::new(),
            );
            let status = tonic::Status::with_error_details(grpc_code, "msg", details);
            match GrpcTransport::status_to_error(&status) {
                ClientError::Protocol(a2a) => assert_eq!(a2a.code, want, "{reason}"),
                other => panic!("expected Protocol({want:?}) for {reason}, got: {other:?}"),
            }
        }

        // Empty domain is accepted as a peer fallback for standard reasons.
        let mut empty_domain = tonic_types::ErrorDetails::new();
        empty_domain.set_error_info(
            "PARSE_ERROR",
            "",
            std::collections::HashMap::<String, String>::new(),
        );
        let status = tonic::Status::with_error_details(
            tonic::Code::InvalidArgument,
            "empty domain",
            empty_domain,
        );
        match GrpcTransport::status_to_error(&status) {
            ClientError::Protocol(a2a) => assert_eq!(a2a.code, ErrorCode::ParseError),
            other => panic!("expected Protocol(ParseError), got: {other:?}"),
        }

        // Foreign domain must not override code-based mapping.
        let mut foreign = tonic_types::ErrorDetails::new();
        foreign.set_error_info(
            "PARSE_ERROR",
            "example.com",
            std::collections::HashMap::<String, String>::new(),
        );
        let status =
            tonic::Status::with_error_details(tonic::Code::InvalidArgument, "foreign", foreign);
        match GrpcTransport::status_to_error(&status) {
            ClientError::Protocol(a2a) => assert_eq!(a2a.code, ErrorCode::InvalidParams),
            other => panic!("expected Protocol(InvalidParams), got: {other:?}"),
        }
    }

    // ── grpc_stream_reader_task tests ─────────────────────────────────────
    //
    // The task is generic over `Stream<Item = Result<StreamResponse, Status>>`
    // so we can drive it with an in-memory stream, no network needed. This
    // catches the "replace function with ()" mutation — an empty body would
    // never emit anything into `tx`.

    fn status_update_event() -> apb::StreamResponse {
        let event = TaskStatusUpdateEvent::new(
            TaskId("t-1".into()),
            ContextId("c-1".into()),
            TaskStatus::new(TaskState::Working),
        );
        apb::StreamResponse {
            payload: Some(apb::stream_response::Payload::StatusUpdate(
                event.try_into().unwrap(),
            )),
        }
    }

    type Typed = ClientResult<a2a_protocol_types::events::StreamResponse>;

    /// The event delivered as the domain type, decoded from the canonical
    /// message once and not re-framed: until R-006 it went out as a
    /// JSON-RPC SSE frame for the stream's parser to decode again.
    #[tokio::test]
    async fn grpc_stream_reader_task_forwards_the_typed_event() {
        let payloads = vec![Ok(status_update_event())];
        let stream = tonic::codegen::tokio_stream::iter(payloads);
        let (tx, mut rx) = mpsc::channel::<Typed>(8);

        grpc_stream_reader_task(stream, tx).await;

        let first = rx.recv().await.expect("expected one event");
        match first.expect("expected Ok") {
            a2a_protocol_types::events::StreamResponse::StatusUpdate(ev) => {
                assert_eq!(ev.task_id, a2a_protocol_types::TaskId::new("t-1"));
                assert_eq!(ev.status.state, a2a_protocol_types::TaskState::Working);
            }
            other => panic!("expected a status update, got {other:?}"),
        }
        // Stream ended → task exits → channel closes.
        assert!(rx.recv().await.is_none());
    }

    #[tokio::test]
    async fn grpc_stream_reader_task_forwards_multiple_payloads() {
        let payloads = vec![
            Ok(status_update_event()),
            Ok(status_update_event()),
            Ok(status_update_event()),
        ];
        let stream = tonic::codegen::tokio_stream::iter(payloads);
        let (tx, mut rx) = mpsc::channel::<Typed>(8);

        grpc_stream_reader_task(stream, tx).await;

        let mut received = 0;
        while let Some(item) = rx.recv().await {
            assert!(item.is_ok());
            received += 1;
        }
        assert_eq!(received, 3, "all three payloads must be forwarded");
    }

    #[tokio::test]
    async fn grpc_stream_reader_task_maps_status_error_to_protocol_error() {
        let payloads: Vec<Result<apb::StreamResponse, tonic::Status>> =
            vec![Err(tonic::Status::not_found("missing"))];
        let stream = tonic::codegen::tokio_stream::iter(payloads);
        let (tx, mut rx) = mpsc::channel::<Typed>(8);

        grpc_stream_reader_task(stream, tx).await;

        let chunk = rx.recv().await.expect("expected an error");
        match chunk {
            Err(ClientError::Protocol(a2a)) => {
                assert_eq!(a2a.code, a2a_protocol_types::ErrorCode::TaskNotFound);
                assert!(a2a.message.contains("missing"));
            }
            other => panic!("expected Protocol(TaskNotFound), got {other:?}"),
        }
    }

    /// A `StreamResponse` with no payload is what prost decodes from a member
    /// this client does not know (a newer peer's event kind): it is skipped,
    /// and the events after it are delivered (SPC-04). Until 2026-11-29 it
    /// ended the stream with `InvalidAgentResponse`.
    #[tokio::test]
    async fn grpc_stream_reader_task_skips_an_event_of_an_unknown_kind() {
        let payloads = vec![
            Ok(apb::StreamResponse { payload: None }),
            Ok(status_update_event()),
        ];
        let stream = tonic::codegen::tokio_stream::iter(payloads);
        let (tx, mut rx) = mpsc::channel::<Typed>(8);

        grpc_stream_reader_task(stream, tx).await;

        let first = rx
            .recv()
            .await
            .expect("the event after it")
            .expect("an Ok event");
        assert!(
            matches!(
                first,
                a2a_protocol_types::events::StreamResponse::StatusUpdate(_)
            ),
            "{first:?}"
        );
        assert!(rx.recv().await.is_none(), "nothing else was sent");
    }

    // ── GrpcTransport::endpoint test via lazy channel ─────────────────────
    //
    // Construct a GrpcTransport without a live server using `connect_lazy`,
    // which defers the actual TCP handshake until first RPC. This lets us
    // verify that `endpoint()` echoes the string we passed in — killing the
    // `replace ... with ""` and `with "xyzzy"` mutations.

    #[tokio::test]
    async fn grpc_transport_endpoint_returns_input_url() {
        let endpoint_str = "http://localhost:50055".to_string();
        let channel = tonic::transport::Channel::from_shared(endpoint_str.clone())
            .expect("valid endpoint")
            .connect_lazy();
        let transport = GrpcTransport::from_channel_with_config(
            channel,
            endpoint_str.clone(),
            GrpcTransportConfig::default(),
        );
        assert_eq!(transport.endpoint(), endpoint_str);
    }

    /// The stream-open bound follows `stream_connect_timeout` when one is set,
    /// and falls back to the unary `timeout` when it is not.
    ///
    /// This asserts the *choice of knob*, which is the thing that was wrong.
    /// Before 2026-08-19 the bound was `config.timeout` unconditionally, and
    /// nothing caught it because `ClientBuilder` defaults both timeouts to 30
    /// seconds — the wrong knob and the right knob hold the same value until a
    /// caller changes one, which is exactly when they would want it to work.
    #[tokio::test]
    async fn the_stream_open_bound_follows_stream_connect_timeout_when_set() {
        let endpoint = "http://example.com:1234".to_string();
        let mk = || {
            let channel = tonic::transport::Channel::from_shared(endpoint.clone())
                .expect("valid endpoint")
                .connect_lazy();
            GrpcTransport::from_channel_with_config(
                channel,
                endpoint.clone(),
                GrpcTransportConfig::default().with_timeout(Duration::from_secs(30)),
            )
        };

        assert_eq!(
            mk().stream_open_bound(),
            Duration::from_secs(30),
            "unset must fall back to the unary timeout, so a caller who \
             constructs this transport directly sees no change"
        );
        assert_eq!(
            mk().with_stream_connect_timeout(Duration::from_secs(3))
                .stream_open_bound(),
            Duration::from_secs(3),
            "and a set stream_connect_timeout must win over the unary timeout"
        );
    }

    #[tokio::test]
    async fn grpc_transport_endpoint_preserves_distinct_urls() {
        let a = "http://example.com:1234".to_string();
        let b = "https://other.test:9000".to_string();
        let mk = |s: String| {
            let ch = tonic::transport::Channel::from_shared(s.clone())
                .unwrap()
                .connect_lazy();
            GrpcTransport::from_channel_with_config(ch, s, GrpcTransportConfig::default())
        };
        let ta = mk(a.clone());
        let tb = mk(b.clone());
        assert_eq!(ta.endpoint(), a);
        assert_eq!(tb.endpoint(), b);
        assert_ne!(ta.endpoint(), tb.endpoint());
    }

    #[test]
    fn zero_client_grpc_stream_channel_capacity_clamps_to_one() {
        let cfg = GrpcTransportConfig::default().with_stream_channel_capacity(0);
        assert_eq!(
            cfg.stream_channel_capacity, 1,
            "with_stream_channel_capacity(0) must clamp to 1 to prevent mpsc::channel(0) panic"
        );
    }
}
