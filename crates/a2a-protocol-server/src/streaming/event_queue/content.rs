// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Refusing an executor's event that lacks a field a2a.proto marks REQUIRED,
//! or holds what the gRPC binding cannot carry.
//!
//! A client's message is checked when it arrives; what the executor writes
//! was not. A message with no id or role, an artifact with no id, or a task
//! in `TASK_STATE_UNSPECIFIED` was stored and served, and over gRPC the last
//! reads as a task with no state. Checked here, on the one writer every event
//! passes through before it is persisted or broadcast, as the artifact-parts
//! check beside it already was.

use a2a_protocol_types::artifact::Artifact;
use a2a_protocol_types::error::{A2aError, A2aResult};
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::message::{Message, Part, PartContent};
use a2a_protocol_types::task::TaskStatus;

use crate::portable::inexact_number;

/// Refuses `event` when a REQUIRED field is unset: a message's `message_id`,
/// `role` or `parts`, an artifact's `artifact_id` or `parts` (an appended
/// chunk's included), or a status's `state`, in the event itself or in a
/// task snapshot's status, artifacts and history; or when a message or
/// artifact carries malformed provenance.
///
/// REQUIRED fields are validated by
/// [`a2a_protocol_types::required::check_event`], shared with the client
/// crate so both sides enforce the same rules.
///
/// # Errors
///
/// `InvalidParams` naming the field.
pub(super) fn check_required_fields(event: &StreamResponse) -> A2aResult<()> {
    a2a_protocol_types::required::check_event(event)?;
    match event {
        StreamResponse::Message(message) => check_provenance(message),
        StreamResponse::StatusUpdate(update) => update
            .status
            .message
            .as_ref()
            .map_or(Ok(()), check_provenance),
        StreamResponse::ArtifactUpdate(update) => check_provenance(&update.artifact),
        StreamResponse::MessageUpdate(update) => check_provenance(&update.message),
        StreamResponse::Task(task) => {
            if let Some(message) = &task.status.message {
                check_provenance(message)?;
            }
            for artifact in task.artifacts.iter().flatten() {
                check_provenance(artifact)?;
            }
            for message in task.history.iter().flatten() {
                check_provenance(message)?;
            }
            for entry in task.timeline.iter().flatten() {
                match entry.entry.as_ref() {
                    Some(a2a_protocol_types::task::TimelineEntryContent::Message(message)) => {
                        check_provenance(message)?;
                    }
                    Some(a2a_protocol_types::task::TimelineEntryContent::Status(status)) => {
                        if let Some(message) = &status.message {
                            check_provenance(message)?;
                        }
                    }
                    None | Some(_) => {}
                }
            }
            Ok(())
        }
        // `StreamResponse` is `#[non_exhaustive]`; an event this check does
        // not know has no field it can name.
        _ => Ok(()),
    }
}

/// Refuses content whose provenance key (`a2a-rust.com/provenance`) holds
/// something that is not provenance: a server that signs what it serves could
/// sign it on no read, so the task would be unreadable.
fn check_provenance<C: a2a_protocol_extensions::provenance::Content>(content: &C) -> A2aResult<()> {
    a2a_protocol_extensions::provenance::provenance_of(content).map(drop)
}

