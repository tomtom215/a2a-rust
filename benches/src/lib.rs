// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Shared helpers for the a2a-benchmarks criterion suite.
//!
//! This module provides reusable fixtures, a trivial [`executor::EchoExecutor`], and
//! server startup helpers so that every benchmark file stays focused on
//! measuring a single dimension of SDK performance.

#![forbid(unsafe_code)]

pub mod coordinator;
pub mod executor;
pub mod fault_transport;
pub mod fixtures;
pub mod server;
pub mod store;
