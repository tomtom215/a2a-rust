// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Fuzz target for Envoy `X-Forwarded-Client-Cert` (XFCC) and AWS ALB
//! URL-encoded PEM client certificate header parsing.
//!
//! Run with: `cargo +nightly fuzz run xfcc_header`

#![no_main]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use a2a_protocol_server::auth::{AWS_ALB_CERT_HEADER, ENVOY_XFCC_HEADER, ForwardedClientCert};
use a2a_protocol_server::call_context::CallContext;
use a2a_protocol_server::rate_limit::TrustedProxy;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(s) = std::str::from_utf8(data) else {
        return;
    };
    let peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 443);
    let Some(proxy) = TrustedProxy::new(peer.ip(), 32) else {
        return;
    };
    let trusted = [proxy];

    let envoy_ctx = CallContext::new("fuzz")
        .with_peer_addr(peer)
        .with_http_header(ENVOY_XFCC_HEADER, s);
    let _ = ForwardedClientCert::envoy(trusted).certificate(&envoy_ctx);

    let alb_ctx = CallContext::new("fuzz")
        .with_peer_addr(peer)
        .with_http_header(AWS_ALB_CERT_HEADER, s);
    let _ = ForwardedClientCert::aws_alb(trusted).certificate(&alb_ctx);
});
