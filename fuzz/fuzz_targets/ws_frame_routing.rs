// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Fuzz target for WebSocket frame routing (`route_frame` on the client and
//! `best_effort_request_id` on the server).
//!
//! Verifies neither parser panics on arbitrary frames, client ID extraction
//! matches single-pass frame routing, and server `best_effort_request_id`
//! enforces its 64 KiB parse ceiling.
//!
//! Run with: `cargo +nightly fuzz run ws_frame_routing`

#![no_main]

use a2a_protocol_client::fuzzing::{websocket_frame_id, websocket_route_frame};
use a2a_protocol_server::fuzzing::websocket_best_effort_request_id;
use libfuzzer_sys::fuzz_target;

const MAX_BEST_EFFORT_ID_BYTES: usize = 64 * 1024;

fn exercise(text: &str) {
    let (routed_id, sentinel, terminal) = websocket_route_frame(text);
    assert_eq!(
        websocket_frame_id(text),
        routed_id,
        "extract_jsonrpc_id must agree with single-pass route_frame"
    );
    if sentinel {
        assert!(
            terminal,
            "stream_complete sentinel must always be marked terminal"
        );
    }

    let best_effort = websocket_best_effort_request_id(text);
    if text.len() > MAX_BEST_EFFORT_ID_BYTES {
        assert!(
            best_effort.is_none(),
            "best_effort_request_id must refuse frames above 64 KiB"
        );
    }
}

fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data) {
        exercise(text);
    } else {
        let lossy = String::from_utf8_lossy(data);
        exercise(&lossy);
    }
});
