// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Consolidated soak, sustained-load, swarm-scale, and readiness-bar harnesses
//! (all `#[ignore]`d; run explicitly with `--ignored`).

mod readiness_bar;
mod soak;
#[cfg(feature = "postgres")]
mod soak_multi_replica;
mod sustained_load_tests;
mod swarm_scale;