/// Refuses `event` when it holds what the gRPC binding cannot carry (spec §4:
/// every binding MUST represent the same thing): an integer beyond ±2^53, or a
/// `metadata` that is not a JSON object. (`PartContent::Raw(Bytes)` enforces
/// valid binary bytes and canonical padded base64 JSON serialization at the
/// type boundary.) A client's message is held to the same rules when it
/// arrives.
///
/// # Errors
///
/// `InvalidParams` naming the field.
pub(super) fn make_portable(event: &mut StreamResponse) -> A2aResult<()> {
    match event {
        StreamResponse::Message(message) => portable_message(message, "message"),
        StreamResponse::StatusUpdate(update) => {
            portable_metadata(update.metadata.as_ref(), "metadata")?;
            portable_status(&mut update.status)
        }
        StreamResponse::ArtifactUpdate(update) => {
            portable_metadata(update.metadata.as_ref(), "metadata")?;
            portable_artifact(&mut update.artifact, "artifact")
        }
        StreamResponse::MessageUpdate(update) => {
            portable_metadata(update.metadata.as_ref(), "metadata")?;
            portable_message(&mut update.message, "message")
        }
        StreamResponse::Task(task) => {
            portable_metadata(task.metadata.as_ref(), "metadata")?;
            portable_status(&mut task.status)?;
            for (i, artifact) in task.artifacts.iter_mut().flatten().enumerate() {
                portable_artifact(artifact, &format!("artifacts[{i}]"))?;
            }
            for (i, message) in task.history.iter_mut().flatten().enumerate() {
                portable_message(message, &format!("history[{i}]"))?;
            }
            for (i, entry) in task.timeline.iter_mut().flatten().enumerate() {
                match entry.entry.as_mut() {
                    Some(a2a_protocol_types::task::TimelineEntryContent::Message(message)) => {
                        portable_message(message, &format!("timeline[{i}].message"))?;
                    }
                    Some(a2a_protocol_types::task::TimelineEntryContent::Status(status)) => {
                        portable_status(status)?;
                    }
                    None | Some(_) => {}
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn portable_status(status: &mut TaskStatus) -> A2aResult<()> {
    status.message.as_mut().map_or(Ok(()), |message| {
        portable_message(message, "status.message")
    })
}

fn portable_message(message: &mut Message, at: &str) -> A2aResult<()> {
    portable_metadata(message.metadata.as_ref(), &format!("{at}.metadata"))?;
    // gRPC cannot tell an empty string or list from an absent one, and its
    // conversion reads both as absent. Unset here, every binding serves the
    // same content, and a signature made over it verifies on each (ADR 0027).
    if message.task_id.as_ref().is_some_and(|id| id.0.is_empty()) {
        message.task_id = None;
    }
    if message
        .context_id
        .as_ref()
        .is_some_and(|id| id.0.is_empty())
    {
        message.context_id = None;
    }
    unset_if_empty_list(&mut message.reference_task_ids);
    unset_if_empty_list(&mut message.extensions);
    portable_parts(&mut message.parts, at)
}

fn portable_artifact(artifact: &mut Artifact, at: &str) -> A2aResult<()> {
    portable_metadata(artifact.metadata.as_ref(), &format!("{at}.metadata"))?;
    unset_if_empty(&mut artifact.name);
    unset_if_empty(&mut artifact.description);
    unset_if_empty_list(&mut artifact.extensions);
    if let Some(ts) = artifact.updated_at.as_deref()
        && let Some(canonical) = a2a_protocol_types::canonicalize_proto_rfc3339(ts)
        && canonical != ts
    {
        artifact.updated_at = Some(canonical);
    }
    portable_parts(&mut artifact.parts, at)
}

fn unset_if_empty(field: &mut Option<String>) {
    if field.as_deref() == Some("") {
        *field = None;
    }
}

fn unset_if_empty_list<T>(field: &mut Option<Vec<T>>) {
    if field.as_ref().is_some_and(Vec::is_empty) {
        *field = None;
    }
}

fn portable_parts(parts: &mut [Part], at: &str) -> A2aResult<()> {
    for (i, part) in parts.iter_mut().enumerate() {
        let field = format!("{at}.parts[{i}]");
        portable_metadata(part.metadata.as_ref(), &format!("{field}.metadata"))?;
        unset_if_empty(&mut part.filename);
        unset_if_empty(&mut part.media_type);
        if let PartContent::Data(data) = &part.content {
            exact(data, &format!("{field}.data"))?;
        }
    }
    Ok(())
}

/// A `metadata` is a `google.protobuf.Struct` over gRPC: an object, and its
/// numbers exact.
fn portable_metadata(metadata: Option<&serde_json::Value>, field: &str) -> A2aResult<()> {
    match metadata {
        None => Ok(()),
        Some(value) if !value.is_object() => Err(A2aError::invalid_params(format!(
            "{field} must be a JSON object, which is all a gRPC google.protobuf.Struct holds"
        ))),
        Some(value) => exact(value, field),
    }
}

fn exact(value: &serde_json::Value, field: &str) -> A2aResult<()> {
    inexact_number(value).map_or(Ok(()), |n| {
        Err(A2aError::invalid_params(format!(
            "{field} holds the integer {n}, beyond the ±2^53 a protobuf number holds exactly"
        )))
    })
}

#[cfg(test)]
#[path = "content_tests.rs"]
mod tests;
