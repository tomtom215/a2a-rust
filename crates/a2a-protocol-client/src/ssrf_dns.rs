// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! DNS resolution and IP pinning helpers for outbound SSRF-guarded client
//! fetches (JWKS, OIDC discovery, and OAuth 2.0 token endpoints).

use std::future::Future;
use std::net::SocketAddr;
use std::time::Duration;

use a2a_protocol_net::ssrf::{self, ParsedHttpUrl};

use crate::error::{ClientError, ClientResult};

/// Default timeout for SSRF pre-flight DNS lookups.
pub const DEFAULT_DNS_TIMEOUT: Duration = Duration::from_secs(10);

/// Returns `true` when the active HTTP client sends `url` through an `http://`
/// proxy (in which case the proxy, not this process, resolves the destination
/// hostname).
#[cfg(feature = "tls-rustls")]
pub fn is_proxied_by_env(url: &str) -> bool {
    let Ok(uri) = url.parse::<hyper::Uri>() else {
        return false;
    };
    let rules = a2a_protocol_net::proxy::matcher_from_env();
    a2a_protocol_net::proxy::intercept(&rules, &uri).is_some()
}

/// Plaintext builds without `tls-rustls` dial directly without a proxy
/// connector, so DNS is always resolved locally and must be validated.
#[cfg(not(feature = "tls-rustls"))]
pub const fn is_proxied_by_env(_url: &str) -> bool {
    false
}

/// Resolves `parsed`'s hostname through the system resolver, validates every
/// returned IP against `ssrf::check_resolved_ip`, and returns the deduplicated
/// addresses to pin for the TCP dial.
///
/// Returns `Ok(None)` when `parsed` is already a literal IP address or when
/// `proxied` is `true` (so the proxy resolves the name).
pub async fn resolve_and_pin(
    parsed: &ParsedHttpUrl,
    what: &str,
    allow_loopback: bool,
    allow_lan: bool,
    proxied: bool,
    timeout: Duration,
) -> ClientResult<Option<Vec<SocketAddr>>> {
    resolve_and_pin_with(
        parsed,
        what,
        allow_loopback,
        allow_lan,
        proxied,
        timeout,
        system_lookup,
    )
    .await
}

/// Testable counterpart of [`resolve_and_pin`] with an injected resolver.
pub async fn resolve_and_pin_with<F, Fut>(
    parsed: &ParsedHttpUrl,
    what: &str,
    allow_loopback: bool,
    allow_lan: bool,
    proxied: bool,
    timeout: Duration,
    lookup: F,
) -> ClientResult<Option<Vec<SocketAddr>>>
where
    F: FnOnce(String, u16) -> Fut,
    Fut: Future<Output = std::io::Result<Vec<SocketAddr>>>,
{
    if parsed.is_literal_ip() || proxied {
        return Ok(None);
    }

    if let Some(addr) = parsed.numeric_ipv4_socket_addr() {
        if let Err(reason) = ssrf::check_resolved_ip(addr.ip(), allow_loopback, allow_lan) {
            return Err(ClientError::InvalidEndpoint(format!(
                "{what} host {} decoded to disallowed address {}: {reason}",
                parsed.raw_host,
                addr.ip()
            )));
        }
        return Ok(Some(vec![addr]));
    }

    let host = parsed.canonical_host.clone();
    let port = parsed.port;
    let resolved = tokio::time::timeout(timeout, lookup(host.clone(), port))
        .await
        .map_err(|_| ClientError::Timeout(format!("{what} DNS resolution timed out for {host}")))?
        .map_err(|e| {
            ClientError::HttpClient(format!("{what} DNS resolution failed for {host}: {e}"))
        })?;

    let mut checked = Vec::new();
    for addr in resolved {
        if let Err(reason) = ssrf::check_resolved_ip(addr.ip(), allow_loopback, allow_lan) {
            return Err(ClientError::InvalidEndpoint(format!(
                "{what} hostname {host} resolved to disallowed address {}: {reason}",
                addr.ip()
            )));
        }
        if !checked.contains(&addr) {
            checked.push(addr);
        }
    }

    if checked.is_empty() {
        return Err(ClientError::HttpClient(format!(
            "{what} hostname {host} did not resolve to any addresses"
        )));
    }

    Ok(Some(checked))
}

