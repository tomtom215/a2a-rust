// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A2A §3.6 version negotiation. Keep the complete task and log for every
//! subscriber. Only trim the outbound copy, after filtering and before
//! signing, so all bindings sign and deliver the same content.

use a2a_protocol_types::ProtocolVersion;
use a2a_protocol_types::artifact::Artifact;
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::push::TaskPushNotificationConfig;
use a2a_protocol_types::task::Task;

fn artifact_v10(artifact: &mut Artifact) {
    artifact.start_generation = None;
    artifact.end_generation = None;
    artifact.role = None;
    artifact.updated_at = None;
}

pub(crate) fn task(task: &mut Task, version: ProtocolVersion) {
    if version == ProtocolVersion::V1_0 {
        task.generation = None;
        task.timeline = None;
        task.created_at = None;
        task.updated_at = None;
        for artifact in task.artifacts.iter_mut().flatten() {
            artifact_v10(artifact);
        }
    }
}

pub(crate) fn event(event: &mut StreamResponse, version: ProtocolVersion) {
    if version != ProtocolVersion::V1_0 {
        return;
    }
    match event {
        StreamResponse::Task(snapshot) => task(snapshot, version),
        StreamResponse::ArtifactUpdate(update) => {
            update.generation = None;
            artifact_v10(&mut update.artifact);
        }
        StreamResponse::StatusUpdate(update) => {
            update.generation = None;
            // TaskStatus.timestamp belongs to 1.0. Only the outer timestamp is new.
            update.timestamp = None;
        }
        _ => {}
    }
}

pub(crate) fn push_version(config: &TaskPushNotificationConfig) -> ProtocolVersion {
    config
        .protocol_version
        .as_deref()
        .and_then(ProtocolVersion::parse)
        .unwrap_or(ProtocolVersion::V1_0)
}

/// A shared event can fan out to different webhook versions. Borrow the
/// original when it already fits, especially after the signing layer has
/// projected a potentially large task or artifact.
pub(crate) fn push_payload(
    source: &StreamResponse,
    version: ProtocolVersion,
) -> std::borrow::Cow<'_, StreamResponse> {
    fn has_span(a: &Artifact) -> bool {
        a.start_generation.is_some()
            || a.end_generation.is_some()
            || a.role.is_some()
            || a.updated_at.is_some()
    }

    let mut payload = std::borrow::Cow::Borrowed(source);
    if version == ProtocolVersion::V1_0 {
        let needs_projection = match source {
            StreamResponse::Task(t) => {
                t.generation.is_some()
                    || t.timeline.is_some()
                    || t.created_at.is_some()
                    || t.updated_at.is_some()
                    || t.artifacts.iter().flatten().any(has_span)
            }
            StreamResponse::ArtifactUpdate(u) => u.generation.is_some() || has_span(&u.artifact),
            StreamResponse::StatusUpdate(u) => u.generation.is_some() || u.timestamp.is_some(),
            _ => false,
        };
        if needs_projection {
            event(payload.to_mut(), version);
        }
    }
    payload
}
