// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Canonical IP, host, and URL SSRF classification shared across the workspace.
//!
//! Centralizes the special-purpose IPv4/IPv6 range tables (RFC 6890, RFC 6052,
//! RFC 8215, RFC 3056, RFC 4380, RFC 3879, RFC 6666, plus cloud instance
//! metadata endpoints), `inet_aton` numeric IPv4 parsing, and HTTP(S) URL
//! structural checks (case-insensitive scheme, no userinfo, no IPv6 zone IDs or
//! percent-encoded hosts, no repeated trailing dots or empty labels, and
//! internal domain suffixes).
//!
//! Uses only `std` and `http`, so it compiles with no optional features enabled.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

// ── IPv4 classification ──────────────────────────────────────────────────────

/// Returns `true` if `v4` is a well-known cloud instance metadata address
/// (`169.254.169.254` for AWS/GCP/Azure/DigitalOcean or `100.100.100.200` for
/// Alibaba Cloud).
#[must_use]
pub const fn is_cloud_imds_v4(v4: Ipv4Addr) -> bool {
    matches!(v4.octets(), [169, 254, 169, 254] | [100, 100, 100, 200])
}

/// Returns `true` if `v4` falls inside an RFC 5737 documentation block
/// (`192.0.2.0/24`, `198.51.100.0/24`, `203.0.113.0/24`).
#[must_use]
pub const fn is_documentation_v4(v4: Ipv4Addr) -> bool {
    matches!(
        v4.octets(),
        [192, 0, 2, _] | [198, 51, 100, _] | [203, 0, 113, _]
    )
}

/// Returns `true` if `v4` belongs to a special-purpose range that is never a
/// legitimate routable target even on a private LAN:
/// - `0.0.0.0/8` (unspecified / "this network", RFC 1122)
/// - `169.254.0.0/16` (link-local, RFC 3927; includes `169.254.169.254` IMDS)
/// - `100.100.100.200` (Alibaba Cloud IMDS, inside CGNAT `100.64.0.0/10`)
/// - `192.0.0.0/24` (IETF protocol assignments, RFC 6890)
/// - `198.18.0.0/15` (benchmarking, RFC 2544)
/// - `224.0.0.0/4` (multicast)
/// - `240.0.0.0/4` (reserved and `255.255.255.255` limited broadcast)
#[must_use]
pub const fn is_special_non_lan_v4(v4: Ipv4Addr) -> bool {
    let [a, b, c, _] = v4.octets();
    a == 0
        || v4.is_link_local()
        || is_cloud_imds_v4(v4)
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (b & 0xfe) == 18)
        || a >= 224
}

/// Returns `true` if `v4` is a private LAN, loopback, or shared CGNAT address
/// (excluding cloud metadata addresses such as `100.100.100.200`).
#[must_use]
pub const fn is_lan_v4(v4: Ipv4Addr) -> bool {
    if is_special_non_lan_v4(v4) {
        return false;
    }
    let [a, b, _, _] = v4.octets();
    v4.is_private() || v4.is_loopback() || (a == 100 && (b & 0xc0) == 64)
}

/// Returns `true` if `v4` is not a globally routable public IPv4 address.
///
/// Covers RFC 6890 special-purpose ranges, excluding RFC 5737 documentation
/// blocks which are unrouted and used across ecosystem tests; see
/// [`is_non_public_ip_strict`] to include documentation blocks.
#[must_use]
pub const fn is_non_public_v4(v4: Ipv4Addr) -> bool {
    is_special_non_lan_v4(v4) || is_lan_v4(v4)
}

// ── IPv6 classification ──────────────────────────────────────────────────────

const fn v4_from_hextets(hi: u16, lo: u16) -> Ipv4Addr {
    let [a, b] = hi.to_be_bytes();
    let [c, d] = lo.to_be_bytes();
    Ipv4Addr::new(a, b, c, d)
}

/// Recovers an embedded IPv4 address from IPv6 transition/translation encodings:
/// - IPv4-mapped (`::ffff:0:0/96`, RFC 4291)
/// - IPv4-translated (`::ffff:0:0:0/96`, RFC 2765)
/// - Deprecated IPv4-compatible (`::/96`, excluding `::` and `::1`)
/// - NAT64 well-known prefix (`64:ff9b::/96`, RFC 6052)
/// - 6to4 (`2002::/16`, RFC 3056)
#[must_use]
pub const fn embedded_ipv4(v6: Ipv6Addr) -> Option<Ipv4Addr> {
    if let Some(v4) = v6.to_ipv4_mapped() {
        return Some(v4);
    }
    match v6.segments() {
        // Deprecated IPv4-compatible ::a.b.c.d, excluding :: and ::1.
        [0, 0, 0, 0, 0, 0, g, h] if g != 0 || h > 1 => Some(v4_from_hextets(g, h)),
        // IPv4-translated (RFC 2765), NAT64 well-known prefix 64:ff9b::/96
        // (RFC 6052), or 6to4 2002::/16 (RFC 3056).
        [0, 0, 0, 0, 0xffff, 0, g, h] | [0x0064, 0xff9b, 0, 0, 0, 0, g, h] | [0x2002, g, h, ..] => {
            Some(v4_from_hextets(g, h))
        }
        _ => None,
    }
}

