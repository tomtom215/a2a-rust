// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Consolidated integration tests for `a2a-protocol-extensions`.

mod extension_vectors;
mod metadata_numbers;
#[cfg(any(feature = "audit", feature = "audit-ring"))]
mod post_quantum_extensions;
mod uri_contracts;
