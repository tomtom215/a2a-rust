// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A2A v0.x wire-format compatibility translators (`v0.3.0` client + server,
//! thin `v0.2.x` and `v0.1.0` client shims, and dual-version Agent Cards).
//!
//! All domain logic in `a2a-rust` operates on canonical A2A v1.0 types. This
//! module translates between legacy A2A `0.x` wire representations and v1.0
//! domain types at transport boundaries:
//!
//! - [`v03`]: full A2A `v0.3.0` bidirectional translators for JSON-RPC 2.0,
//!   HTTP+JSON/REST (`/v1/...`), dual-version `AgentCard` serialization, and
//!   (when `proto` is enabled) `a2a.v1` protobuf / gRPC conversions.
//! - [`v02`]: thin A2A `v0.2.x` client translator.
//! - [`v01`]: thin A2A `v0.1.0` client translator (`tasks/send`,
//!   `tasks/sendSubscribe`, `Part.type`, `AgentCard.authentication`).

pub mod v01;
pub mod v02;
pub mod v03;

use std::fmt;

use crate::ProtocolVersion;
use crate::task::TaskState;

/// Error returned when a v0.x payload cannot be translated to or from canonical
/// A2A v1.0 types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompatError {
    /// Target protocol version involved in the failed translation.
    pub version: ProtocolVersion,
    /// Field or operation path where translation failed.
    pub field: &'static str,
    /// Human-readable description of why translation failed.
    pub reason: String,
}

impl CompatError {
    /// Creates a new translation error.
    #[must_use]
    pub fn new(version: ProtocolVersion, field: &'static str, reason: impl Into<String>) -> Self {
        Self {
            version,
            field,
            reason: reason.into(),
        }
    }

    /// Shorthand for a missing required field error.
    #[must_use]
    pub fn missing(version: ProtocolVersion, field: &'static str) -> Self {
        Self::new(version, field, "missing required field")
    }
}

impl fmt::Display for CompatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "A2A v{} compatibility error at {}: {}",
            self.version, self.field, self.reason
        )
    }
}

impl std::error::Error for CompatError {}

/// Convenience result alias for v0.x compatibility translation.
pub type CompatResult<T> = Result<T, CompatError>;

/// Whether a [`TaskState`] represents a final event (`final: true`) in A2A
/// v0.1–v0.3 streaming `TaskStatusUpdateEvent` frames.
///
/// Per A2A v0.3.0 §7.2, a status-update event sets `final: true` when the
/// interaction stream ends — i.e., terminal states (`Completed`, `Failed`,
/// `Canceled`, `Rejected`) and interrupted states (`InputRequired`,
/// `AuthRequired`).
#[must_use]
pub const fn is_v0_final_state(state: TaskState) -> bool {
    matches!(
        state,
        TaskState::Completed
            | TaskState::Failed
            | TaskState::Canceled
            | TaskState::Rejected
            | TaskState::InputRequired
            | TaskState::AuthRequired
    )
}
