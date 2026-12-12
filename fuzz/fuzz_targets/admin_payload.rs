// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Fuzz target for `AdminControlPlane` JSON control-plane request payloads.
//!
//! Run with: `cargo +nightly fuzz run admin_payload`

#![no_main]

use a2a_protocol_extensions::admin::{
    AdminHaltScope, CreateHaltRequest, ListHaltsResponse, ListLeasesRequest, ListLeasesResponse,
    ResumeHaltRequest,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = serde_json::from_slice::<CreateHaltRequest>(data);
    let _ = serde_json::from_slice::<ResumeHaltRequest>(data);
    let _ = serde_json::from_slice::<ListLeasesRequest>(data);
    let _ = serde_json::from_slice::<ListHaltsResponse>(data);
    let _ = serde_json::from_slice::<ListLeasesResponse>(data);
    let _ = serde_json::from_slice::<AdminHaltScope>(data);
});