async fn system_lookup(host: String, port: u16) -> std::io::Result<Vec<SocketAddr>> {
    tokio::net::lookup_host((host.as_str(), port))
        .await
        .map(Iterator::collect)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rebinding_to_private_or_imds_ip_is_refused() {
        let parsed = ssrf::check_jwks_url("https://rebind.example.com/jwks.json", false).unwrap();
        for bad in [
            "127.0.0.1:443",
            "10.0.0.1:443",
            "169.254.169.254:443",
            "100.100.100.200:443",
            "[fd00:ec2::254]:443",
            "[64:ff9b::169.254.169.254]:443",
            "[2002:a9fe:a9fe::1]:443",
            "[2001::1]:443",
            "[fec0::1]:443",
            "[100::1]:443",
            "240.0.0.1:443",
            "198.18.0.1:443",
            "192.0.0.1:443",
        ] {
            let addr: SocketAddr = bad.parse().unwrap();
            let err = resolve_and_pin_with(
                &parsed,
                "JWKS URL",
                false,
                false,
                false,
                Duration::from_secs(1),
                move |_, _| async move { Ok(vec![addr]) },
            )
            .await
            .expect_err("disallowed resolved IP must be rejected");
            assert!(
                matches!(err, ClientError::InvalidEndpoint(_)),
                "{bad}: {err:?}"
            );
        }
    }

    #[tokio::test]
    async fn mixed_public_and_private_answer_is_refused_whole() {
        let parsed = ssrf::check_jwks_url("https://rebind.example.com/jwks.json", false).unwrap();
        let addrs: Vec<SocketAddr> = vec![
            "93.184.216.34:443".parse().unwrap(),
            "169.254.169.254:443".parse().unwrap(),
        ];
        let err = resolve_and_pin_with(
            &parsed,
            "JWKS URL",
            false,
            false,
            false,
            Duration::from_secs(1),
            move |_, _| async move { Ok(addrs) },
        )
        .await
        .expect_err("mixed answer with IMDS IP must be refused");
        assert!(matches!(err, ClientError::InvalidEndpoint(_)), "{err:?}");
    }

    #[tokio::test]
    async fn public_answer_is_deduplicated_and_returned_for_pinning() {
        let parsed = ssrf::check_jwks_url("https://keys.example.com/jwks.json", false).unwrap();
        let a: SocketAddr = "93.184.216.34:443".parse().unwrap();
        let b: SocketAddr = "93.184.216.35:443".parse().unwrap();
        let pinned = resolve_and_pin_with(
            &parsed,
            "JWKS URL",
            false,
            false,
            false,
            Duration::from_secs(1),
            move |_, _| async move { Ok(vec![a, a, b]) },
        )
        .await
        .expect("public addrs accepted")
        .expect("domain pins resolved addrs");
        assert_eq!(pinned, vec![a, b]);
    }

    #[tokio::test]
    async fn numeric_ipv4_pins_directly_under_raw_host_without_calling_dns() {
        let parsed = ssrf::check_jwks_url("https://0x08080808/jwks.json", false).unwrap();
        let pinned = resolve_and_pin_with(
            &parsed,
            "JWKS URL",
            false,
            false,
            false,
            Duration::from_secs(1),
            |_, _| async { panic!("numeric IPv4 must not call system DNS") },
        )
        .await
        .expect("public numeric IPv4 accepted")
        .expect("numeric IPv4 returns direct pin");
        let expected: SocketAddr = "8.8.8.8:443".parse().unwrap();
        assert_eq!(pinned, vec![expected]);
        assert_eq!(parsed.pin_host(), "0x08080808");
        let mut resolver =
            crate::transport::resolver::Resolver::pinned_addrs(parsed.pin_host(), pinned);
        let addrs: Vec<SocketAddr> =
            tower_service::Service::call(&mut resolver, "0x08080808".parse().expect("dns name"))
                .await
                .expect("pinned lookup succeeds")
                .collect();
        assert_eq!(addrs, vec![expected]);
    }
}
