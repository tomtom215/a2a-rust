// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Kill-switch conformance harness grading [`HaltStore`](a2a_protocol_server::store::HaltStore)
//! implementations and cross-replica halt propagation.

pub mod halt;

pub use a2a_protocol_server::conformance::{CheckResult, Outcome, Report};
pub use halt::{check_handlers, check_store};
