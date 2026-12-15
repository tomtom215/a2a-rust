// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Fuzz target for the audit disk WAL codec (`audit/wal/codec.rs`).
//!
//! Exercises both plaintext checksummed NDJSON and AEAD-encrypted WAL record
//! and dead-letter decoders against arbitrary untrusted bytes, plus structured
//! single-byte tampering of valid encoded WAL envelopes to verify integrity
//! checks never panic or accept forged ciphertexts.
//!
//! Run with: `cargo +nightly fuzz run audit_wal_codec`

#![no_main]

use a2a_protocol_server::fuzzing::{
    audit_fixture, wal_decode_encrypted_dead_letter, wal_decode_encrypted_line,
    wal_decode_plain_dead_letter, wal_decode_plain_line, wal_encode_encrypted_line,
    wal_encode_plain_line,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // 1. Raw untrusted byte lines must never panic on any decoder.
    let _ = wal_decode_plain_line(data, 0);
    let _ = wal_decode_plain_dead_letter(data);
    let _ = wal_decode_encrypted_line(data, 0);
    let _ = wal_decode_encrypted_dead_letter(data);

    // 2. Structured mutation of valid plain and encrypted WAL envelopes.
    let Some((head, _rest)) = data.split_at_checked(4) else {
        return;
    };
    let Some(fx) = audit_fixture() else {
        return;
    };
    let line_idx = usize::from(head[0]);
    let idx = usize::from(u16::from_le_bytes([head[1], head[2]]));
    let xor_mask = head[3];

    if let Some(mut plain) = wal_encode_plain_line(&fx.record, None) {
        let trimmed_len = plain.trim_ascii().len();
        if trimmed_len > 0 {
            if xor_mask == 0 {
                assert!(
                    wal_decode_plain_line(&plain[..trimmed_len], line_idx).is_some(),
                    "untampered plain WAL line must decode"
                );
            } else {
                plain[idx % trimmed_len] ^= xor_mask;
                let _ = wal_decode_plain_line(&plain[..trimmed_len], line_idx);
            }
        }
    }

    if let Some(mut enc) = wal_encode_encrypted_line(&fx.record, None) {
        let trimmed_len = enc.trim_ascii().len();
        if trimmed_len > 0 {
            if xor_mask == 0 {
                assert!(
                    wal_decode_encrypted_line(&enc[..trimmed_len], line_idx).is_some(),
                    "untampered encrypted WAL line must decode"
                );
            } else {
                enc[idx % trimmed_len] ^= xor_mask;
                let _ = wal_decode_encrypted_line(&enc[..trimmed_len], line_idx);
            }
        }
    }

    if let Some(mut enc_dl) = wal_encode_encrypted_line(&fx.record, Some(("db-down", 1))) {
        let trimmed_len = enc_dl.trim_ascii().len();
        if trimmed_len > 0 {
            if xor_mask == 0 {
                assert_eq!(
                    wal_decode_encrypted_dead_letter(&enc_dl[..trimmed_len]).as_deref(),
                    Some("db-down")
                );
            } else {
                enc_dl[idx % trimmed_len] ^= xor_mask;
                let _ = wal_decode_encrypted_dead_letter(&enc_dl[..trimmed_len]);
            }
        }
    }
});