/// Returns `true` if `v6` is AWS EC2 IPv6 IMDS (`fd00:ec2::254`) or embeds a
/// cloud IMDS IPv4 address.
#[must_use]
pub const fn is_cloud_imds_v6(v6: Ipv6Addr) -> bool {
    if matches!(v6.segments(), [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254]) {
        return true;
    }
    match embedded_ipv4(v6) {
        Some(v4) => is_cloud_imds_v4(v4),
        None => false,
    }
}

/// Returns `true` if `v6` falls inside the RFC 3849 documentation prefix
/// (`2001:db8::/32`) or embeds an RFC 5737 documentation IPv4 address.
#[must_use]
pub const fn is_documentation_v6(v6: Ipv6Addr) -> bool {
    let s = v6.segments();
    if s[0] == 0x2001 && s[1] == 0x0db8 {
        return true;
    }
    match embedded_ipv4(v6) {
        Some(v4) => is_documentation_v4(v4),
        None => false,
    }
}

/// Returns `true` if `v6` belongs to a special-purpose range that is never a
/// legitimate routable target even on a private LAN:
/// - `::` (unspecified)
/// - `fe80::/10` (link-local)
/// - `fec0::/10` (deprecated site-local, RFC 3879)
/// - `ff00::/8` (multicast)
/// - `fd00:ec2::254` (AWS EC2 IPv6 IMDS)
/// - `64:ff9b:1::/48` (local-use NAT64, RFC 8215)
/// - `2001::/32` (Teredo, RFC 4380)
/// - `2001:2::/48` (benchmarking, RFC 5180)
/// - `100::/64` (discard-only, RFC 6666)
/// - IPv4-mapped embedding a special non-LAN IPv4
/// - NAT64 (`64:ff9b::/96`), 6to4 (`2002::/16`), IPv4-compatible (`::/96`), or
///   IPv4-translated (`::ffff:0:0:0/96`) embedding any non-public IPv4
#[must_use]
pub const fn is_special_non_lan_v6(v6: Ipv6Addr) -> bool {
    if let Some(v4) = v6.to_ipv4_mapped() {
        return is_special_non_lan_v4(v4);
    }
    if let Some(v4) = embedded_ipv4(v6) {
        return is_non_public_v4(v4);
    }
    let s = v6.segments();
    v6.is_unspecified()
        || (s[0] & 0xffc0) == 0xfe80
        || (s[0] & 0xffc0) == 0xfec0
        || (s[0] & 0xff00) == 0xff00
        || matches!(s, [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254])
        || (s[0] == 0x0064 && s[1] == 0xff9b && s[2] == 0x0001)
        || (s[0] == 0x2001 && s[1] == 0)
        || (s[0] == 0x2001 && s[1] == 0x0002 && s[2] == 0)
        || (s[0] == 0x0100 && s[1] == 0 && s[2] == 0 && s[3] == 0)
}

/// Returns `true` if `v6` is loopback (`::1`), RFC 4193 unique-local
/// (`fc00::/7`, excluding AWS IPv6 IMDS `fd00:ec2::254`), or IPv4-mapped to a
/// LAN IPv4 address.
#[must_use]
pub const fn is_lan_v6(v6: Ipv6Addr) -> bool {
    if let Some(v4) = v6.to_ipv4_mapped() {
        return is_lan_v4(v4);
    }
    if is_special_non_lan_v6(v6) || embedded_ipv4(v6).is_some() {
        return false;
    }
    let s = v6.segments();
    v6.is_loopback() || (s[0] & 0xfe00) == 0xfc00
}

// ── Combined IpAddr predicates ───────────────────────────────────────────────

/// Returns `true` if `ip` is a cloud instance metadata address (directly or
/// embedded in IPv6).
#[must_use]
pub const fn is_cloud_imds_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_cloud_imds_v4(v4),
        IpAddr::V6(v6) => is_cloud_imds_v6(v6),
    }
}

/// Returns `true` if `ip` is in an RFC 5737 or RFC 3849 documentation range.
#[must_use]
pub const fn is_documentation_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_documentation_v4(v4),
        IpAddr::V6(v6) => is_documentation_v6(v6),
    }
}

/// Returns `true` if `ip` is in a special-purpose range never usable on a LAN.
///
/// Covers cloud IMDS, link-local, site-local, unspecified, multicast,
/// broadcast, reserved, benchmarking, IETF protocol assignments, discard,
/// Teredo, local-use NAT64, and transition prefixes smuggling non-public IPv4.
#[must_use]
pub const fn is_special_non_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_special_non_lan_v4(v4),
        IpAddr::V6(v6) => is_special_non_lan_v6(v6),
    }
}

/// Returns `true` if `ip` is canonical loopback (`127.0.0.0/8`, `::1`, or
/// `::ffff:127.0.0.0/104`).
#[must_use]
pub const fn is_loopback_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => {
            if v6.is_loopback() {
                return true;
            }
            match v6.to_ipv4_mapped() {
                Some(v4) => v4.is_loopback(),
                None => false,
            }
        }
    }
}

