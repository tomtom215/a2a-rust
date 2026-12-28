// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The client's own use of the proxy rules: a WebSocket URL is matched as its
//! HTTP equivalent. The rules and the connector themselves are tested once,
//! in `a2a-protocol-net` (`proxy/tests.rs`, `proxy/no_proxy_tests.rs`,
//! `connector/tests.rs`, `connector/wire_tests.rs`).

#![cfg(feature = "websocket")]

use super::*;

fn env(vars: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
    move |name| {
        vars.iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| (*v).to_owned())
    }
}

fn uri(s: &str) -> http::Uri {
    s.parse().unwrap()
}

#[test]
fn a_websocket_url_is_matched_as_its_http_equivalent() {
    assert_eq!(
        http_equivalent(&uri("ws://a.example:81/x")),
        uri("http://a.example:81/x")
    );
    assert_eq!(
        http_equivalent(&uri("wss://a.example/")),
        uri("https://a.example/")
    );
    assert_eq!(
        http_equivalent(&uri("https://a.example/")),
        uri("https://a.example/")
    );
    let rules = matcher_from(&env(&[
        ("HTTPS_PROXY", "http://p:3128"),
        ("NO_PROXY", "b.example"),
    ]));
    assert!(intercept(&rules, &http_equivalent(&uri("wss://a.example/"))).is_some());
    assert!(intercept(&rules, &http_equivalent(&uri("wss://b.example/"))).is_none());
    assert!(
        intercept(&rules, &http_equivalent(&uri("ws://a.example/"))).is_none(),
        "only HTTPS_PROXY set: a plaintext ws:// goes direct"
    );
    // Uppercase and mixed-case WebSocket schemes must map identically.
    assert_eq!(
        http_equivalent(&uri("WS://a.example:81/x")),
        uri("http://a.example:81/x")
    );
    assert_eq!(
        http_equivalent(&uri("WSS://a.example/")),
        uri("https://a.example/")
    );
    assert!(intercept(&rules, &http_equivalent(&uri("WSS://a.example/"))).is_some());
}
