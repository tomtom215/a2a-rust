// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Which destinations go through which proxy, with the environment injected:
//! the contract the client's and the server's outbound clients both rely on.
//! Until 0.16.0 each crate tested its own copy (`a2a-protocol-client`'s
//! `proxy_tests.rs`, `a2a-protocol-server`'s `net/proxy/tests.rs`).

use std::collections::HashMap;

use super::*;

/// The environment `pairs` describe, values as given (blanks included).
pub(super) fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    move |k| map.get(k).cloned()
}

fn uri(s: &str) -> http::Uri {
    s.parse().expect("a URI")
}

/// The proxy URI `pairs` choose for `dst`, as text.
pub(super) fn via(pairs: &[(&str, &str)], dst: &str) -> Option<String> {
    let rules = matcher_from(&env(pairs));
    intercept(&rules, &uri(dst)).map(|i| i.uri().to_string())
}

#[test]
fn nothing_is_proxied_when_nothing_is_set() {
    assert_eq!(via(&[], "http://collector:4318"), None);
    assert_eq!(via(&[], "https://collector:4318"), None);
}

#[test]
fn https_proxy_applies_to_https_and_no_proxy_exempts() {
    let rules = matcher_from(&env(&[
        ("HTTPS_PROXY", "http://proxy:3128"),
        ("no_proxy", "internal.example,10.0.0.0/8,[::1]"),
    ]));
    let p = intercept(&rules, &uri("https://agent.example.com/")).expect("proxied");
    assert_eq!(p.uri().host(), Some("proxy"));
    assert!(intercept(&rules, &uri("https://a.internal.example/")).is_none());
    assert!(intercept(&rules, &uri("https://10.1.2.3/")).is_none());
    assert!(intercept(&rules, &uri("https://[::1]:8443/")).is_none());
    assert!(
        intercept(&rules, &uri("http://agent.example.com/")).is_none(),
        "HTTP_PROXY unset"
    );
}

#[test]
fn the_scheme_of_the_destination_picks_the_variable() {
    let e = [
        ("HTTP_PROXY", "http://plain.proxy:3128"),
        ("HTTPS_PROXY", "http://secure.proxy:3129"),
    ];
    assert_eq!(
        via(&e, "http://collector:4318").as_deref(),
        Some("http://plain.proxy:3128/")
    );
    assert_eq!(
        via(&e, "https://collector:4318").as_deref(),
        Some("http://secure.proxy:3129/")
    );
}

#[test]
fn all_proxy_covers_both_and_the_specific_variable_wins() {
    let e = [
        ("ALL_PROXY", "http://all.proxy:1"),
        ("HTTPS_PROXY", "http://secure.proxy:2"),
    ];
    assert_eq!(
        via(&e, "http://c:1").as_deref(),
        Some("http://all.proxy:1/")
    );
    assert_eq!(
        via(&e, "https://c:1").as_deref(),
        Some("http://secure.proxy:2/")
    );
}

#[test]
fn lowercase_variables_are_read_and_uppercase_wins_when_both_are_set() {
    assert_eq!(
        via(&[("https_proxy", "http://lower:1")], "https://c:1").as_deref(),
        Some("http://lower:1/")
    );
    assert_eq!(
        via(
            &[
                ("HTTPS_PROXY", "http://upper:1"),
                ("https_proxy", "http://lower:1")
            ],
            "https://c:1"
        )
        .as_deref(),
        Some("http://upper:1/")
    );
}

#[test]
fn lower_case_names_are_read_and_empty_values_ignored() {
    let rules = matcher_from(&env(&[("HTTP_PROXY", ""), ("http_proxy", "http://p:8080")]));
    assert!(intercept(&rules, &uri("http://agent/")).is_some());
}

/// A value of blanks is unset, as an empty one is: the lower-case name is read
/// next, for the proxy variables and for `NO_PROXY` alike, and a blank alone
/// names no proxy. Until 0.16.0 the client's copy of these rules took `" "` as
/// set, so it shadowed `https_proxy` and the call went direct, where the
/// server's went through the proxy.
#[test]
fn a_blank_variable_is_unset_and_the_next_name_is_read() {
    for blank in [" ", "\t", " \n "] {
        assert_eq!(
            via(
                &[("HTTPS_PROXY", blank), ("https_proxy", "http://lower:1")],
                "https://c:1"
            )
            .as_deref(),
            Some("http://lower:1/"),
            "HTTPS_PROXY={blank:?}"
        );
        assert_eq!(
            via(
                &[("ALL_PROXY", blank), ("all_proxy", "http://all:2")],
                "http://c:1"
            )
            .as_deref(),
            Some("http://all:2/"),
            "ALL_PROXY={blank:?}"
        );
        assert_eq!(
            via(&[("HTTP_PROXY", blank)], "http://c:1"),
            None,
            "HTTP_PROXY={blank:?} alone names no proxy"
        );
        let exempt = [
            ("HTTP_PROXY", "http://p:3128"),
            ("NO_PROXY", blank),
            ("no_proxy", "c.example"),
        ];
        assert_eq!(
            via(&exempt, "http://c.example/"),
            None,
            "NO_PROXY={blank:?}"
        );
    }
}

