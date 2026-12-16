// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Ingress validation of a `SendMessage` request: ids, parts and metadata.
//!
//! Runs before anything with a side effect, so a rejected request leaves no
//! task row, queue or token behind. The checks are in the order the errors
//! were always reported in, which matters to a client that fixes one problem
//! at a time.

use a2a_protocol_types::message::PartContent;
use a2a_protocol_types::params::MessageSendParams;

use super::super::RequestHandler;
use super::super::helpers::{unset_if_empty, validate_id, validate_metadata_object};
use super::decisions::json_byte_len;
use crate::error::{ServerError, ServerResult};
use crate::portable::inexact_number;

/// Refuses a NUL character (U+0000) in any string of the request, in an
/// object key as well as a value. A `jsonb` column cannot hold one, so a
/// PostgreSQL store answered `-32603` (with its own message) and created no
/// task, where the in-memory and `SQLite` stores took the same request: the
/// stores disagreed on what a client may send (hostile campaign, wave 2,
/// `W2-hostile-4`). Refused once, here, for every store, as the ids already
/// refuse every control character. An escaped backslash and `u0000` is text,
/// not a NUL, and is not refused. The error names no field and repeats no
/// value.
fn refuse_nul(params: &MessageSendParams) -> ServerResult<()> {
    fn str_has_nul(s: &str) -> bool {
        s.as_bytes().contains(&0)
    }

    fn opt_str_has_nul(s: Option<&str>) -> bool {
        s.is_some_and(str_has_nul)
    }

    fn value_has_nul(value: &serde_json::Value) -> bool {
        match value {
            serde_json::Value::String(s) => str_has_nul(s),
            serde_json::Value::Array(items) => items.iter().any(value_has_nul),
            serde_json::Value::Object(map) => map
                .iter()
                .any(|(key, item)| str_has_nul(key) || value_has_nul(item)),
            _ => false,
        }
    }

    fn opt_value_has_nul(value: Option<&serde_json::Value>) -> bool {
        value.is_some_and(value_has_nul)
    }

    fn push_has_nul(push: &a2a_protocol_types::push::TaskPushNotificationConfig) -> bool {
        opt_str_has_nul(push.tenant.as_deref())
            || opt_str_has_nul(push.id.as_deref())
            || opt_str_has_nul(push.task_id.as_deref())
            || str_has_nul(&push.url)
            || opt_str_has_nul(push.token.as_deref())
            || opt_str_has_nul(push.protocol_version.as_deref())
            || push.authentication.as_ref().is_some_and(|auth| {
                str_has_nul(&auth.scheme) || opt_str_has_nul(auth.credentials.as_deref())
            })
    }

    fn part_has_nul(part: &a2a_protocol_types::message::Part) -> bool {
        opt_str_has_nul(part.filename.as_deref())
            || opt_str_has_nul(part.media_type.as_deref())
            || opt_value_has_nul(part.metadata.as_ref())
            || match &part.content {
                PartContent::Text(s) | PartContent::Url(s) => str_has_nul(s),
                PartContent::Data(v) => value_has_nul(v),
                // Base64 output is strictly ASCII and never contains U+0000;
                // raw binary payloads legitimately contain NUL bytes.
                _ => false,
            }
    }

    fn artifact_update_has_nul(u: &a2a_protocol_types::events::TaskArtifactUpdateEvent) -> bool {
        str_has_nul(&u.task_id.0)
            || str_has_nul(&u.context_id.0)
            || opt_value_has_nul(u.metadata.as_ref())
            || str_has_nul(&u.artifact.id.0)
            || opt_str_has_nul(u.artifact.name.as_deref())
            || opt_str_has_nul(u.artifact.description.as_deref())
            || u.artifact
                .extensions
                .iter()
                .flatten()
                .any(|ext| str_has_nul(ext))
            || opt_value_has_nul(u.artifact.metadata.as_ref())
            || u.artifact.parts.iter().any(part_has_nul)
    }

    let found = opt_str_has_nul(params.tenant.as_deref())
        || opt_value_has_nul(params.metadata.as_ref())
        || params.configuration.as_ref().is_some_and(|cfg| {
            cfg.accepted_output_modes.iter().any(|m| str_has_nul(m))
                || cfg
                    .task_push_notification_config
                    .as_ref()
                    .is_some_and(push_has_nul)
        })
        || params.message.as_ref().is_some_and(|msg| {
            str_has_nul(&msg.id.0)
                || opt_str_has_nul(msg.context_id.as_ref().map(|c| c.0.as_str()))
                || opt_str_has_nul(msg.task_id.as_ref().map(|t| t.0.as_str()))
                || msg
                    .reference_task_ids
                    .iter()
                    .flatten()
                    .any(|id| str_has_nul(&id.0))
                || msg.extensions.iter().flatten().any(|ext| str_has_nul(ext))
                || opt_value_has_nul(msg.metadata.as_ref())
                || msg.parts.iter().any(part_has_nul)
        })
        || params
            .artifact_updates_slice()
            .iter()
            .any(artifact_update_has_nul);

    if found {
        return Err(ServerError::InvalidField {
            field: "message".into(),
            message: "the request must not contain a NUL character (U+0000) in any field".into(),
        });
    }
    Ok(())
}