/// Returns `true` if `ip` is private, loopback, link-local, or otherwise non-public.
///
/// Excludes RFC 5737 / RFC 3849 documentation ranges; see
/// [`is_non_public_ip_strict`] to include them.
#[must_use]
pub const fn is_non_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_non_public_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = embedded_ipv4(v6) {
                return is_non_public_v4(v4);
            }
            is_special_non_lan_v6(v6) || is_lan_v6(v6)
        }
    }
}

/// Strict variant of [`is_non_public_ip`] that also rejects RFC 5737 and
/// RFC 3849 documentation ranges (`192.0.2.0/24`, `198.51.100.0/24`,
/// `203.0.113.0/24`, `2001:db8::/32`).
#[must_use]
pub const fn is_non_public_ip_strict(ip: IpAddr) -> bool {
    is_non_public_ip(ip) || is_documentation_ip(ip)
}

/// Whether `ip` announced over mDNS is safe to build an agent card URL from.
///
/// Always rejects cloud IMDS, link-local, site-local, unspecified, multicast,
/// broadcast, reserved, benchmarking, IETF protocol assignments, discard,
/// Teredo, local-use NAT64, deprecated IPv4-compatible IPv6 (`::a.b.c.d`
/// except `::1`), and NAT64/6to4 smuggling any non-public IPv4. When
/// `allow_public` is `false`, restricts to LAN-local addresses (`10/8`,
/// `172.16/12`, `192.168/16`, `100.64/10` excluding Alibaba IMDS, `fc00::/7`
/// excluding AWS IPv6 IMDS, and loopback).
#[must_use]
pub const fn is_usable_mdns_ip(ip: IpAddr, allow_public: bool) -> bool {
    match ip {
        IpAddr::V4(v4) => !is_special_non_lan_v4(v4) && (allow_public || is_lan_v4(v4)),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return !is_special_non_lan_v4(v4) && (allow_public || is_lan_v4(v4));
            }
            // Reject deprecated IPv4-compatible IPv6 (`::a.b.c.d`) except `::1`.
            let s = v6.segments();
            if !v6.is_loopback()
                && s[0] == 0
                && s[1] == 0
                && s[2] == 0
                && s[3] == 0
                && s[4] == 0
                && s[5] == 0
            {
                return false;
            }
            if is_special_non_lan_v6(v6) {
                return false;
            }
            allow_public || is_lan_v6(v6)
        }
    }
}

// ── Numeric IPv4 (`inet_aton`) parsing ───────────────────────────────────────

/// Parses one C-style unsigned integer (`0x`/`0X` hex, leading-`0` octal, or
/// decimal) without accepting leading signs. Overflow yields `None`.
#[must_use]
pub fn parse_c_integer(s: &str) -> Option<u64> {
    if s.is_empty() {
        return None;
    }
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u64::from_str_radix(hex, 16).ok()
    } else if s.len() > 1 && s.starts_with('0') {
        let oct = &s[1..];
        if !oct.bytes().all(|b| matches!(b, b'0'..=b'7')) {
            return None;
        }
        u64::from_str_radix(oct, 8).ok()
    } else {
        if !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse::<u64>().ok()
    }
}

/// Parses non-canonical `inet_aton` numeric IPv4 encodings.
///
/// Covers single 32-bit integers, `0x…` hex, leading-`0` octal, and packed
/// 1-, 2-, and 3-part short forms that `Ipv4Addr::from_str` rejects but
/// `getaddrinfo` accepts.
#[must_use]
pub fn parse_numeric_ipv4(host: &str) -> Option<Ipv4Addr> {
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() > 4 {
        return None;
    }
    let mut vals: Vec<u64> = Vec::with_capacity(parts.len());
    for p in &parts {
        vals.push(parse_c_integer(p)?);
    }
    let (last, head) = vals.split_last()?;
    let mut octets = [0_u8; 4];
    for (slot, part) in octets.iter_mut().zip(head) {
        *slot = u8::try_from(*part).ok()?;
    }
    let tail_bytes = 4 - head.len();
    if *last > (1_u64 << (8 * tail_bytes)) - 1 {
        return None;
    }
    let last = u32::try_from(*last).ok()?;
    octets[head.len()..].copy_from_slice(&last.to_be_bytes()[head.len()..]);
    Some(Ipv4Addr::from(octets))
}

// ── Hostname & URL parsing ───────────────────────────────────────────────────

/// Returns `true` if `host_lower` is a reserved local or internal DNS name.
///
/// Expects `host_lower` to be ASCII-lowercased with at most one root dot
/// stripped. Matches `localhost`, `*.localhost`, `local`, `*.local`,
/// `internal`, `*.internal`, `home.arpa`, and `*.home.arpa`.
#[must_use]
#[allow(clippy::case_sensitive_file_extension_comparisons)]
pub fn is_internal_hostname(host_lower: &str) -> bool {
    host_lower == "localhost"
        || host_lower.ends_with(".localhost")
        || host_lower == "local"
        || host_lower.ends_with(".local")
        || host_lower == "internal"
        || host_lower.ends_with(".internal")
        || host_lower == "home.arpa"
        || host_lower.ends_with(".home.arpa")
}

