// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Protobuf conversion, golden wire fixture, enum, and timestamp parity tests.

#![cfg(feature = "proto")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

mod generated_enums;
mod proptest_proto_convert;
mod proto_golden_fixtures;
mod timestamp_parity;