/// Which file references a message may carry; see
/// [`refuse_private_file_urls`](crate::RequestHandlerBuilder::refuse_private_file_urls).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileUrls {
    /// Any, unchecked: the default.
    Any,
    /// Only those [`check_public_url`](crate::url_guard::check_public_url)
    /// accepts.
    PublicOnly,
}

impl RequestHandler {
    /// Validates the request in place: proto3 defaults are unset, then ids,
    /// parts and every `metadata` field are checked against the handler's
    /// limits.
    ///
    /// # Errors
    ///
    /// [`ServerError::InvalidParams`] naming the first field that failed.
    /// Spec §14: "File references within A2A messages MUST be validated to
    /// prevent SSRF", when the builder asked for it
    /// (`refuse_private_file_urls`).
    fn check_file_urls_in_parts(
        &self,
        parts: &[a2a_protocol_types::message::Part],
        prefix: &str,
    ) -> ServerResult<()> {
        if self.file_urls == FileUrls::Any {
            return Ok(());
        }
        for (i, part) in parts.iter().enumerate() {
            if let a2a_protocol_types::message::PartContent::Url(url) = &part.content {
                crate::url_guard::check(url, "file URL").map_err(|e| {
                    ServerError::InvalidField {
                        field: format!("{prefix}.parts[{i}].url"),
                        message: e.message,
                    }
                })?;
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn validate_send_params(
        &self,
        params: &mut MessageSendParams,
    ) -> ServerResult<crate::request_context::ContentCheck> {
        let has_message = params.message.is_some();
        let has_artifacts = !params.artifact_updates_slice().is_empty();
        if !has_message && !has_artifacts {
            return Err(ServerError::InvalidField {
                field: "message".into(),
                message: "SendMessageRequest must contain a message or at least one artifactUpdate"
                    .into(),
            });
        }

        // Enforce opt-in `AgentCard.capabilities.userArtifacts` before any
        // side effects when client-written artifact updates are supplied.
        if has_artifacts {
            self.ensure_user_artifacts_supported()?;
        }

        // The signature covers the message as it was sent, so it is checked
        // before anything below rewrites it (empty strings unset, base64
        // re-padded); ADR 0027.
        let content_check = match params.message.as_ref() {
            Some(msg) => self.inbound.check(msg)?,
            None => crate::request_context::ContentCheck::NotChecked,
        };
        unset_proto3_defaults(params);
        self.validate_send_ids(params)?;

        if let Some(msg) = params.message.as_ref() {
            // a2a.proto marks `Message.role` REQUIRED. The JSON bindings already
            // refuse a message without one, but over gRPC an absent enum decodes
            // as 0, `ROLE_UNSPECIFIED`, and was accepted until 2026-10-10, so the
            // bindings disagreed about the same request.
            if msg.role == a2a_protocol_types::message::MessageRole::Unspecified {
                return Err(ServerError::InvalidField {
                    field: "message.role".into(),
                    message: "message.role is required: ROLE_USER or ROLE_AGENT".into(),
                });
            }

            // SC-4: Reject messages with no parts.
            if msg.parts.is_empty() {
                return Err(ServerError::InvalidField {
                    field: "message.parts".into(),
                    message: "message must contain at least one part".into(),
                });
            }

            // Spec §3.1.1: a part whose media type the card does not declare is
            // ContentTypeNotSupportedError (ACTS CORE-SEND-004).
            self.ensure_input_modes_supported(msg)?;
            self.check_file_urls_in_parts(&msg.parts, "message")?;

            // Cross-binding portability: every client-supplied `metadata` field
            // must be a JSON object so the resulting task is representable over
            // gRPC (google.protobuf.Struct), not just over JSON-RPC/REST.
            validate_metadata_object(msg.metadata.as_ref(), "message", "message.metadata")?;
            for (i, part) in msg.parts.iter().enumerate() {
                if part.metadata.is_some() {
                    validate_metadata_object(
                        part.metadata.as_ref(),
                        &format!("message part {i}"),
                        &format!("message.parts[{i}].metadata"),
                    )?;
                }
            }
        }

        // Validate client-supplied artifact updates.
        let updates = params.artifact_updates_slice();
        if updates.len() > self.limits.max_artifacts_per_task {
            return Err(ServerError::InvalidField {
                field: "artifactUpdates".into(),
                message: format!(
                    "artifactUpdates exceeds maximum of {} artifacts per task",
                    self.limits.max_artifacts_per_task
                ),
            });
        }
        let max_meta = self.limits.max_metadata_size;
        for (i, update) in updates.iter().enumerate() {
            if update.artifact.parts.is_empty() {
                return Err(ServerError::InvalidField {
                    field: format!("artifactUpdates[{i}].artifact.parts"),
                    message: "artifact must contain at least one part".into(),
                });
            }
            if update.artifact.parts.len() > self.limits.max_parts_per_artifact {
                return Err(ServerError::InvalidField {
                    field: format!("artifactUpdates[{i}].artifact.parts"),
                    message: format!(
                        "artifact parts exceed maximum of {}",
                        self.limits.max_parts_per_artifact
                    ),
                });
            }
            self.check_file_urls_in_parts(
                &update.artifact.parts,
                &format!("artifactUpdates[{i}].artifact"),
            )?;
            validate_metadata_object(
                update.metadata.as_ref(),
                &format!("artifactUpdate {i}"),
                &format!("artifactUpdates[{i}].metadata"),
            )?;
            validate_metadata_object(
                update.artifact.metadata.as_ref(),
                &format!("artifact {i}"),
                &format!("artifactUpdates[{i}].artifact.metadata"),
            )?;
            check_metadata_size(
                update.metadata.as_ref(),
                "artifactUpdate",
                &format!("artifactUpdates[{i}].metadata"),
                max_meta,
            )?;
            check_metadata_size(
                update.artifact.metadata.as_ref(),
                "artifact",
                &format!("artifactUpdates[{i}].artifact.metadata"),
                max_meta,
            )?;
            for (j, part) in update.artifact.parts.iter().enumerate() {
                if part.metadata.is_some() {
                    validate_metadata_object(
                        part.metadata.as_ref(),
                        &format!("artifact {i} part {j}"),
                        &format!("artifactUpdates[{i}].artifact.parts[{j}].metadata"),
                    )?;
                }
            }
        }

        validate_metadata_object(params.metadata.as_ref(), "request", "metadata")?;
        make_portable(params)?;

        // PR-8: Reject oversized metadata to prevent memory exhaustion.
        if let Some(msg) = params.message.as_ref() {
            check_metadata_size(
                msg.metadata.as_ref(),
                "message",
                "message.metadata",
                max_meta,
            )?;
        }
        check_metadata_size(params.metadata.as_ref(), "request", "metadata", max_meta)?;
        refuse_nul(params)?;
        Ok(content_check)
    }

    /// The ids of a `SendMessage`: the message's, each artifact update's, and
    /// an inline push config's.
    fn validate_send_ids(&self, params: &MessageSendParams) -> ServerResult<()> {
        let mut expected_task_id: Option<&a2a_protocol_types::task::TaskId> = None;
        let mut expected_context_id: Option<&a2a_protocol_types::task::ContextId> = None;

        if let Some(msg) = params.message.as_ref() {
            validate_id(
                &msg.id.0,
                "message.messageId",
                self.limits.effective_max_message_id_length(),
            )?;
            if let Some(ref ctx_id) = msg.context_id {
                validate_id(&ctx_id.0, "message.contextId", self.limits.max_id_length)?;
                expected_context_id = Some(ctx_id);
            }
            if let Some(ref task_id) = msg.task_id {
                validate_id(&task_id.0, "message.taskId", self.limits.max_id_length)?;
                expected_task_id = Some(task_id);
            }
            for reference in msg.reference_task_ids.iter().flatten() {
                validate_id(
                    &reference.0,
                    "message.referenceTaskIds",
                    self.limits.max_id_length,
                )?;
            }
        }

        for (i, update) in params.artifact_updates_slice().iter().enumerate() {
            validate_id(
                &update.artifact.id.0,
                &format!("artifactUpdates[{i}].artifact.artifactId"),
                self.limits.max_id_length,
            )?;
            if !update.task_id.0.is_empty() {
                validate_id(
                    &update.task_id.0,
                    &format!("artifactUpdates[{i}].taskId"),
                    self.limits.max_id_length,
                )?;
                if let Some(prev) = expected_task_id {
                    if *prev != update.task_id {
                        return Err(ServerError::InvalidField {
                            field: format!("artifactUpdates[{i}].taskId"),
                            message: "all taskIds in a SendMessageRequest must match".into(),
                        });
                    }
                } else {
                    expected_task_id = Some(&update.task_id);
                }
            } else if params.message.is_none() {
                return Err(ServerError::InvalidField {
                    field: format!("artifactUpdates[{i}].taskId"),
                    message:
                        "each artifactUpdate without a message must specify an existing taskId"
                            .into(),
                });
            }
            if !update.context_id.0.is_empty() {
                validate_id(
                    &update.context_id.0,
                    &format!("artifactUpdates[{i}].contextId"),
                    self.limits.max_id_length,
                )?;
                if let Some(prev) = expected_context_id {
                    if *prev != update.context_id {
                        return Err(ServerError::InvalidField {
                            field: format!("artifactUpdates[{i}].contextId"),
                            message: "all contextIds in a SendMessageRequest must match".into(),
                        });
                    }
                } else {
                    expected_context_id = Some(&update.context_id);
                }
            }
        }

        // Spec §3.2.1: a message is required when creating a new task;
        // artifact-only requests must name an existing task via taskId.
        if params.message.is_none() && expected_task_id.is_none() {
            return Err(ServerError::InvalidField {
                field: "artifactUpdates".into(),
                message: "a message is required when creating a new task; artifactUpdates without a message must specify an existing taskId".into(),
            });
        }

        // An inline push config's ids are checked again when it is stored,
        // which is after the task is created: refused here, nothing is.
        if let Some(config) = params
            .configuration
            .as_ref()
            .and_then(|c| c.task_push_notification_config.as_ref())
        {
            super::super::ids::refuse_control_chars_in_push_config(config)?;
        }
        Ok(())
    }
}

/// The rest of cross-binding portability (spec §4: every binding MUST
/// represent the same thing). A part's `raw` is protobuf `bytes`: it must be
/// base64, read as the gRPC conversion reads it (standard or URL-safe,
/// padded or not), and is kept in the standard padded form a gRPC read
/// gives. The numbers in metadata and in a `data` part are protobuf
/// doubles, which the gRPC conversion refuses beyond ±2^53 rather than
/// round. Until 2026-10-13 any `raw` string and any integer were stored,
/// and the task holding them could not be read over gRPC: `GetTask`, every
/// `ListTasks` page with it and `SubscribeToTask` answered `INTERNAL`.
fn make_portable(params: &MessageSendParams) -> ServerResult<()> {
    let inexact = |value: Option<&serde_json::Value>, field: &dyn Fn() -> String| {
        value.and_then(inexact_number).map_or(Ok(()), |n| {
            let field = field();
            Err(ServerError::InvalidField {
                message: format!(
                    "{field} holds the integer {n}, beyond the ±2^53 a protobuf number holds exactly"
                ),
                field,
            })
        })
    };
    inexact(params.metadata.as_ref(), &|| "metadata".to_owned())?;
    if let Some(msg) = params.message.as_ref() {
        inexact(msg.metadata.as_ref(), &|| "message.metadata".to_owned())?;
        for (i, part) in msg.parts.iter().enumerate() {
            inexact(part.metadata.as_ref(), &|| {
                format!("message.parts[{i}].metadata")
            })?;
            if let PartContent::Data(data) = &part.content {
                inexact(Some(data), &|| format!("message.parts[{i}].data"))?;
            }
        }
    }
    for (i, update) in params.artifact_updates_slice().iter().enumerate() {
        inexact(update.metadata.as_ref(), &|| {
            format!("artifactUpdates[{i}].metadata")
        })?;
        inexact(update.artifact.metadata.as_ref(), &|| {
            format!("artifactUpdates[{i}].artifact.metadata")
        })?;
        for (j, part) in update.artifact.parts.iter().enumerate() {
            inexact(part.metadata.as_ref(), &|| {
                format!("artifactUpdates[{i}].artifact.parts[{j}].metadata")
            })?;
            if let PartContent::Data(data) = &part.content {
                inexact(Some(data), &|| {
                    format!("artifactUpdates[{i}].artifact.parts[{j}].data")
                })?;
            }
        }
    }
    Ok(())
}

/// Rejects a `metadata` object whose JSON encoding exceeds `max_meta` bytes.
///
/// Uses a byte-counting writer rather than serializing to a throwaway
/// `String`, so measuring the limit costs no allocation. `what` names the
/// field in the error — `"message"` or `"request"` — and `path` is its path
/// in the request, for the error's `BadRequest` detail.
fn check_metadata_size(
    metadata: Option<&serde_json::Value>,
    what: &str,
    path: &str,
    max_meta: usize,
) -> ServerResult<()> {
    let Some(meta) = metadata else {
        return Ok(());
    };
    let meta_size = json_byte_len(meta)
        .map_err(|_| ServerError::InvalidParams(format!("{what} metadata is not serializable")))?;
    if meta_size > max_meta {
        return Err(ServerError::InvalidField {
            field: path.to_owned(),
            message: format!(
                "{what} metadata exceeds maximum size ({meta_size} bytes, max {max_meta})"
            ),
        });
    }
    Ok(())
}

/// Maps the exactly-empty proto3 strings of an incoming send to absent: the
/// message's `contextId` and `taskId`, each part's `mediaType` and
/// `filename`, and the inline push config's `id` and `token`.
///
/// The A2A JSON bindings are `ProtoJSON`, and these are proto3 strings
/// without presence: an empty string *is* the unset value, as the gRPC
/// conversion reads it. A client that prints every field — a2a-java's
/// JSON-RPC transport uses `alwaysPrintFieldsWithNoPresence` — therefore
/// sends `"contextId": ""` for "none", and until 2026-09-09 this server
/// rejected that as an invalid id, failing every JSON-RPC pairing with the
/// Java SDK in the official ITK while the same peer passed over gRPC and
/// HTTP+JSON, whose printers omit defaults. Until 2026-10-13 the rest were
/// read as set: a part's `"mediaType": ""` was checked against the card's
/// input modes and refused. Whitespace-only is left alone and still rejected
/// by `validate_id`: no printer produces it for "unset".
fn unset_proto3_defaults(params: &mut MessageSendParams) {
    if let Some(message) = params.message.as_mut() {
        if message.context_id.as_ref().is_some_and(|c| c.0.is_empty()) {
            message.context_id = None;
        }
        if message.task_id.as_ref().is_some_and(|t| t.0.is_empty()) {
            message.task_id = None;
        }
        for part in &mut message.parts {
            unset_if_empty(&mut part.media_type);
            unset_if_empty(&mut part.filename);
        }
    }
    for update in params.artifact_updates.iter_mut().flatten() {
        // Ignore client-supplied server-owned fields per spec §3.2.1.
        update.generation = None;
        update.artifact.start_generation = None;
        update.artifact.end_generation = None;
        update.artifact.updated_at = None;
        update.artifact.role = None;
        for part in &mut update.artifact.parts {
            unset_if_empty(&mut part.media_type);
            unset_if_empty(&mut part.filename);
        }
    }
    if let Some(config) = params
        .configuration
        .as_mut()
        .and_then(|c| c.task_push_notification_config.as_mut())
    {
        super::super::push_config::unset_proto3_defaults(config);
    }
}

#[cfg(test)]
mod refuse_nul_tests {
    use a2a_protocol_types::message::{Message, MessageId, MessageRole, Part};
    use a2a_protocol_types::params::{MessageSendParams, SendMessageConfiguration};
    use a2a_protocol_types::push::{AuthenticationInfo, TaskPushNotificationConfig};
    use a2a_protocol_types::task::{ContextId, TaskId};
    use serde_json::json;

    use super::refuse_nul;
    use crate::error::ServerError;

    fn clean_params() -> MessageSendParams {
        let mut msg = Message::new(
            MessageId::new("msg-1"),
            MessageRole::User,
            vec![
                Part::text("hello"),
                Part::url("https://example.com/a.pdf")
                    .with_filename("a.pdf")
                    .with_media_type("application/pdf")
                    .with_metadata(json!({"k": "v"})),
                Part::data(json!({"nested": ["ok", {"inner": "fine"}]})),
                // Raw binary bytes legitimately contain NUL (0x00) bytes and
                // serialize as ASCII base64, so they must never be refused.
                Part::raw(bytes::Bytes::from_static(b"\x00\x01\x00\xff")),
            ],
        );
        msg.context_id = Some(ContextId::new("ctx-1"));
        msg.task_id = Some(TaskId::new("task-1"));
        msg.reference_task_ids = Some(vec![TaskId::new("ref-1")]);
        msg.extensions = Some(vec!["https://example.com/ext/v1".to_owned()]);
        msg.metadata = Some(json!({"mk": "mv"}));

        let mut push = TaskPushNotificationConfig::new("task-1", "https://hooks.example.com/cb");
        push.tenant = Some("acme".to_owned());
        push.id = Some("cfg-1".to_owned());
        push.token = Some("tok-1".to_owned());
        push.authentication =
            Some(AuthenticationInfo::new("Bearer").with_credentials("secret-token"));

        let cfg = SendMessageConfiguration::new()
            .with_accepted_output_modes(vec!["text/plain".to_owned()])
            .with_task_push_notification_config(push);

        let mut params = MessageSendParams::new(msg).with_configuration(cfg);
        params.tenant = Some("acme".to_owned());
        params.metadata = Some(json!({"rk": "rv"}));
        params
    }

    fn assert_rejected(label: &str, params: &MessageSendParams) {
        match refuse_nul(params) {
            Err(ServerError::InvalidField { field, message }) => {
                assert_eq!(field, "message", "{label}: unexpected field");
                assert!(message.contains("NUL"), "{label}: {message}");
            }
            other => panic!("{label}: expected InvalidField(message), got {other:?}"),
        }
    }

    #[test]
    fn clean_params_including_nul_in_raw_bytes_are_accepted() {
        let params = clean_params();
        assert!(refuse_nul(&params).is_ok());
    }

    #[test]
    fn rejects_nul_in_every_string_and_json_key_field() {
        let mut cases: Vec<(&str, MessageSendParams)> = Vec::new();

        macro_rules! case {
            ($label:expr, |$p:ident| $body:block) => {{
                let mut $p = clean_params();
                $body
                cases.push(($label, $p));
            }};
        }

        case!("params.tenant", |p| {
            p.tenant = Some("ac\0me".to_owned());
        });
        case!("params.metadata value", |p| {
            p.metadata = Some(json!({"rk": "v\0"}));
        });
        case!("params.metadata key", |p| {
            p.metadata = Some(json!({"k\0": "v"}));
        });
        case!("configuration.accepted_output_modes", |p| {
            p.configuration
                .as_mut()
                .unwrap()
                .accepted_output_modes
                .push("text/\0plain".to_owned());
        });
        case!("push.tenant", |p| {
            p.configuration
                .as_mut()
                .unwrap()
                .task_push_notification_config
                .as_mut()
                .unwrap()
                .tenant = Some("t\0".to_owned());
        });
        case!("push.id", |p| {
            p.configuration
                .as_mut()
                .unwrap()
                .task_push_notification_config
                .as_mut()
                .unwrap()
                .id = Some("id\0".to_owned());
        });
        case!("push.task_id", |p| {
            p.configuration
                .as_mut()
                .unwrap()
                .task_push_notification_config
                .as_mut()
                .unwrap()
                .task_id = Some("tid\0".to_owned());
        });
        case!("push.url", |p| {
            p.configuration
                .as_mut()
                .unwrap()
                .task_push_notification_config
                .as_mut()
                .unwrap()
                .url = "https://hooks.example.com/\0".to_owned();
        });
        case!("push.token", |p| {
            p.configuration
                .as_mut()
                .unwrap()
                .task_push_notification_config
                .as_mut()
                .unwrap()
                .token = Some("tok\0".to_owned());
        });
        case!("push.authentication.scheme", |p| {
            p.configuration
                .as_mut()
                .unwrap()
                .task_push_notification_config
                .as_mut()
                .unwrap()
                .authentication
                .as_mut()
                .unwrap()
                .scheme = "Bea\0rer".to_owned();
        });
        case!("push.authentication.credentials", |p| {
            p.configuration
                .as_mut()
                .unwrap()
                .task_push_notification_config
                .as_mut()
                .unwrap()
                .authentication
                .as_mut()
                .unwrap()
                .credentials = Some("sec\0ret".to_owned());
        });
        case!("message.id", |p| {
            p.message.as_mut().unwrap().id = MessageId::new("m\0a");
        });
        case!("message.context_id", |p| {
            p.message.as_mut().unwrap().context_id = Some(ContextId::new("c\0a"));
        });
        case!("message.task_id", |p| {
            p.message.as_mut().unwrap().task_id = Some(TaskId::new("t\0a"));
        });
        case!("message.reference_task_ids", |p| {
            p.message.as_mut().unwrap().reference_task_ids = Some(vec![TaskId::new("r\0a")]);
        });
        case!("message.extensions", |p| {
            p.message.as_mut().unwrap().extensions =
                Some(vec!["https://example.com/\0".to_owned()]);
        });
        case!("message.metadata key", |p| {
            p.message.as_mut().unwrap().metadata = Some(json!({"nested": [{"bad\0key": 1}]}));
        });
        case!("message.metadata value", |p| {
            p.message.as_mut().unwrap().metadata = Some(json!({"nested": ["bad\0val"]}));
        });
        case!("part.filename", |p| {
            p.message.as_mut().unwrap().parts[0].filename = Some("f\0.txt".to_owned());
        });
        case!("part.media_type", |p| {
            p.message.as_mut().unwrap().parts[0].media_type = Some("text/\0plain".to_owned());
        });
        case!("part.metadata", |p| {
            p.message.as_mut().unwrap().parts[0].metadata = Some(json!({"pm": "x\0y"}));
        });
        case!("part.content::Text", |p| {
            p.message.as_mut().unwrap().parts[0] = Part::text("hi\0there");
        });
        case!("part.content::Url", |p| {
            p.message.as_mut().unwrap().parts[1] = Part::url("https://example.com/\0");
        });
        case!("part.content::Data value", |p| {
            p.message.as_mut().unwrap().parts[2] = Part::data(json!({"deep": [{"k": "v\0"}]}));
        });
        case!("part.content::Data key", |p| {
            p.message.as_mut().unwrap().parts[2] = Part::data(json!({"deep": [{"k\0": 1}]}));
        });

        for (label, params) in &cases {
            assert_rejected(label, params);
        }
    }
}