#[test]
fn cgi_ignores_proxy_variables() {
    let rules = matcher_from(&env(&[
        ("REQUEST_METHOD", "GET"),
        ("HTTP_PROXY", "http://attacker:80"),
    ]));
    assert!(intercept(&rules, &uri("http://agent/")).is_none());
}

#[test]
fn no_proxy_exempts_hosts_suffixes_and_ranges() {
    let e = [
        ("HTTP_PROXY", "http://proxy:3128"),
        ("NO_PROXY", "localhost, .internal.example,10.0.0.0/8"),
    ];
    for exempt in [
        "http://localhost:4318",
        "http://collector.internal.example:4318",
        "http://10.1.2.3:4318",
    ] {
        assert_eq!(via(&e, exempt), None, "{exempt}");
    }
    for proxied in ["http://collector.example:4318", "http://11.1.2.3:4318"] {
        assert!(via(&e, proxied).is_some(), "{proxied}");
    }
}

#[test]
fn star_in_no_proxy_exempts_everything() {
    let e = [("HTTP_PROXY", "http://proxy:3128"), ("no_proxy", "*")];
    assert_eq!(via(&e, "http://c:1"), None);
}

/// IPv6 destinations, matched here rather than on the wire.
#[test]
fn no_proxy_exempts_ipv6_addresses_bare_bracketed_or_as_ranges() {
    let proxied = |no: &str, dst: &str| {
        via(
            &[("HTTP_PROXY", "http://proxy:3128"), ("NO_PROXY", no)],
            dst,
        )
        .is_some()
    };
    for (no, dst) in [
        ("::1", "http://[::1]:4318"),
        ("[::1]", "http://[::1]:4318"),
        ("localhost, [::1]", "http://[::1]:4318"),
        ("::1/128", "http://[::1]:4318"),
        ("fd00::/8", "http://[fd00::5]:4318"),
        ("[fd00::]/8", "http://[fd00::5]:4318"),
    ] {
        assert!(!proxied(no, dst), "NO_PROXY={no:?} must exempt {dst}");
    }
    // Loopback is exempt whatever `NO_PROXY` says (audit NEW-b-2); other
    // addresses are proxied unless an entry covers them.
    assert!(!proxied("other", "http://[::1]:4318"));
    assert!(proxied("other", "http://[2001:db8::1]:4318"));
    assert!(proxied("fd00::/8", "http://[fe80::1]:4318"));
}

#[test]
fn only_http_proxies_are_used_and_the_others_are_named() {
    for (proxy, scheme) in [("socks5://p:1080", "socks5"), ("https://p:443", "https")] {
        let rules = matcher_from(&env(&[("ALL_PROXY", proxy)]));
        for dst in [uri("http://c:4318"), uri("https://agent/")] {
            assert!(intercept(&rules, &dst).is_none(), "{proxy} {dst}");
            assert_eq!(unsupported(&rules, &dst).as_deref(), Some(scheme));
        }
    }
    let rules = matcher_from(&env(&[("ALL_PROXY", "http://p:1")]));
    assert_eq!(unsupported(&rules, &uri("http://c:4318")), None);
    let none = matcher_from(&env(&[]));
    assert_eq!(unsupported(&none, &uri("http://c:4318")), None);
}

#[test]
fn userinfo_in_the_proxy_url_becomes_basic_proxy_authorization() {
    let rules = matcher_from(&env(&[("ALL_PROXY", "http://user:p%40ss@p:3128")]));
    let found = intercept(&rules, &uri("http://c:1")).expect("proxied");
    assert_eq!(found.uri().to_string(), "http://p:3128/");
    // base64("user:p@ss"): the password was percent-decoded first.
    assert_eq!(
        found.basic_auth().expect("auth").to_str().expect("ascii"),
        "Basic dXNlcjpwQHNz"
    );
}
