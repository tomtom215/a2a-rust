// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Storing a task's ending, and telling its webhooks and its log that it
//! ended, from a path with no background processor to do it: the claim
//! reaper, and a `CancelTask` of a task no turn is running (COR-02, register
//! E-F25 and X-11).

use a2a_protocol_types::error::{A2aError, A2aResult};
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::task::{Task, TaskId, TaskStatus};

use crate::handler::PushLanes;
use crate::handler::limits::HandlerLimits;
use crate::metrics::Metrics;
use crate::push::{PushConfigStore, PushSender};
use crate::store::{TaskStore, TerminalStateConflict};

/// Where an ending is announced.
#[derive(Clone, Copy)]
pub struct EndingSinks<'a> {
    pub task_store: &'a dyn TaskStore,
    pub push_config_store: &'a dyn PushConfigStore,
    pub push_sender: Option<&'a dyn PushSender>,
    pub push_lanes: &'a PushLanes,
    pub limits: &'a HandlerLimits,
    pub metrics: &'a dyn Metrics,
}

/// What a write of a task's terminal status did, as far as its writer can
/// tell (FUP-02).
#[derive(Debug)]
pub enum Written {
    /// The status is stored: the write said so, or it returned an error and
    /// the stored status carries this write's message.
    Stored,
    /// It is not stored, and the task has not ended (or is gone): nothing
    /// is owed to the task by this write.
    NotStored(A2aError),
    /// It cannot be told: the task was ended by another writer, which may
    /// not have told its ending, or could not be read back. Whatever records
    /// that the ending may be owed (a claim) is kept.
    Unsettled(A2aError),
}

/// Decides what `write`, the outcome of storing `ours` (a task whose new
/// status is terminal), did. An error is not proof the write did not land:
/// a reply lost after the commit is an error too. So the status is read
/// back, and this write's is known by its message id, which is new to each
/// ending these paths write.
///
/// The one decision `CancelTask`, `Reaper::fail` and the parked pass make
/// after writing an ending. Until FUP-02 only `CancelTask` read back (R-008);
/// the reaper's two paths released their claim on any error, and a write
/// that had landed left a finished task whose ending no later look found.
pub async fn ending_written(store: &dyn TaskStore, ours: &Task, write: A2aResult<()>) -> Written {
    let Err(error) = write else {
        return Written::Stored;
    };
    if TerminalStateConflict::from_error(&error).is_some() {
        return Written::Unsettled(error);
    }
    let id = |status: &TaskStatus| status.message.as_ref().map(|m| m.id.clone());
    match store.get(&ours.id).await {
        Ok(Some(stored))
            if id(&stored.status).is_some() && id(&stored.status) == id(&ours.status) =>
        {
            Written::Stored
        }
        Ok(Some(stored)) if stored.status.state.is_terminal() => Written::Unsettled(error),
        Ok(_) => Written::NotStored(error),
        Err(_) => Written::Unsettled(error),
    }
}

/// Records `event`, a stored task's ending, in the outbox, appends it to the
/// task's log, and delivers it to the webhooks when there is no outbox.
///
/// Recorded in the outbox before it is logged, when there is one: a stop in
/// between leaves the log without the ending, which the reaper finishes,
/// rather than a log that has it and webhooks that were never told. So a
/// recording that is not durable (the configs unread, the outbox refusing) is
/// not followed by the log's append (adversarial review N06). Whether the
/// ending is now durably told.
pub async fn announce_ending(sinks: EndingSinks<'_>, id: &TaskId, event: &StreamResponse) -> bool {
    let recorded = sinks.push_lanes.record_now(id, event).await;
    if recorded.is_some_and(|r| !r.is_durable()) {
        return false;
    }
    if !super::append_ending(
        sinks.task_store,
        id,
        event,
        sinks.metrics,
        sinks.limits.store_write_retry,
    )
    .await
    {
        return false;
    }
    if recorded.is_none() {
        if sinks.push_lanes.delivers() {
            // Queued in the task's lane, behind what it still holds of the
            // task's last turn, as every other delivery of the task is.
            // Until 2026-11-29 it was delivered here, outside the lane, and
            // could overtake them; the caller also waited for the webhook
            // (ENG07-D6).
            sinks.push_lanes.push(id, event);
        } else {
            super::deliver_push_bg(
                id,
                event,
                sinks.push_config_store,
                sinks.push_sender,
                sinks.limits,
                sinks.metrics,
            )
            .await;
        }
    }
    true
}

#[cfg(test)]
#[path = "ending_tests.rs"]
mod tests;