/// Returns `uri`'s explicit port, or its scheme default (`443` for `https`,
/// `80` otherwise), matching schemes case-insensitively per RFC 3986 §3.1.
#[must_use]
pub fn default_http_port(uri: &http::Uri) -> u16 {
    if let Some(port) = uri.port_u16() {
        return port;
    }
    if uri
        .scheme_str()
        .is_some_and(|s| s.eq_ignore_ascii_case("https"))
    {
        443
    } else {
        80
    }
}

/// Classification of an HTTP(S) URL's host component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKind {
    /// A standard dotted-quad IPv4 or bracketed IPv6 literal.
    Ip(IpAddr),
    /// A non-canonical `inet_aton` numeric/hex/octal/short-form IPv4 literal.
    NumericIpv4(Ipv4Addr),
    /// A lowercased DNS hostname (with at most one root trailing dot stripped).
    Domain(String),
}

/// Parsed and structurally validated HTTP(S) URL metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedHttpUrl {
    /// `true` for `https` (any ASCII case), `false` for `http`.
    pub is_https: bool,
    /// Explicit port or scheme default (`443` / `80`).
    pub port: u16,
    /// Raw host slice as reported by [`http::Uri::host`].
    pub raw_host: String,
    /// Canonical lowercased host (unbracketed, single root dot stripped).
    pub canonical_host: String,
    /// Parsed host classification.
    pub host_kind: HostKind,
    /// Whether the host ended with a single DNS root trailing dot (`.`).
    pub had_trailing_dot: bool,
}

impl ParsedHttpUrl {
    /// Whether the host is a canonical literal IP address (requiring no DNS
    /// resolution).
    #[must_use]
    pub const fn is_literal_ip(&self) -> bool {
        matches!(self.host_kind, HostKind::Ip(_))
    }

    /// The host string to pass as the pin key to a custom HTTP DNS resolver.
    ///
    /// Preserves the URI's host spelling (unbracketed and with at most one
    /// root trailing dot stripped) rather than rewriting obfuscated numeric
    /// IPv4 literals to dotted-quad, so the resolver matches the exact `Name`
    /// that `hyper` queries at connect time.
    #[must_use]
    pub fn pin_host(&self) -> &str {
        let unbracketed = self
            .raw_host
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(self.raw_host.as_str());
        unbracketed.strip_suffix('.').unwrap_or(unbracketed)
    }

    /// When the host is an `inet_aton` numeric IPv4 literal, returns its
    /// decoded [`SocketAddr`] at [`Self::port`] so callers can validate and
    /// pin it directly without re-entering the OS resolver.
    #[must_use]
    pub const fn numeric_ipv4_socket_addr(&self) -> Option<SocketAddr> {
        match self.host_kind {
            HostKind::NumericIpv4(v4) => Some(SocketAddr::new(IpAddr::V4(v4), self.port)),
            HostKind::Ip(_) | HostKind::Domain(_) => None,
        }
    }

    /// Whether the host names loopback in any form (canonical loopback IP,
    /// numeric loopback IPv4, `localhost`, or `*.localhost`).
    #[must_use]
    pub fn targets_loopback(&self) -> bool {
        match &self.host_kind {
            HostKind::Ip(ip) => is_loopback_ip(*ip),
            HostKind::NumericIpv4(v4) => v4.is_loopback(),
            HostKind::Domain(d) => d == "localhost" || d.ends_with(".localhost"),
        }
    }

    /// Whether the host is direct loopback suitable for plaintext `http://`
    /// local development (`localhost` without trailing dot, or canonical
    /// loopback IP without obfuscation).
    ///
    /// When `exact_127_0_0_1_only` is `true`, IPv4 loopback is restricted to
    /// `127.0.0.1` (and `::1` for IPv6) rather than all of `127.0.0.0/8`.
    #[must_use]
    pub fn is_direct_loopback(&self, exact_127_0_0_1_only: bool) -> bool {
        if self.had_trailing_dot {
            return false;
        }
        match &self.host_kind {
            HostKind::Domain(d) => d == "localhost",
            HostKind::Ip(ip) => {
                if exact_127_0_0_1_only {
                    *ip == IpAddr::V4(Ipv4Addr::LOCALHOST) || *ip == IpAddr::V6(Ipv6Addr::LOCALHOST)
                } else {
                    is_loopback_ip(*ip)
                }
            }
            HostKind::NumericIpv4(_) => false,
        }
    }
}

/// Reason an HTTP(S) URL or resolved address was refused by the SSRF guard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UrlRejection {
    /// The string could not be parsed as an [`http::Uri`].
    InvalidUri(String),
    /// The URL omitted a scheme.
    MissingScheme,
    /// The URL used a scheme other than `http` or `https`.
    UnsupportedScheme(String),
    /// The URL had no host component.
    MissingHost,
    /// The URL authority carried userinfo (`@`).
    UserinfoNotAllowed,
    /// The host carried a `%` (IPv6 zone ID or percent-encoded obfuscation).
    ZoneIdOrPercentEncodedHost,
    /// A bracketed host was not a valid IPv6 literal.
    InvalidBracketedHost,
    /// The host contained an empty label (e.g., `a..b` or repeated trailing dots `example.com..`).
    EmptyLabel,
    /// The hostname had no dot (single-label internal search-domain name).
    SingleLabelHost,
    /// The host or resolved IP falls in a private, loopback, or special-purpose range.
    NonPublicIp {
        /// The disallowed address.
        ip: IpAddr,
    },
    /// The host used an obfuscated `inet_aton` numeric IPv4 spelling of a non-public IP.
    ObfuscatedIpv4 {
        /// The decoded IPv4 address.
        ip: Ipv4Addr,
    },
    /// The hostname used a reserved local or internal suffix.
    InternalHostname,
    /// Plaintext `http://` targeting a non-loopback host.
    PlaintextNonLoopback,
    /// Discovered OIDC endpoint targeted loopback from a non-loopback issuer.
    CrossOriginLoopback,
    /// Discovered OIDC endpoint targeted a private/internal host other than the configured issuer.
    CrossOriginPrivateOrInternal,
}

