// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Fuzz target for JSON-RPC 2.0 batch request and response arrays.
//!
//! Run with: `cargo +nightly fuzz run jsonrpc_batch`

#![no_main]

use a2a_protocol_types::jsonrpc::{JsonRpcErrorResponse, JsonRpcRequest, JsonRpcResponse};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = serde_json::from_slice::<Vec<JsonRpcRequest>>(data);
    let _ = serde_json::from_slice::<Vec<JsonRpcResponse<serde_json::Value>>>(data);
    let _ = serde_json::from_slice::<Vec<JsonRpcErrorResponse>>(data);

    // Mirror the JSON-RPC dispatcher's mixed batch array decoding path where
    // some elements are valid requests and others are malformed objects/scalars.
    if let Ok(serde_json::Value::Array(items)) = serde_json::from_slice::<serde_json::Value>(data) {
        for item in items.into_iter().take(128) {
            let _ = serde_json::from_value::<JsonRpcRequest>(item);
        }
    }
});
