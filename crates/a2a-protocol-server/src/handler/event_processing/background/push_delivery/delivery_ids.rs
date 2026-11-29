// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Which outbox rows share a delivery id. A row's `A2A-Delivery-Id` is what a
//! webhook tells a retry from a new event by, so the same event recorded
//! twice must carry the same one. A task's ending can be recorded more than
//! once: by the turn that reserved it, and again by the reaper or a replica
//! that finds it unlogged after its owner stopped (X2-26, ENG-07's trace D10,
//! 2026-11-29). Its id is therefore derived from the ending itself; any other
//! event's row gets a new one.

use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::task::TaskId;

/// Whether `event` is a task's ending: a status update to a terminal state.
pub(super) const fn is_ending(event: &StreamResponse) -> bool {
    matches!(event, StreamResponse::StatusUpdate(update) if update.status.state.is_terminal())
}

/// The delivery id of `event`'s row for `config_id`, derived from all that
/// names the row (a status update by its status): the same ending recorded
/// twice gets the same id. A SHA-256 over whether there is a caller and the
/// fields, each prefixed with its length, as a version 8 UUID; a new id if the
/// event does not serialize.
pub(super) fn derived(
    tenant: &str,
    caller: Option<&str>,
    task_id: &TaskId,
    config_id: &str,
    event: &StreamResponse,
) -> String {
    use sha2::{Digest as _, Sha256};
    // A status update is named by its status (state, message, timestamp):
    // the reaper rebuilds an ending from the stored status, without the
    // event's metadata, and it is still that ending (ENG-07's trace, D10).
    let body = match event {
        StreamResponse::StatusUpdate(update) => serde_json::to_vec(&update.status),
        other => serde_json::to_vec(other),
    };
    let Ok(body) = body else {
        return uuid::Uuid::new_v4().to_string();
    };
    let mut hash = Sha256::new();
    hash.update([u8::from(caller.is_some())]);
    for field in [
        tenant.as_bytes(),
        caller.unwrap_or_default().as_bytes(),
        task_id.as_ref().as_bytes(),
        config_id.as_bytes(),
        &body,
    ] {
        hash.update((field.len() as u64).to_be_bytes());
        hash.update(field);
    }
    let digest = hash.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    uuid::Builder::from_custom_bytes(bytes)
        .into_uuid()
        .to_string()
}