impl fmt::Display for UrlRejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUri(e) => write!(f, "invalid URL: {e}"),
            Self::MissingScheme => write!(f, "missing scheme (expected http:// or https://)"),
            Self::UnsupportedScheme(s) => {
                write!(f, "unsupported scheme: {s} (expected http or https)")
            }
            Self::MissingHost => write!(f, "missing host"),
            Self::UserinfoNotAllowed => write!(f, "must not contain userinfo"),
            Self::ZoneIdOrPercentEncodedHost => {
                write!(f, "carries an IPv6 zone identifier or percent-encoded host")
            }
            Self::InvalidBracketedHost => write!(f, "invalid bracketed IPv6 host"),
            Self::EmptyLabel => write!(f, "host has an empty label"),
            Self::SingleLabelHost => {
                write!(
                    f,
                    "targets a single-label hostname, which names an internal host"
                )
            }
            Self::NonPublicIp { ip } => write!(f, "targets private/loopback address: {ip}"),
            Self::ObfuscatedIpv4 { ip } => {
                write!(f, "targets private/loopback address ({ip})")
            }
            Self::InternalHostname => write!(f, "targets local/internal hostname"),
            Self::PlaintextNonLoopback => {
                write!(f, "plaintext http:// is allowed only to a loopback host")
            }
            Self::CrossOriginLoopback => {
                write!(f, "targets loopback from a non-loopback issuer")
            }
            Self::CrossOriginPrivateOrInternal => {
                write!(f, "targets a private or internal host")
            }
        }
    }
}

impl std::error::Error for UrlRejection {}

/// Parses and structurally validates an `http://` or `https://` URL.
///
/// Enforces:
/// - case-insensitive `http` or `https` scheme;
/// - no authority userinfo (`@`);
/// - non-empty host with no `%` (rejecting IPv6 zone identifiers and
///   percent-encoded host obfuscations);
/// - strict IPv6 parsing for bracketed hosts;
/// - at most one trailing dot (rejecting repeated trailing dots such as
///   `example.com..` and empty labels such as `a..b.com`).
///
/// # Errors
///
/// Returns [`UrlRejection`] describing why the URL structure was refused.
pub fn parse_http_url(url: &str) -> Result<ParsedHttpUrl, UrlRejection> {
    let uri: http::Uri = url
        .parse()
        .map_err(|e: http::uri::InvalidUri| UrlRejection::InvalidUri(e.to_string()))?;

    let scheme = uri.scheme_str().ok_or(UrlRejection::MissingScheme)?;
    let is_https = if scheme.eq_ignore_ascii_case("https") {
        true
    } else if scheme.eq_ignore_ascii_case("http") {
        false
    } else {
        return Err(UrlRejection::UnsupportedScheme(scheme.to_owned()));
    };

    if uri.authority().is_some_and(|a| a.as_str().contains('@')) {
        return Err(UrlRejection::UserinfoNotAllowed);
    }

    let raw_host = uri
        .host()
        .filter(|h| !h.is_empty())
        .ok_or(UrlRejection::MissingHost)?;

    if raw_host.contains('%') {
        return Err(UrlRejection::ZoneIdOrPercentEncodedHost);
    }

    let port = default_http_port(&uri);

    // Bracketed host must be a syntactically valid IPv6 literal.
    if raw_host.starts_with('[') || raw_host.ends_with(']') {
        let inner = raw_host
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .ok_or(UrlRejection::InvalidBracketedHost)?;
        let v6 = inner
            .parse::<Ipv6Addr>()
            .map_err(|_| UrlRejection::InvalidBracketedHost)?;
        return Ok(ParsedHttpUrl {
            is_https,
            port,
            raw_host: raw_host.to_owned(),
            canonical_host: v6.to_string(),
            host_kind: HostKind::Ip(IpAddr::V6(v6)),
            had_trailing_dot: false,
        });
    }

    let (bare, had_trailing_dot) = raw_host
        .strip_suffix('.')
        .map_or((raw_host, false), |stripped| (stripped, true));

    if bare.is_empty() || bare.split('.').any(str::is_empty) {
        return Err(UrlRejection::EmptyLabel);
    }

    if let Ok(ip) = bare.parse::<IpAddr>() {
        return Ok(ParsedHttpUrl {
            is_https,
            port,
            raw_host: raw_host.to_owned(),
            canonical_host: ip.to_string(),
            host_kind: HostKind::Ip(ip),
            had_trailing_dot,
        });
    }

    if let Some(v4) = parse_numeric_ipv4(bare) {
        return Ok(ParsedHttpUrl {
            is_https,
            port,
            raw_host: raw_host.to_owned(),
            canonical_host: v4.to_string(),
            host_kind: HostKind::NumericIpv4(v4),
            had_trailing_dot,
        });
    }

    let lower = bare.to_ascii_lowercase();
    Ok(ParsedHttpUrl {
        is_https,
        port,
        raw_host: raw_host.to_owned(),
        canonical_host: lower.clone(),
        host_kind: HostKind::Domain(lower),
        had_trailing_dot,
    })
}

