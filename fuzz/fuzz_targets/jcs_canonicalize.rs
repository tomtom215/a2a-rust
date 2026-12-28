// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Fuzz target for RFC 8785 JSON Canonicalization Scheme (JCS) in
//! `a2a_protocol_types::signing`.
//!
//! Verifies that `canonicalize` and `canonicalize_card_json` never panic on
//! arbitrary JSON values (deeply nested structures, extreme floats, escaped
//! strings, non-BMP UTF-16 sorting keys) and that every successful output is
//! valid UTF-8, valid JSON, and strictly idempotent.
//!
//! Run with: `cargo +nightly fuzz run jcs_canonicalize`

#![no_main]

use a2a_protocol_types::signing::{canonicalize, canonicalize_card_json};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(data) else {
        return;
    };

    if let Ok(canon) = canonicalize(&value) {
        let utf8 = std::str::from_utf8(&canon).expect("JCS output must be valid UTF-8");
        let reparsed: serde_json::Value =
            serde_json::from_str(utf8).expect("JCS output must parse back as valid JSON");
        let again = canonicalize(&reparsed).expect("JCS canonicalization must be idempotent");
        assert_eq!(again, canon, "JCS output must be strictly idempotent");
    }

    if let Ok(card_canon) = canonicalize_card_json(&value) {
        let utf8 = std::str::from_utf8(&card_canon).expect("JCS card output must be valid UTF-8");
        let reparsed: serde_json::Value =
            serde_json::from_str(utf8).expect("JCS card output must parse back as valid JSON");
        let again = canonicalize_card_json(&reparsed)
            .expect("JCS card canonicalization must be idempotent");
        assert_eq!(
            again, card_canon,
            "JCS card output must be strictly idempotent"
        );
    }
});
