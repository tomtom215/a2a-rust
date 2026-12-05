// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! HTTP proxies for every outbound HTTP client of this crate: OTLP export,
//! push-notification delivery, JWKS and OIDC discovery, and the model client of
//! the tool loop. `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` and `NO_PROXY`, as
//! curl, Go's `net/http` and reqwest read them.
//!
//! The OTLP export client dialled every collector directly and ignored all
//! four. Measured 2026-10-26 against `hello-agent`: with `HTTP_PROXY` set and
//! an endpoint only the proxy could resolve, the proxy received nothing. In a
//! network whose only way out is a proxy, telemetry exported nothing and said
//! nothing. The other outbound clients (push delivery, JWKS, the model) had
//! the same fault until 2026-10-31 (audit N-B-1): they now share this
//! connector. The rules and the connector are `a2a-protocol-net`'s, the one
//! implementation the client crate uses too (until 0.16.0 each crate held a
//! copy). What is the server's own is here: the explicit setting the OTLP
//! builder takes ([`ProxySetting`]), the environment read as the
//! OpenTelemetry specification asks ([`process_env`]), and the connector's
//! resolver, [`PinResolver`](super::resolver::PinResolver), which fixes a
//! webhook's host to the addresses that were checked (audit D-13, SEC-13).
//!
//! The rules are `hyper-util`'s [`Matcher`] (curl's `NO_PROXY` semantics:
//! comma-separated hosts, domain suffixes, CIDR ranges, `*`), fed from the
//! injected [`Env`] so they are testable without writing the process
//! environment. What each destination does:
//!
//! - `https://` endpoint, HTTP proxy: an `HTTP CONNECT` tunnel, TLS inside it,
//!   so the collector's certificate is still verified end to end.
//! - `http://` endpoint, HTTP proxy, OTLP/HTTP: a forward proxy request, the
//!   absolute URI in the request line and `Proxy-Authorization` from the
//!   proxy URL's userinfo.
//! - `http://` endpoint, HTTP proxy, OTLP/gRPC: a tunnel, because HTTP/2
//!   cannot be forwarded as a plain request.
//! - A proxy URL that is not `http://` (`https://`, `socks5://`): not
//!   supported. The export goes direct and says so once, rather than
//!   refusing to start over a variable that is set for every other tool in
//!   the process.

// The rules (`matcher`, `intercept`) are in every build: the plaintext push
// client follows them too (`net::plain`, audit NEW-b-3). The connector below
// them speaks TLS and is built where rustls is.

use hyper_util::client::proxy::matcher::Matcher;

// The OTLP/gRPC exporter's tunnel; the other clients go through the connector.
#[cfg(feature = "otlp")]
pub use a2a_protocol_net::connector::tunnel;
pub use a2a_protocol_net::proxy::intercept;

/// The connector every TLS-capable outbound client of this crate dials
/// through: `a2a-protocol-net`'s, over [`Tcp`](super::resolver::Tcp), whose
/// resolver answers a pinned host with the checked addresses only.
#[cfg(any(feature = "tls-rustls", feature = "otlp"))]
pub type ProxyConnector = a2a_protocol_net::connector::ProxyConnector<super::resolver::PinResolver>;

/// Where variables come from: the process environment, or a test's table.
pub type Env = dyn Fn(&str) -> Option<String> + Send + Sync;

/// The process environment, with an empty value read as unset — as the
/// OpenTelemetry specification asks ("an empty value MUST be treated as if it
/// were not set").
pub fn process_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// Where the proxy rules come from.
///
/// `Url` and `Off` are set only by the OTLP builder (`with_proxy_url`,
/// `without_proxy`); the other outbound clients read the environment.
#[derive(Clone, Debug, Default)]
#[cfg_attr(not(feature = "otlp"), allow(dead_code))]
pub enum ProxySetting {
    /// `ALL_PROXY`, `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY`, in either case.
    #[default]
    Environment,
    /// This URL for every destination, in code. `NO_PROXY` does not apply:
    /// a proxy chosen in code is explicit, and must not change with the
    /// machine it runs on (the integration tests found that it did, on a host
    /// whose `NO_PROXY` names `localhost`).
    Url(String),
    /// No proxy, whatever the environment says.
    Off,
}

/// The rules `setting` and `env` give.
pub fn matcher(env: &Env, setting: &ProxySetting) -> Matcher {
    // CGI: a request header can set `HTTP_PROXY` there (httpoxy), so, like
    // curl and hyper-util's own `from_env`, no proxy is used, not even one
    // chosen in code.
    if env("REQUEST_METHOD").is_some() {
        return Matcher::builder().build();
    }
    match setting {
        ProxySetting::Off => Matcher::builder().build(),
        ProxySetting::Url(url) => Matcher::builder().all(url.as_str()).build(),
        ProxySetting::Environment => a2a_protocol_net::proxy::matcher_from(env),
    }
}

// The rules and the connector are tested in `a2a-protocol-net`; what is
// tested here is the setting.
#[cfg(test)]
mod tests;
