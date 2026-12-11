// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Fuzz target for mDNS discovery TXT/record parsing and card URL assembly.
//!
//! Run with: `cargo +nightly fuzz run mdns_record`

#![no_main]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use a2a_protocol_discovery::{DiscoveredAgent, Scheme};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&flags, rest)) = data.split_first() else {
        return;
    };
    let port = if rest.len() >= 2 {
        u16::from_be_bytes([rest[0], rest[1]])
    } else {
        8080
    };
    let mut tail = rest.get(2..).unwrap_or(&[]);

    let mut addresses = Vec::new();
    if flags & 1 != 0 {
        addresses.push(IpAddr::V4(Ipv4Addr::LOCALHOST));
    }
    if flags & 2 != 0
        && let Some((ip_bytes, remaining)) = tail.split_at_checked(4)
    {
        addresses.push(IpAddr::V4(Ipv4Addr::new(
            ip_bytes[0],
            ip_bytes[1],
            ip_bytes[2],
            ip_bytes[3],
        )));
        tail = remaining;
    }
    if flags & 4 != 0
        && let Some((ip_bytes, remaining)) = tail.split_at_checked(16)
    {
        let mut octets = [0u8; 16];
        octets.copy_from_slice(ip_bytes);
        addresses.push(IpAddr::V6(Ipv6Addr::from(octets)));
        tail = remaining;
    }

    let Ok(text) = std::str::from_utf8(tail) else {
        return;
    };
    let (scheme_str, card_path) = match text.split_once('\n') {
        Some((a, b)) => (a, b),
        None => (text, "/.well-known/agent-card.json"),
    };
    let scheme = Scheme::parse(scheme_str).unwrap_or(Scheme::Http);

    let agent = DiscoveredAgent {
        instance: "fuzz".to_owned(),
        fullname: "fuzz._a2a._tcp.local.".to_owned(),
        host: "fuzz.local.".to_owned(),
        addresses,
        port,
        card_path: card_path.to_owned(),
        scheme,
    };
    let _ = agent.card_urls();
});
