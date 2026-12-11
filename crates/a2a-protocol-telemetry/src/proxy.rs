// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Proxy selection and TCP/TLS connector wiring for OTLP export, backed by
//! `a2a-protocol-net`.

use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::connect::dns::GaiResolver;
use hyper_util::client::proxy::matcher::Matcher;

pub use a2a_protocol_net::connector::tunnel;
pub use a2a_protocol_net::proxy::intercept;

/// The TLS-capable proxy connector OTLP/HTTP export dials through.
pub type ProxyConnector = a2a_protocol_net::connector::ProxyConnector<GaiResolver>;

/// A TCP connector resolving through the system resolver.
pub fn system_tcp() -> HttpConnector<GaiResolver> {
    HttpConnector::new()
}

/// Where environment variables come from: the process environment, or a test table.
pub type Env = dyn Fn(&str) -> Option<String> + Send + Sync;

/// The process environment, with empty values treated as unset per the
/// OpenTelemetry environment specification.
pub fn process_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// Where proxy rules come from for OTLP export.
#[derive(Clone, Debug, Default)]
pub enum ProxySetting {
    /// `ALL_PROXY`, `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY`, in either case.
    #[default]
    Environment,
    /// Use this explicit proxy URL for every destination.
    Url(String),
    /// Disable proxy resolution regardless of environment variables.
    Off,
}

/// Builds the proxy [`Matcher`] for `setting` and `env`.
pub fn matcher(env: &Env, setting: &ProxySetting) -> Matcher {
    if env("REQUEST_METHOD").is_some() {
        return Matcher::builder().build();
    }
    match setting {
        ProxySetting::Off => Matcher::builder().build(),
        ProxySetting::Url(url) => Matcher::builder().all(url.as_str()).build(),
        ProxySetting::Environment => a2a_protocol_net::proxy::matcher_from(env),
    }
}
