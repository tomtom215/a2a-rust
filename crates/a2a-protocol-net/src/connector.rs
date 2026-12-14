// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The connector every outbound HTTP client of the client and server crates
//! dials through, by the [`proxy`](crate::proxy) rules. It was run live
//! through Squid 6.13 (open, denying, and requiring a login; 2026-10-28):
//!
//! - `https://` destination, `http://` proxy: an `HTTP CONNECT` tunnel, TLS
//!   inside it, so the destination's certificate is verified end to end;
//!   the tunnel is authenticated when the proxy URL carries a user.
//! - `http://` destination, `http://` proxy: a forward-proxy connection
//!   ([`Conn::Forwarded`]), which tells hyper to write the absolute URI; the
//!   caller adds `Proxy-Authorization` from the proxy URL's userinfo.
//! - A proxy URL that is not `http://` (`https://`, `socks5://`): not
//!   supported; refused with an error by default (fail-closed), or connects
//!   directly with a one-shot warning when opted in via
//!   [`ProxyConnector::allow_direct_on_unsupported_proxy`].
//!
//! The connector is generic over the resolver of its TCP connector
//! (`HttpConnector<R>`). The server's resolves through pins, so a webhook's
//! host answers only the addresses that were checked (audit D-13, SEC-13);
//! the client's bounds each lookup by the connect timeout (audit B-28). The
//! proxy's own name goes through the same resolver, unpinned.

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};

use hyper::rt::{Read, ReadBufCursor, Write};
use hyper_util::client::legacy::connect::dns::Name;
use hyper_util::client::legacy::connect::proxy::Tunnel;
use hyper_util::client::legacy::connect::{Connected, Connection, HttpConnector};
use hyper_util::client::proxy::matcher::{Intercept, Matcher};
use hyper_util::rt::TokioIo;
use pin_project_lite::pin_project;
use tokio::net::TcpStream;
use tower_service::Service;

use crate::proxy::{intercept, unsupported};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

