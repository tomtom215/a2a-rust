// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The refusal of a write whose turn claim was taken over.

use a2a_protocol_types::error::{A2aError, ErrorCode};
use a2a_protocol_types::task::TaskId;

/// The marker a [`ClaimLost`] error carries in its `data`.
pub const CLAIM_LOST_MARKER: &str = "turnClaimLost";

/// A turn's write was refused because its claim on the task was taken over:
/// another replica runs the task now. See the [module documentation](self).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ClaimLost {
    /// The task the refused write named.
    pub task_id: TaskId,
}

impl ClaimLost {
    /// The refusal of a write to `task_id`.
    #[must_use]
    pub const fn new(task_id: TaskId) -> Self {
        Self { task_id }
    }

    /// The error a store returns for it: `InternalError`, with the task in
    /// `data` under [`CLAIM_LOST_MARKER`].
    #[must_use]
    pub fn into_error(self) -> A2aError {
        A2aError::with_data(
            ErrorCode::InternalError,
            format!(
                "task {} is now run by another replica; this turn's write was refused",
                self.task_id
            ),
            serde_json::json!({ CLAIM_LOST_MARKER: { "taskId": self.task_id.0 } }),
        )
    }

    /// The refusal `err` reports, if it is one.
    #[must_use]
    pub fn from_error(err: &A2aError) -> Option<Self> {
        let body = err.data.as_ref()?.get(CLAIM_LOST_MARKER)?;
        Some(Self::new(TaskId::new(body.get("taskId")?.as_str()?)))
    }
}

impl From<ClaimLost> for A2aError {
    fn from(lost: ClaimLost) -> Self {
        lost.into_error()
    }
}
