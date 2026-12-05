// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What the server adds to the shared proxy rules: the setting the OTLP
//! builder takes. The rules themselves (variables, `NO_PROXY`, loopback, the
//! kinds of proxy spoken) and the connector are tested once, in
//! `a2a-protocol-net`; the wire behaviour through this crate's clients in
//! `tests/telemetry_export/proxy.rs` and `tests/outbound_proxy_and_roots.rs`.

use std::collections::HashMap;

use super::*;

fn env(pairs: &[(&str, &str)]) -> Box<Env> {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    Box::new(move |k| map.get(k).cloned().filter(|v| !v.trim().is_empty()))
}

fn uri(s: &str) -> http::Uri {
    s.parse().expect("a URI")
}

/// The proxy URI `setting` and `pairs` choose for `dst`, as text.
fn via(pairs: &[(&str, &str)], setting: &ProxySetting, dst: &str) -> Option<String> {
    let rules = matcher(&*env(pairs), setting);
    intercept(&rules, &uri(dst)).map(|i| i.uri().to_string())
}

#[test]
fn off_ignores_the_environment_and_a_url_in_code_ignores_it_entirely() {
    let e = [
        ("HTTP_PROXY", "http://env.proxy:1"),
        ("NO_PROXY", "exempt.example"),
    ];
    assert_eq!(
        via(&e, &ProxySetting::Environment, "http://c:1").as_deref(),
        Some("http://env.proxy:1/"),
        "the environment setting reads the variables"
    );
    assert_eq!(
        via(&e, &ProxySetting::Environment, "http://exempt.example:1"),
        None
    );
    assert_eq!(via(&e, &ProxySetting::Off, "http://c:1"), None);
    let code = ProxySetting::Url("http://code.proxy:9".to_owned());
    assert_eq!(
        via(&e, &code, "https://c:1").as_deref(),
        Some("http://code.proxy:9/")
    );
    // `NO_PROXY` belongs to the proxies the environment names, not to one
    // chosen in code.
    assert_eq!(
        via(&e, &code, "http://exempt.example:1").as_deref(),
        Some("http://code.proxy:9/")
    );
}

/// An explicit proxy chosen in code is the caller's; the environment's
/// loopback rule and `NO_PROXY` do not apply to it.
#[test]
fn a_proxy_chosen_in_code_still_carries_loopback() {
    let rules = matcher(&*env(&[]), &ProxySetting::Url("http://proxy:1".into()));
    assert!(intercept(&rules, &"http://127.0.0.1:4318/".parse().unwrap()).is_some());
}

#[test]
fn a_cgi_process_uses_no_proxy_whatever_the_variables_say() {
    let e = [
        ("REQUEST_METHOD", "GET"),
        ("HTTP_PROXY", "http://attacker.example:1"),
    ];
    assert_eq!(via(&e, &ProxySetting::Environment, "http://c:1"), None);
    assert_eq!(
        via(
            &e,
            &ProxySetting::Url("http://p:1".to_owned()),
            "http://c:1"
        ),
        None
    );
}