/// Validates that `url` targets a public HTTP(S) host (no I/O).
///
/// Blocks all private, loopback, link-local, CGNAT, cloud IMDS, special-purpose
/// IPv4/IPv6 ranges (including NAT64, 6to4, Teredo, site-local, discard,
/// reserved, benchmarking, IETF protocol assignments), numeric/hex/octal IPv4
/// obfuscations of non-public addresses, userinfo, IPv6 zone IDs, repeated
/// trailing dots, empty labels, single-label hostnames, and reserved
/// local/internal suffixes.
///
/// # Errors
///
/// Returns [`UrlRejection`] when the URL fails any check.
pub fn check_public_url(url: &str) -> Result<ParsedHttpUrl, UrlRejection> {
    let parsed = parse_http_url(url)?;
    match &parsed.host_kind {
        HostKind::Ip(ip) => {
            if is_non_public_ip(*ip) {
                return Err(UrlRejection::NonPublicIp { ip: *ip });
            }
        }
        HostKind::NumericIpv4(v4) => {
            if is_non_public_v4(*v4) {
                return Err(UrlRejection::ObfuscatedIpv4 { ip: *v4 });
            }
        }
        HostKind::Domain(domain) => {
            if is_internal_hostname(domain) {
                return Err(UrlRejection::InternalHostname);
            }
            if !domain.contains('.') {
                return Err(UrlRejection::SingleLabelHost);
            }
        }
    }
    Ok(parsed)
}

/// Validates a standalone JWKS or OIDC issuer URL.
///
/// Requires `https://` (or `http://` only to direct loopback) and refuses all
/// non-loopback non-public IP ranges, cloud IMDS, obfuscated numeric IPv4
/// literals, userinfo, zone IDs, repeated trailing dots, and internal domain
/// suffixes.
///
/// When `exact_127_0_0_1_only` is `true`, plaintext `http://` loopback accepts
/// only `localhost`, `127.0.0.1`, and `[::1]` (rejecting e.g. `127.0.0.2`).
///
/// # Errors
///
/// Returns [`UrlRejection`] when the URL is refused.
pub fn check_jwks_url(
    url: &str,
    exact_127_0_0_1_only: bool,
) -> Result<ParsedHttpUrl, UrlRejection> {
    let parsed = parse_http_url(url)?;
    let direct_loopback = parsed.is_direct_loopback(exact_127_0_0_1_only);

    if !parsed.is_https && !direct_loopback {
        return Err(UrlRejection::PlaintextNonLoopback);
    }

    match &parsed.host_kind {
        HostKind::Ip(ip) => {
            if !direct_loopback && is_non_public_ip(*ip) {
                return Err(UrlRejection::NonPublicIp { ip: *ip });
            }
        }
        HostKind::NumericIpv4(v4) => {
            if is_non_public_v4(*v4) {
                return Err(UrlRejection::ObfuscatedIpv4 { ip: *v4 });
            }
        }
        HostKind::Domain(domain) => {
            if !direct_loopback && is_internal_hostname(domain) {
                return Err(UrlRejection::InternalHostname);
            }
        }
    }
    Ok(parsed)
}

/// Validates an OIDC discovery-advertised endpoint (`token_endpoint` or
/// `jwks_uri`) against the configured `issuer` origin:
/// - enforces `parse_http_url` (case-insensitive `http`/`https`, no userinfo,
///   no zone ID / `%`, no repeated trailing dots or empty labels);
/// - requires `https://` unless targeting direct loopback;
/// - unconditionally blocks special non-LAN / cloud IMDS / transition-smuggled
///   ranges and obfuscated `inet_aton` non-public IPv4 literals;
/// - permits loopback targets only when `issuer` itself targets loopback;
/// - permits private LAN IPs or `.local`/`.internal`/`.home.arpa` hostnames
///   only when `issuer` explicitly names the exact same canonical host.
///
/// # Errors
///
/// Returns [`UrlRejection`] when the discovered endpoint violates the policy.
pub fn check_oidc_discovered_url(
    endpoint: &str,
    issuer: &str,
) -> Result<ParsedHttpUrl, UrlRejection> {
    let parsed = parse_http_url(endpoint)?;

    if !parsed.is_https && !parsed.is_direct_loopback(false) {
        return Err(UrlRejection::PlaintextNonLoopback);
    }

    // Never allow obfuscated numeric IPv4 spellings of non-public addresses
    // or special non-LAN / IMDS / tunnel-smuggled addresses, regardless of issuer.
    match &parsed.host_kind {
        HostKind::Ip(ip) if is_special_non_lan_ip(*ip) => {
            return Err(UrlRejection::NonPublicIp { ip: *ip });
        }
        HostKind::NumericIpv4(v4) if is_non_public_v4(*v4) => {
            return Err(UrlRejection::ObfuscatedIpv4 { ip: *v4 });
        }
        _ => {}
    }

    let issuer_parsed = parse_http_url(issuer).ok();

    // Loopback target is allowed only when the issuer itself is on loopback.
    if parsed.targets_loopback() {
        if issuer_parsed
            .as_ref()
            .is_some_and(ParsedHttpUrl::targets_loopback)
        {
            return Ok(parsed);
        }
        return Err(UrlRejection::CrossOriginLoopback);
    }

    // Private LAN IP or internal suffix is allowed only when the caller
    // explicitly configured the exact same canonical host as the issuer.
    let is_private_or_internal = match &parsed.host_kind {
        HostKind::Ip(ip) => is_non_public_ip(*ip),
        HostKind::NumericIpv4(v4) => is_non_public_v4(*v4),
        HostKind::Domain(d) => is_internal_hostname(d),
    };
    if is_private_or_internal
        && issuer_parsed
            .as_ref()
            .is_none_or(|iss| iss.canonical_host != parsed.canonical_host)
    {
        return Err(UrlRejection::CrossOriginPrivateOrInternal);
    }

    Ok(parsed)
}

