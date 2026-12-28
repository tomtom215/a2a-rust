// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Consolidated integration tests for `a2a-protocol-extensions`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

mod extension_vectors;
mod metadata_numbers;
#[cfg(any(feature = "audit", feature = "audit-ring"))]
mod post_quantum_extensions;
mod uri_contracts;
