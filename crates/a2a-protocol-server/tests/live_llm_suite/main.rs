// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Consolidated live-LLM tool-loop integration harnesses (all `#[ignore]`d;
//! require `A2A_LIVE_MODEL_URL`).

#![cfg(feature = "tool-loop")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

#[cfg(all(feature = "sqlite", feature = "audit", feature = "encryption"))]
#[path = "../support/live_model.rs"]
mod live_model;

mod terminal_truth_live;
#[cfg(all(feature = "sqlite", feature = "audit", feature = "encryption"))]
mod tool_loop_audit_live;
#[cfg(feature = "sqlite")]
mod tool_loop_journal_live;
#[cfg(all(feature = "sqlite", feature = "audit", feature = "encryption"))]
mod tool_loop_review_live;
mod tool_loop_strict_live;