/// Validates a DNS-resolved IP address against the caller's SSRF policy.
///
/// Always rejects special non-LAN / cloud IMDS / tunnel-smuggled ranges
/// (`is_special_non_lan_ip`). Loopback addresses are accepted only when
/// `allow_loopback` is `true`; private LAN addresses are accepted only when
/// `allow_lan` is `true`.
///
/// # Errors
///
/// Returns [`UrlRejection::NonPublicIp`] when `ip` is not permitted.
pub const fn check_resolved_ip(
    ip: IpAddr,
    allow_loopback: bool,
    allow_lan: bool,
) -> Result<(), UrlRejection> {
    if is_special_non_lan_ip(ip) {
        return Err(UrlRejection::NonPublicIp { ip });
    }
    if is_loopback_ip(ip) {
        return if allow_loopback {
            Ok(())
        } else {
            Err(UrlRejection::NonPublicIp { ip })
        };
    }
    if is_non_public_ip(ip) {
        return if allow_lan {
            Ok(())
        } else {
            Err(UrlRejection::NonPublicIp { ip })
        };
    }
    Ok(())
}

/// Returns `(allow_loopback, allow_lan)` DNS policy for a caller-configured
/// OIDC issuer URL during discovery.
#[must_use]
pub fn oidc_issuer_dns_policy(parsed_issuer: &ParsedHttpUrl) -> (bool, bool) {
    let allow_loopback = parsed_issuer.targets_loopback();
    let allow_lan = match &parsed_issuer.host_kind {
        HostKind::Ip(ip) => is_non_public_ip(*ip),
        HostKind::Domain(d) => is_internal_hostname(d),
        HostKind::NumericIpv4(_) => false,
    };
    (allow_loopback, allow_lan)
}

