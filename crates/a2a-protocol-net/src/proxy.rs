// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The proxy rules: `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY` and `NO_PROXY`.
//!
//! Each in either case, as curl, Go's `net/http` and reqwest read them, fed
//! from an injected environment so they are testable without writing the
//! process's.
//!
//! The rules are `hyper-util`'s [`Matcher`] (curl's `NO_PROXY` semantics:
//! comma-separated hosts, domain suffixes, CIDR ranges, `*`), with Go's
//! dialect on top: `*.example.com` is a domain suffix, and an entry with a
//! port is said to exempt nothing rather than ignored in silence. Loopback is
//! exempt unless `A2A_PROXY_LOOPBACK` is a yes (audit NEW-b-2, B-23).
//!
//! A variable that is empty or holds only blanks is unset: the next name is
//! read (`HTTPS_PROXY=" "` with `https_proxy` set uses `https_proxy`). Until
//! 0.16.0 the client crate's copy took a blank value as set, which shadowed
//! the lower-case name and named no proxy, while the server's skipped it.

use hyper_util::client::proxy::matcher::{Intercept, Matcher};

/// The first of `names` the environment sets to something other than blanks.
fn first(env: &dyn Fn(&str) -> Option<String>, names: &[&str]) -> String {
    names
        .iter()
        .find_map(|n| env(n).filter(|v| !v.trim().is_empty()))
        .unwrap_or_default()
}

/// `NO_PROXY` with each bracketed IPv6 entry unbracketed (`[::1]` as
/// `::1`, `[fd00::]/8` as `fd00::/8`). `hyper-util` matches an IPv6
/// destination only against the bare address, so `[::1]`, the form a URL
/// writes it in, otherwise exempted nothing.
fn unbracketed(no_proxy: &str) -> String {
    no_proxy
        .split(',')
        .map(|entry| {
            let entry = entry.trim();
            match entry.strip_prefix('[').and_then(|e| e.split_once(']')) {
                Some((address, rest)) => format!("{address}{rest}"),
                None => entry.to_owned(),
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// The destinations that never go through a proxy unless the environment asks
/// for it: this machine. A blanket `HTTP_PROXY` is the normal state of a
/// corporate laptop, and the SDK allows plaintext only to loopback, so a
/// loopback token endpoint's client secret, or a credentialed local agent's
/// bearer token, would otherwise be handed to the proxy in the clear
/// (audit NEW-b-2, B-23; Go's `net/http` exempts the same names).
const LOOPBACK: &str = "localhost,127.0.0.0/8,::1";

/// Whether `value` (of `A2A_PROXY_LOOPBACK`) turns the loopback exemption off.
fn truthy(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// `NO_PROXY` as `hyper-util` reads it, from the entries as Go's `net/http`
/// reads them, with loopback added unless `loopback_to_proxy`.
///
/// `*.example.com` is `.example.com` (the matcher takes the second form and
/// not the first, so the first exempted nothing), and an entry with a port,
/// `example.com:8080`, which the matcher cannot honour and would never match,
/// is said so once rather than ignored in silence.
fn no_proxy_rules(no_proxy: &str, loopback_to_proxy: bool) -> String {
    let loopback = if loopback_to_proxy { "" } else { LOOPBACK };
    let entries: Vec<String> = loopback
        .split(',')
        .chain(no_proxy.split(','))
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            entry
                .strip_prefix("*.")
                .map_or_else(|| entry.to_owned(), |rest| format!(".{rest}"))
        })
        .collect();
    let mut kept = Vec::with_capacity(entries.len());
    for entry in entries {
        if names_a_port(&entry) {
            trace_warn!(
                entry = %entry,
                "NO_PROXY: an entry with a port is ignored (hosts only); it exempts nothing"
            );
        } else {
            kept.push(entry);
        }
    }
    unbracketed(&kept.join(","))
}

/// Whether a `NO_PROXY` entry ends in `:port`: `host:8080` or `[::1]:8080`,
/// and not a bare IPv6 address, whose colons are part of it.
fn names_a_port(entry: &str) -> bool {
    entry
        .rsplit_once(':')
        .filter(|(host, _)| !host.contains(':') || host.ends_with(']'))
        .is_some_and(|(_, port)| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
}

/// The proxy rules `env` gives.
///
/// `env` is the process environment in production ([`matcher_from_env`]), a
/// table in a test, or a reader of the caller's own (the server reads the
/// environment as the OpenTelemetry specification asks).
pub fn matcher_from(env: &dyn Fn(&str) -> Option<String>) -> Matcher {
    // CGI: a request header can set `HTTP_PROXY` there (httpoxy), so, like
    // curl and hyper-util's own `from_env`, no proxy is used.
    if env("REQUEST_METHOD").is_some() {
        return Matcher::builder().build();
    }
    Matcher::builder()
        .all(first(env, &["ALL_PROXY", "all_proxy"]))
        .http(first(env, &["HTTP_PROXY", "http_proxy"]))
        .https(first(env, &["HTTPS_PROXY", "https_proxy"]))
        .no(no_proxy_rules(
            &first(env, &["NO_PROXY", "no_proxy"]),
            env("A2A_PROXY_LOOPBACK").is_some_and(|v| truthy(&v)),
        ))
        .build()
}

/// The rules the process environment gives.
#[must_use]
pub fn matcher_from_env() -> Matcher {
    matcher_from(&|name| std::env::var(name).ok())
}

/// The proxy that carries a request to `dst`, if one applies and is an
/// `http://` proxy, the only kind spoken here.
#[must_use]
pub fn intercept(rules: &Matcher, dst: &http::Uri) -> Option<Intercept> {
    rules.intercept(dst).filter(|i| {
        i.uri()
            .scheme_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("http"))
    })
}

/// The scheme of the proxy that applies to `dst` when it is of a kind not
/// supported (`https`, `socks5`), so the caller can say so; `None` when no
/// proxy applies or it is an `http://` one.
#[must_use]
pub fn unsupported(rules: &Matcher, dst: &http::Uri) -> Option<String> {
    let found = rules.intercept(dst)?;
    found
        .uri()
        .scheme_str()
        .is_none_or(|s| !s.eq_ignore_ascii_case("http"))
        .then(|| found.uri().scheme_str().unwrap_or("").to_owned())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod no_proxy_tests;