pin_project! {
    /// A connection: straight to the destination or through a `CONNECT`
    /// tunnel (`Stream`, TLS where the scheme says so), or plain HTTP to a
    /// forward proxy (`Forwarded`).
    #[project = ConnProj]
    pub enum Conn {
        // `inner` is the stream in both. pin-project-lite takes no attribute
        // on a field but `#[pin]`, so it cannot carry a doc comment.
        /// Direct, or tunnelled; TLS for an `https://` destination.
        #[allow(missing_docs)]
        Stream { #[pin] inner: hyper_rustls::MaybeHttpsStream<TokioIo<TcpStream>> },
        /// To a forward proxy, which takes the absolute URI.
        #[allow(missing_docs)]
        Forwarded { #[pin] inner: TokioIo<TcpStream> },
    }
}

impl Connection for Conn {
    fn connected(&self) -> Connected {
        match self {
            Self::Stream { inner } => inner.connected(),
            // The client must send the absolute URI to a forward proxy.
            Self::Forwarded { inner } => inner.connected().proxy(true),
        }
    }
}

impl Read for Conn {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: ReadBufCursor<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.project() {
            ConnProj::Stream { inner } => inner.poll_read(cx, buf),
            ConnProj::Forwarded { inner } => inner.poll_read(cx, buf),
        }
    }
}

impl Write for Conn {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.project() {
            ConnProj::Stream { inner } => inner.poll_write(cx, buf),
            ConnProj::Forwarded { inner } => inner.poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.project() {
            ConnProj::Stream { inner } => inner.poll_flush(cx),
            ConnProj::Forwarded { inner } => inner.poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.project() {
            ConnProj::Stream { inner } => inner.poll_shutdown(cx),
            ConnProj::Forwarded { inner } => inner.poll_shutdown(cx),
        }
    }
}

/// A connector that sends each destination straight or through the proxy
/// the rules name for it, dialling TCP with `HttpConnector<R>`.
#[derive(Clone)]
pub struct ProxyConnector<R> {
    tls: rustls::ClientConfig,
    direct: hyper_rustls::HttpsConnector<HttpConnector<R>>,
    tcp: HttpConnector<R>,
    rules: Arc<Matcher>,
    allow_direct_on_unsupported_proxy: bool,
    said_unsupported: Arc<AtomicBool>,
}

impl<R: Clone> ProxyConnector<R> {
    /// A connector verifying destinations against `tls`, routed by `rules`,
    /// dialling with `tcp`, already tuned (connect timeout, keepalive,
    /// `TCP_NODELAY`). `tcp` is told to accept `https://` destinations, which
    /// the TLS layer above it handles.
    pub fn new(tls: rustls::ClientConfig, rules: Arc<Matcher>, mut tcp: HttpConnector<R>) -> Self {
        tcp.enforce_http(false);
        let direct = hyper_rustls::HttpsConnectorBuilder::new()
            .with_tls_config(tls.clone())
            .https_or_http()
            .enable_http1()
            .enable_http2()
            .wrap_connector(tcp.clone());
        Self {
            tls,
            direct,
            tcp,
            rules,
            allow_direct_on_unsupported_proxy: false,
            said_unsupported: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Opts in to falling back to a direct connection (with a one-shot
    /// warning) when an environment proxy rule names an unsupported scheme
    /// such as `https://` or `socks5://`.
    ///
    /// By default [`ProxyConnector`] fails closed and returns an error so a
    /// misconfigured or unsupported corporate proxy is never silently bypassed.
    #[must_use]
    pub const fn allow_direct_on_unsupported_proxy(mut self) -> Self {
        self.allow_direct_on_unsupported_proxy = true;
        self
    }

    /// TLS to the destination over a `CONNECT` tunnel through `proxy`.
    fn tunnelled_tls(
        &self,
        proxy: &Intercept,
    ) -> hyper_rustls::HttpsConnector<Tunnel<HttpConnector<R>>> {
        hyper_rustls::HttpsConnectorBuilder::new()
            .with_tls_config(self.tls.clone())
            .https_only()
            .enable_http1()
            .enable_http2()
            .wrap_connector(tunnel(proxy, self.tcp.clone()))
    }
}

/// A `CONNECT` tunnel through `proxy` over `tcp`, authenticated when its URL
/// carried a user.
pub fn tunnel<C>(proxy: &Intercept, tcp: C) -> Tunnel<C> {
    let tunnel = Tunnel::new(proxy.uri().clone(), tcp);
    match proxy.basic_auth() {
        Some(auth) => tunnel.with_auth(auth.clone()),
        None => tunnel,
    }
}

impl<R> Service<http::Uri> for ProxyConnector<R>
where
    R: Service<Name> + Clone + Send + Sync + 'static,
    R::Response: Iterator<Item = SocketAddr>,
    R::Error: Into<BoxError>,
    R::Future: Send,
{
    type Response = Conn;
    type Error = BoxError;
    type Future = Pin<Box<dyn Future<Output = Result<Conn, BoxError>> + Send>>;

    // Equivalent mutant: cargo-mutants replaces the body with
    // `Poll::from(Ok(()))`, and `Poll::from(t)` is `Poll::Ready(t)`, the value
    // written here. No test can distinguish the two (ADR 0006).
    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, dst: http::Uri) -> Self::Future {
        let https = dst
            .scheme_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("https"));
        match (intercept(&self.rules, &dst), https) {
            (None, _) => {
                if let Some(scheme) = unsupported(&self.rules, &dst) {
                    let safe_dst = redact_uri(&dst);
                    if !self.allow_direct_on_unsupported_proxy {
                        let msg = format!(
                            "the proxy for {safe_dst} uses unsupported scheme `{scheme}://` \
                             (only `http://` proxies are supported); refusing to bypass proxy"
                        );
                        return Box::pin(std::future::ready(Err(std::io::Error::new(
                            std::io::ErrorKind::Unsupported,
                            msg,
                        )
                        .into())));
                    }
                    if !self.said_unsupported.swap(true, Ordering::Relaxed) {
                        trace_warn!(
                            "the proxy for {safe_dst} is `{scheme}://`, which is not supported \
                             (only `http://` proxies are); connecting directly"
                        );
                    }
                }
                let mut direct = self.direct.clone();
                Box::pin(async move {
                    let inner = direct.call(dst).await?;
                    if let hyper_rustls::MaybeHttpsStream::Https(ref tls) = inner {
                        let _ = crate::pq_tls::observe_tls_negotiation(
                            tls.inner().get_ref().1,
                            "client",
                        );
                    }
                    Ok(Conn::Stream { inner })
                })
            }
            (Some(proxy), true) => {
                let mut through = self.tunnelled_tls(&proxy);
                Box::pin(async move {
                    let inner = through.call(dst).await?;
                    if let hyper_rustls::MaybeHttpsStream::Https(ref tls) = inner {
                        let _ = crate::pq_tls::observe_tls_negotiation(
                            tls.inner().get_ref().1,
                            "client",
                        );
                    }
                    Ok(Conn::Stream { inner })
                })
            }
            (Some(proxy), false) => {
                let mut tcp = self.tcp.clone();
                let proxy_uri = proxy.uri().clone();
                Box::pin(async move {
                    let inner = tcp.call(proxy_uri).await?;
                    Ok(Conn::Forwarded { inner })
                })
            }
        }
    }
}

/// Formats `uri` without userinfo or query string so credentials in URLs never
/// leak into error messages or logs.
fn redact_uri(uri: &http::Uri) -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    if let Some(scheme) = uri.scheme_str() {
        out.push_str(scheme);
        out.push_str("://");
    }
    if let Some(authority) = uri.authority() {
        out.push_str(authority.host());
        if let Some(port) = authority.port_u16() {
            let _ = write!(out, ":{port}");
        }
    }
    let path = uri.path();
    if !path.is_empty() {
        out.push_str(path);
    }
    out
}

impl<R> std::fmt::Debug for ProxyConnector<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxyConnector").finish_non_exhaustive()
    }
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
mod wire_tests;