/// Returns `(allow_loopback, allow_lan)` DNS policy for a discovery-advertised
/// OIDC endpoint (`token_endpoint` or `jwks_uri`) relative to its `issuer`.
#[must_use]
pub fn oidc_discovered_dns_policy(parsed: &ParsedHttpUrl, issuer: &str) -> (bool, bool) {
    let issuer_parsed = parse_http_url(issuer).ok();
    let allow_loopback = parsed.targets_loopback()
        && issuer_parsed
            .as_ref()
            .is_some_and(ParsedHttpUrl::targets_loopback);
    let same_host = issuer_parsed
        .as_ref()
        .is_some_and(|iss| iss.canonical_host == parsed.canonical_host);
    let allow_lan =
        same_host && matches!(&parsed.host_kind, HostKind::Domain(d) if is_internal_hostname(d));
    (allow_loopback, allow_lan)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn special_ranges_and_imds_are_classified_consistently() {
        for addr in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "100.64.0.1",
            "100.100.100.200",
            "169.254.169.254",
            "0.0.0.0",
            "192.0.0.1",
            "198.18.0.1",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "fc00::1",
            "fd00:ec2::254",
            "fe80::1",
            "fec0::1",
            "ff02::1",
            "100::1",
            "2001::1",
            "2001:2::1",
            "64:ff9b::169.254.169.254",
            "64:ff9b:1::10.0.0.1",
            "2002:a9fe:a9fe::1",
            "::ffff:169.254.169.254",
            "::ffff:0:169.254.169.254",
            "::169.254.169.254",
        ] {
            let ip: IpAddr = addr.parse().unwrap();
            assert!(is_non_public_ip(ip), "{addr} must be non-public");
            assert!(
                is_non_public_ip_strict(ip),
                "{addr} must be strict non-public"
            );
        }

        for doc in ["192.0.2.1", "198.51.100.1", "203.0.113.1", "2001:db8::1"] {
            let ip: IpAddr = doc.parse().unwrap();
            assert!(is_documentation_ip(ip), "{doc} is documentation");
            assert!(!is_non_public_ip(ip), "{doc} allowed in default check");
            assert!(is_non_public_ip_strict(ip), "{doc} blocked in strict check");
        }

        for imds in [
            "169.254.169.254",
            "100.100.100.200",
            "fd00:ec2::254",
            "::ffff:169.254.169.254",
            "64:ff9b::169.254.169.254",
            "2002:a9fe:a9fe::1",
        ] {
            let ip: IpAddr = imds.parse().unwrap();
            assert!(is_cloud_imds_ip(ip), "{imds} is cloud IMDS");
            assert!(is_special_non_lan_ip(ip), "{imds} is special non-LAN");
            assert!(!is_usable_mdns_ip(ip, false));
            assert!(!is_usable_mdns_ip(ip, true));
        }
    }

    #[test]
    fn numeric_ipv4_obfuscations_and_plus_sign_rejection() {
        assert_eq!(parse_numeric_ipv4("0x7f000001"), Some(Ipv4Addr::LOCALHOST));
        assert_eq!(parse_numeric_ipv4("2130706433"), Some(Ipv4Addr::LOCALHOST));
        assert_eq!(parse_numeric_ipv4("0177.0.0.1"), Some(Ipv4Addr::LOCALHOST));
        assert_eq!(
            parse_numeric_ipv4("169.254.43518"),
            Some(Ipv4Addr::new(169, 254, 169, 254))
        );
        assert_eq!(parse_c_integer("+127"), None);
        assert_eq!(parse_c_integer("0x+7f"), None);
    }

    #[test]
    fn url_structural_checks_reject_userinfo_zone_id_and_repeated_dots() {
        assert_eq!(
            check_public_url("https://user:pass@example.com/"),
            Err(UrlRejection::UserinfoNotAllowed)
        );
        assert_eq!(
            check_public_url("https://[fe80::1%25eth0.com]/"),
            Err(UrlRejection::ZoneIdOrPercentEncodedHost)
        );
        assert_eq!(
            check_public_url("https://example.com../"),
            Err(UrlRejection::EmptyLabel)
        );
        assert!(check_public_url("HTTPS://example.com./").is_ok());
    }

    #[test]
    fn exact_reserved_internal_domains_are_refused() {
        for bad in [
            "https://home.arpa/hook",
            "https://home.arpa./hook",
            "https://HOME.ARPA/hook",
            "https://local/hook",
            "https://internal/hook",
        ] {
            assert_eq!(
                check_public_url(bad),
                Err(UrlRejection::InternalHostname),
                "check_public_url must refuse {bad}"
            );
            assert_eq!(
                check_jwks_url(bad, false),
                Err(UrlRejection::InternalHostname),
                "check_jwks_url must refuse {bad}"
            );
            assert_eq!(
                check_oidc_discovered_url(bad, "https://idp.example.com"),
                Err(UrlRejection::CrossOriginPrivateOrInternal),
                "check_oidc_discovered_url from public issuer must refuse {bad}"
            );
        }
    }

    #[test]
    fn check_resolved_ip_enforces_policy() {
        let imds: IpAddr = "169.254.169.254".parse().unwrap();
        let alibaba: IpAddr = "100.100.100.200".parse().unwrap();
        let aws_v6: IpAddr = "fd00:ec2::254".parse().unwrap();
        let lan: IpAddr = "10.0.0.5".parse().unwrap();
        let lo: IpAddr = "127.0.0.1".parse().unwrap();
        let pub_ip: IpAddr = "8.8.8.8".parse().unwrap();

        for bad in [imds, alibaba, aws_v6] {
            assert!(check_resolved_ip(bad, true, true).is_err());
        }
        assert!(check_resolved_ip(lo, false, true).is_err());
        assert!(check_resolved_ip(lo, true, false).is_ok());
        assert!(check_resolved_ip(lan, true, false).is_err());
        assert!(check_resolved_ip(lan, false, true).is_ok());
        assert!(check_resolved_ip(pub_ip, false, false).is_ok());
    }

    #[test]
    fn pin_host_and_oidc_dns_policies_handle_numeric_ipv4_and_sub_localhost() {
        let numeric = check_jwks_url("https://0x08080808/jwks.json", false).unwrap();
        assert_eq!(numeric.pin_host(), "0x08080808");
        assert_eq!(
            numeric.numeric_ipv4_socket_addr(),
            Some("8.8.8.8:443".parse().unwrap())
        );

        let dotted = check_public_url("https://Example.COM./hook").unwrap();
        assert_eq!(dotted.pin_host(), "Example.COM");
        assert_eq!(dotted.numeric_ipv4_socket_addr(), None);

        // `https://idp.localhost:8443` targets loopback over HTTPS so both
        // discovery and discovered-endpoint DNS policy allow loopback.
        let sub_lo = parse_http_url("https://idp.localhost:8443").unwrap();
        assert_eq!(oidc_issuer_dns_policy(&sub_lo), (true, true));
        let discovered = check_oidc_discovered_url(
            "https://idp.localhost:8443/jwks",
            "https://idp.localhost:8443",
        )
        .unwrap();
        assert_eq!(
            oidc_discovered_dns_policy(&discovered, "https://idp.localhost:8443"),
            (true, true)
        );
    }
}
