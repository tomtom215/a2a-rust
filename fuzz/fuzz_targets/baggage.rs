// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Fuzz target for W3C Baggage header parsing and re-encoding.
//!
//! Run with: `cargo +nightly fuzz run baggage`

#![no_main]

use a2a_protocol_types::trace_context::baggage::{
    BaggagePolicy, MAX_BYTES, MAX_MEMBERS, encode, parse,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(s) = std::str::from_utf8(data) else {
        return;
    };

    let members = parse(s, &BaggagePolicy::All);
    assert!(members.len() <= MAX_MEMBERS);

    let pairs = members
        .iter()
        .map(|m| (m.key.as_str(), m.value.as_str(), m.properties.as_deref()));
    if let Some(encoded) = encode(pairs, &BaggagePolicy::All) {
        assert!(encoded.len() <= MAX_BYTES);
        let reparsed = parse(&encoded, &BaggagePolicy::All);
        assert!(reparsed.len() <= MAX_MEMBERS);
    }

    let _ = parse(s, &BaggagePolicy::Off);
    let _ = parse(s, &BaggagePolicy::keys(["tenant", "user.id"]));
});
