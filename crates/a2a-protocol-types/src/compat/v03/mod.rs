// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A2A `v0.3.0` wire-format translators across JSON-RPC 2.0, HTTP+JSON/REST,
//! dual-version Agent Cards, and `a2a.v1` gRPC protobuf.

pub mod card;
#[cfg(feature = "proto")]
#[cfg_attr(docsrs, doc(cfg(feature = "proto")))]
pub mod proto;
pub mod rest;

pub use card::{
    DualCardSecurityFormat, V03_CARD_PROTOCOL_VERSION, agent_card_from_v03_json,
    agent_card_to_dual_json, agent_card_to_v03_json, security_requirements_to_v03_json,
    security_scheme_to_v03_json,
};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bytes::Bytes;
use serde_json::{Map, Value, json};

use crate::ProtocolVersion;
use crate::artifact::{Artifact, ArtifactId};
use crate::compat::{CompatError, CompatResult, is_v0_final_state};
use crate::events::{StreamResponse, TaskArtifactUpdateEvent, TaskStatusUpdateEvent};
use crate::message::{Message, MessageId, MessageRole, Part, PartContent};
use crate::params::{
    CancelTaskParams, DeletePushConfigParams, GetPushConfigParams, ListPushConfigsParams,
    MessageSendParams, SendMessageConfiguration, TaskIdParams, TaskQueryParams,
};
use crate::push::{AuthenticationInfo, TaskPushNotificationConfig};
use crate::responses::{ListPushConfigsResponse, SendMessageResponse};
use crate::task::{ContextId, Task, TaskId, TaskState, TaskStatus};

const V03: ProtocolVersion = ProtocolVersion::V0_3;

// ── JSON-RPC method mapping ───────────────────────────────────────────────────

/// Maps an A2A v0.3.0 JSON-RPC method name to its canonical v1.0 method name.
#[must_use]
pub fn v03_method_to_v1(method: &str) -> Option<&'static str> {
    match method {
        "message/send" => Some("SendMessage"),
        "message/stream" => Some("SendStreamingMessage"),
        "tasks/get" => Some("GetTask"),
        "tasks/cancel" => Some("CancelTask"),
        "tasks/resubscribe" => Some("SubscribeToTask"),
        "tasks/pushNotificationConfig/set" => Some("CreateTaskPushNotificationConfig"),
        "tasks/pushNotificationConfig/get" => Some("GetTaskPushNotificationConfig"),
        "tasks/pushNotificationConfig/list" => Some("ListTaskPushNotificationConfigs"),
        "tasks/pushNotificationConfig/delete" => Some("DeleteTaskPushNotificationConfig"),
        "agent/getAuthenticatedExtendedCard" => Some("GetExtendedAgentCard"),
        _ => None,
    }
}

/// Maps a canonical A2A v1.0 method name to its A2A v0.3.0 JSON-RPC method name.
#[must_use]
pub fn v1_method_to_v03(method: &str) -> Option<&'static str> {
    match method {
        "SendMessage" => Some("message/send"),
        "SendStreamingMessage" => Some("message/stream"),
        "GetTask" => Some("tasks/get"),
        "CancelTask" => Some("tasks/cancel"),
        "SubscribeToTask" => Some("tasks/resubscribe"),
        "CreateTaskPushNotificationConfig" => Some("tasks/pushNotificationConfig/set"),
        "GetTaskPushNotificationConfig" => Some("tasks/pushNotificationConfig/get"),
        "ListTaskPushNotificationConfigs" => Some("tasks/pushNotificationConfig/list"),
        "DeleteTaskPushNotificationConfig" => Some("tasks/pushNotificationConfig/delete"),
        "GetExtendedAgentCard" => Some("agent/getAuthenticatedExtendedCard"),
        _ => None,
    }
}

/// Returns `true` if `method` is a known A2A v0.3.0 JSON-RPC method name.
#[must_use]
pub fn is_v03_jsonrpc_method(method: &str) -> bool {
    v03_method_to_v1(method).is_some()
}

// ── Enum conversions ──────────────────────────────────────────────────────────

/// Encodes a [`TaskState`] as its A2A v0.3.0 kebab-case wire string.
#[must_use]
pub const fn task_state_to_v03(state: TaskState) -> &'static str {
    match state {
        TaskState::Submitted => "submitted",
        TaskState::Working => "working",
        TaskState::InputRequired => "input-required",
        TaskState::Completed => "completed",
        TaskState::Canceled => "canceled",
        TaskState::Failed => "failed",
        TaskState::Rejected => "rejected",
        TaskState::AuthRequired => "auth-required",
        TaskState::Unspecified => "unknown",
    }
}

/// Parses an A2A v0.3.0 (or `ProtoJSON`) task state string into [`TaskState`].
#[must_use]
pub fn task_state_from_v03(raw: &str) -> Option<TaskState> {
    match raw {
        "submitted" | "TASK_STATE_SUBMITTED" => Some(TaskState::Submitted),
        "working" | "TASK_STATE_WORKING" => Some(TaskState::Working),
        "input-required" | "TASK_STATE_INPUT_REQUIRED" => Some(TaskState::InputRequired),
        "completed" | "TASK_STATE_COMPLETED" => Some(TaskState::Completed),
        "canceled" | "cancelled" | "TASK_STATE_CANCELED" | "TASK_STATE_CANCELLED" => {
            Some(TaskState::Canceled)
        }
        "failed" | "TASK_STATE_FAILED" => Some(TaskState::Failed),
        "rejected" | "TASK_STATE_REJECTED" => Some(TaskState::Rejected),
        "auth-required" | "TASK_STATE_AUTH_REQUIRED" => Some(TaskState::AuthRequired),
        "unknown" | "unspecified" | "TASK_STATE_UNSPECIFIED" => Some(TaskState::Unspecified),
        _ => None,
    }
}

/// Encodes a [`MessageRole`] as its A2A v0.3.0 lowercase wire string.
#[must_use]
pub const fn role_to_v03(role: MessageRole) -> &'static str {
    match role {
        MessageRole::User | MessageRole::Unspecified => "user",
        MessageRole::Agent => "agent",
    }
}

/// Parses an A2A v0.3.0 lowercase (or `ProtoJSON`) role string into [`MessageRole`].
#[must_use]
pub fn role_from_v03(raw: &str) -> Option<MessageRole> {
    match raw {
        "user" | "ROLE_USER" => Some(MessageRole::User),
        "agent" | "ROLE_AGENT" => Some(MessageRole::Agent),
        "unspecified" | "ROLE_UNSPECIFIED" => Some(MessageRole::Unspecified),
        _ => None,
    }
}

// ── Part / Message / Artifact / Task ──────────────────────────────────────────

/// Converts a v1.0 [`Part`] to an A2A v0.3.0 JSON object with `"kind"`.
#[must_use]
pub fn part_to_v03_json(part: &Part) -> Value {
    let mut obj = Map::new();
    match &part.content {
        PartContent::Text(text) => {
            obj.insert("kind".into(), Value::String("text".into()));
            obj.insert("text".into(), Value::String(text.clone()));
        }
        PartContent::Raw(raw) => {
            obj.insert("kind".into(), Value::String("file".into()));
            let mut file = Map::new();
            file.insert("bytes".into(), Value::String(BASE64.encode(raw)));
            if let Some(ref name) = part.filename {
                file.insert("name".into(), Value::String(name.clone()));
            }
            if let Some(ref mime) = part.media_type {
                file.insert("mimeType".into(), Value::String(mime.clone()));
            }
            obj.insert("file".into(), Value::Object(file));
        }
        PartContent::Url(uri) => {
            obj.insert("kind".into(), Value::String("file".into()));
            let mut file = Map::new();
            file.insert("uri".into(), Value::String(uri.clone()));
            if let Some(ref name) = part.filename {
                file.insert("name".into(), Value::String(name.clone()));
            }
            if let Some(ref mime) = part.media_type {
                file.insert("mimeType".into(), Value::String(mime.clone()));
            }
            obj.insert("file".into(), Value::Object(file));
        }
        PartContent::Data(data) => {
            obj.insert("kind".into(), Value::String("data".into()));
            // v0.3 JSON Schema defines `DataPart.data` as `type: object`.
            let data_obj = match data {
                Value::Object(_) => data.clone(),
                other => json!({ "value": other }),
            };
            obj.insert("data".into(), data_obj);
        }
    }
    if let Some(ref meta) = part.metadata {
        obj.insert("metadata".into(), meta.clone());
    }
    Value::Object(obj)
}

/// Converts an A2A v0.3.0 (or legacy `"type"`-tagged) Part JSON value into a v1.0 [`Part`].
///
/// # Errors
///
/// Returns [`CompatError`] if required part fields are missing or invalid.
pub fn part_from_v03_json(value: &Value) -> CompatResult<Part> {
    part_from_v0_json(value, V03)
}

pub(crate) fn part_from_v0_json(value: &Value, version: ProtocolVersion) -> CompatResult<Part> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(version, "part", "expected JSON object"))?;

    let metadata = obj.get("metadata").cloned();
    let tag = obj
        .get("kind")
        .or_else(|| obj.get("type"))
        .and_then(Value::as_str);

    match tag {
        Some("text") => {
            let text = obj
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| CompatError::missing(version, "part.text"))?;
            let mut part = Part::text(text);
            part.metadata = metadata;
            Ok(part)
        }
        Some("file") => {
            let file = obj
                .get("file")
                .and_then(Value::as_object)
                .ok_or_else(|| CompatError::missing(version, "part.file"))?;
            let name = file.get("name").and_then(Value::as_str).map(str::to_owned);
            let mime = file
                .get("mimeType")
                .or_else(|| file.get("mime_type"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let mut part = if let Some(b64) = file
                .get("bytes")
                .or_else(|| file.get("fileWithBytes"))
                .or_else(|| file.get("file_with_bytes"))
                .and_then(Value::as_str)
            {
                let decoded = BASE64.decode(b64).map_err(|e| {
                    CompatError::new(version, "part.file.bytes", format!("invalid base64: {e}"))
                })?;
                Part::raw(Bytes::from(decoded))
            } else if let Some(uri) = file
                .get("uri")
                .or_else(|| file.get("url"))
                .or_else(|| file.get("fileWithUri"))
                .or_else(|| file.get("file_with_uri"))
                .and_then(Value::as_str)
            {
                Part::url(uri)
            } else {
                return Err(CompatError::new(
                    version,
                    "part.file",
                    "file part must specify either 'bytes' or 'uri'",
                ));
            };
            part.filename = name;
            part.media_type = mime;
            part.metadata = metadata;
            Ok(part)
        }
        Some("data") => {
            let data = obj
                .get("data")
                .cloned()
                .ok_or_else(|| CompatError::missing(version, "part.data"))?;
            let mut part = Part::data(data);
            part.metadata = metadata;
            Ok(part)
        }
        Some(other) => Err(CompatError::new(
            version,
            "part.kind",
            format!("unsupported part kind: {other:?}"),
        )),
        None => {
            // Fall back to member-name detection for ProtoJSON / hybrid inputs.
            if let Some(text) = obj.get("text").and_then(Value::as_str) {
                let mut part = Part::text(text);
                part.metadata = metadata;
                Ok(part)
            } else if obj.get("file").is_some_and(|v| !v.is_null()) {
                let mut patched = obj.clone();
                patched.insert("kind".into(), Value::String("file".into()));
                part_from_v0_json(&Value::Object(patched), version)
            } else if let Some(data) = obj.get("data").filter(|v| !v.is_null()) {
                let inner = data
                    .as_object()
                    .and_then(|m| {
                        if m.len() == 1 && m.contains_key("data") {
                            m.get("data")
                        } else {
                            None
                        }
                    })
                    .unwrap_or(data);
                let mut part = Part::data(inner.clone());
                part.metadata = metadata;
                Ok(part)
            } else {
                Err(CompatError::missing(version, "part.kind"))
            }
        }
    }
}

/// Converts a v1.0 [`Message`] into an A2A v0.3.0 JSON object (`kind: "message"`).
#[must_use]
pub fn message_to_v03_json(msg: &Message) -> Value {
    let mut obj = Map::new();
    obj.insert("kind".into(), Value::String("message".into()));
    obj.insert("messageId".into(), Value::String(msg.id.0.clone()));
    obj.insert(
        "role".into(),
        Value::String(role_to_v03(msg.role).to_owned()),
    );
    obj.insert(
        "parts".into(),
        Value::Array(msg.parts.iter().map(part_to_v03_json).collect()),
    );
    if let Some(ref ctx) = msg.context_id {
        obj.insert("contextId".into(), Value::String(ctx.0.clone()));
    }
    if let Some(ref tid) = msg.task_id {
        obj.insert("taskId".into(), Value::String(tid.0.clone()));
    }
    if let Some(ref meta) = msg.metadata {
        obj.insert("metadata".into(), meta.clone());
    }
    if let Some(ref exts) = msg.extensions {
        obj.insert(
            "extensions".into(),
            Value::Array(exts.iter().cloned().map(Value::String).collect()),
        );
    }
    if let Some(ref refs) = msg.reference_task_ids {
        obj.insert(
            "referenceTaskIds".into(),
            Value::Array(refs.iter().map(|id| Value::String(id.0.clone())).collect()),
        );
    }
    Value::Object(obj)
}

/// Converts an A2A v0.3.0 Message JSON value into a v1.0 [`Message`].
///
/// # Errors
///
/// Returns [`CompatError`] if required fields (`messageId`, `role`, `parts`)
/// are missing or invalid.
pub fn message_from_v03_json(value: &Value) -> CompatResult<Message> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V03, "message", "expected JSON object"))?;

    if let Some(kind) = obj.get("kind").and_then(Value::as_str)
        && kind != "message"
    {
        return Err(CompatError::new(
            V03,
            "message.kind",
            format!("expected \"message\", got {kind:?}"),
        ));
    }

    let message_id = obj
        .get("messageId")
        .or_else(|| obj.get("message_id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CompatError::missing(V03, "message.messageId"))?;

    let role_str = obj
        .get("role")
        .and_then(Value::as_str)
        .ok_or_else(|| CompatError::missing(V03, "message.role"))?;
    let role = role_from_v03(role_str).ok_or_else(|| {
        CompatError::new(V03, "message.role", format!("invalid role: {role_str:?}"))
    })?;

    let parts_val = obj
        .get("parts")
        .or_else(|| obj.get("content"))
        .and_then(Value::as_array)
        .ok_or_else(|| CompatError::missing(V03, "message.parts"))?;
    let mut parts = Vec::with_capacity(parts_val.len());
    for p in parts_val {
        parts.push(part_from_v03_json(p)?);
    }

    let mut msg = Message::new(MessageId::new(message_id), role, parts);
    msg.context_id = obj
        .get("contextId")
        .or_else(|| obj.get("context_id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ContextId::new);
    msg.task_id = obj
        .get("taskId")
        .or_else(|| obj.get("task_id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(TaskId::new);
    msg.metadata = obj.get("metadata").cloned();
    msg.extensions = parse_string_vec(obj.get("extensions"), V03, "message.extensions")?;
    msg.reference_task_ids = parse_string_vec(
        obj.get("referenceTaskIds")
            .or_else(|| obj.get("reference_task_ids")),
        V03,
        "message.referenceTaskIds",
    )?
    .map(|v| v.into_iter().map(TaskId::new).collect());
    Ok(msg)
}

/// Converts a v1.0 [`Artifact`] into an A2A v0.3.0 JSON object.
#[must_use]
pub fn artifact_to_v03_json(artifact: &Artifact) -> Value {
    let mut obj = Map::new();
    obj.insert("artifactId".into(), Value::String(artifact.id.0.clone()));
    if let Some(ref name) = artifact.name {
        obj.insert("name".into(), Value::String(name.clone()));
    }
    if let Some(ref desc) = artifact.description {
        obj.insert("description".into(), Value::String(desc.clone()));
    }
    obj.insert(
        "parts".into(),
        Value::Array(artifact.parts.iter().map(part_to_v03_json).collect()),
    );
    if let Some(ref meta) = artifact.metadata {
        obj.insert("metadata".into(), meta.clone());
    }
    if let Some(ref exts) = artifact.extensions {
        obj.insert(
            "extensions".into(),
            Value::Array(exts.iter().cloned().map(Value::String).collect()),
        );
    }
    Value::Object(obj)
}

/// Converts an A2A v0.3.0 Artifact JSON value into a v1.0 [`Artifact`].
///
/// # Errors
///
/// Returns [`CompatError`] if required fields (`artifactId`, `parts`) are
/// missing or invalid.
pub fn artifact_from_v03_json(value: &Value) -> CompatResult<Artifact> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V03, "artifact", "expected JSON object"))?;
    let artifact_id = obj
        .get("artifactId")
        .or_else(|| obj.get("artifact_id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CompatError::missing(V03, "artifact.artifactId"))?;
    let parts_val = obj
        .get("parts")
        .and_then(Value::as_array)
        .ok_or_else(|| CompatError::missing(V03, "artifact.parts"))?;
    let mut parts = Vec::with_capacity(parts_val.len());
    for p in parts_val {
        parts.push(part_from_v03_json(p)?);
    }
    let mut artifact = Artifact::unchecked(ArtifactId::new(artifact_id), parts);
    artifact.name = obj.get("name").and_then(Value::as_str).map(str::to_owned);
    artifact.description = obj
        .get("description")
        .and_then(Value::as_str)
        .map(str::to_owned);
    artifact.metadata = obj.get("metadata").cloned();
    artifact.extensions = parse_string_vec(obj.get("extensions"), V03, "artifact.extensions")?;
    Ok(artifact)
}

/// Converts a v1.0 [`TaskStatus`] into an A2A v0.3.0 JSON object.
#[must_use]
pub fn task_status_to_v03_json(status: &TaskStatus) -> Value {
    let mut obj = Map::new();
    obj.insert(
        "state".into(),
        Value::String(task_state_to_v03(status.state).to_owned()),
    );
    if let Some(ref msg) = status.message {
        obj.insert("message".into(), message_to_v03_json(msg));
    }
    if let Some(ref ts) = status.timestamp {
        obj.insert("timestamp".into(), Value::String(ts.clone()));
    }
    Value::Object(obj)
}

/// Converts an A2A v0.3.0 `TaskStatus` JSON value into a v1.0 [`TaskStatus`].
///
/// # Errors
///
/// Returns [`CompatError`] if `state` is missing or unrecognized.
pub fn task_status_from_v03_json(value: &Value) -> CompatResult<TaskStatus> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V03, "status", "expected JSON object"))?;
    let state_str = obj
        .get("state")
        .and_then(Value::as_str)
        .ok_or_else(|| CompatError::missing(V03, "status.state"))?;
    let state = task_state_from_v03(state_str).ok_or_else(|| {
        CompatError::new(
            V03,
            "status.state",
            format!("invalid task state: {state_str:?}"),
        )
    })?;
    let mut status = TaskStatus::new(state);
    if let Some(msg_val) = obj.get("message").or_else(|| obj.get("update"))
        && !msg_val.is_null()
    {
        status.message = Some(message_from_v03_json(msg_val)?);
    }
    status.timestamp = obj
        .get("timestamp")
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok(status)
}

/// Converts a v1.0 [`Task`] into an A2A v0.3.0 JSON object (`kind: "task"`).
#[must_use]
pub fn task_to_v03_json(task: &Task) -> Value {
    let mut obj = Map::new();
    obj.insert("kind".into(), Value::String("task".into()));
    obj.insert("id".into(), Value::String(task.id.0.clone()));
    obj.insert("contextId".into(), Value::String(task.context_id.0.clone()));
    obj.insert("status".into(), task_status_to_v03_json(&task.status));
    if let Some(ref artifacts) = task.artifacts {
        obj.insert(
            "artifacts".into(),
            Value::Array(artifacts.iter().map(artifact_to_v03_json).collect()),
        );
    }
    if let Some(ref history) = task.history {
        obj.insert(
            "history".into(),
            Value::Array(history.iter().map(message_to_v03_json).collect()),
        );
    }
    if let Some(ref meta) = task.metadata {
        obj.insert("metadata".into(), meta.clone());
    }
    Value::Object(obj)
}

/// Converts an A2A v0.3.0 Task JSON value into a v1.0 [`Task`].
///
/// # Errors
///
/// Returns [`CompatError`] if required fields (`id`, `status`) are missing or
/// invalid.
pub fn task_from_v03_json(value: &Value) -> CompatResult<Task> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V03, "task", "expected JSON object"))?;
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CompatError::missing(V03, "task.id"))?;
    let context_id = obj
        .get("contextId")
        .or_else(|| obj.get("context_id"))
        .or_else(|| obj.get("sessionId"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let status_val = obj
        .get("status")
        .ok_or_else(|| CompatError::missing(V03, "task.status"))?;
    let status = task_status_from_v03_json(status_val)?;

    let mut task = Task::new(TaskId::new(id), ContextId::new(context_id), status);
    if let Some(arr) = obj.get("artifacts").and_then(Value::as_array) {
        let mut arts = Vec::with_capacity(arr.len());
        for a in arr {
            arts.push(artifact_from_v03_json(a)?);
        }
        task.artifacts = Some(arts);
    }
    if let Some(arr) = obj.get("history").and_then(Value::as_array) {
        let mut hist = Vec::with_capacity(arr.len());
        for m in arr {
            hist.push(message_from_v03_json(m)?);
        }
        task.history = Some(hist);
    }
    task.metadata = obj.get("metadata").cloned();
    Ok(task)
}

// ── SendMessageResponse & StreamResponse ──────────────────────────────────────

/// Converts a v1.0 [`SendMessageResponse`] into an unwrapped A2A v0.3.0
/// JSON-RPC result (`Task` with `"kind": "task"` or `Message` with `"kind": "message"`).
#[must_use]
pub fn send_response_to_v03_json(resp: &SendMessageResponse) -> Value {
    match resp {
        SendMessageResponse::Task(t) => task_to_v03_json(t),
        SendMessageResponse::Message(m) => message_to_v03_json(m),
    }
}

/// Converts an unwrapped A2A v0.3.0 JSON-RPC `message/send` result into a v1.0
/// [`SendMessageResponse`].
///
/// # Errors
///
/// Returns [`CompatError`] if the JSON cannot be recognized as either a `Task`
/// or a `Message`.
pub fn send_response_from_v03_json(value: &Value) -> CompatResult<SendMessageResponse> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V03, "sendMessageResponse", "expected JSON object"))?;

    match obj.get("kind").and_then(Value::as_str) {
        Some("task") => Ok(SendMessageResponse::Task(task_from_v03_json(value)?)),
        Some("message") => Ok(SendMessageResponse::Message(message_from_v03_json(value)?)),
        Some(other) => Err(CompatError::new(
            V03,
            "sendMessageResponse.kind",
            format!("expected \"task\" or \"message\", got {other:?}"),
        )),
        None => {
            if let Some(t) = obj.get("task").filter(|v| !v.is_null()) {
                Ok(SendMessageResponse::Task(task_from_v03_json(t)?))
            } else if let Some(m) = obj.get("message").filter(|v| !v.is_null()) {
                Ok(SendMessageResponse::Message(message_from_v03_json(m)?))
            } else if obj.contains_key("status") && obj.contains_key("id") {
                Ok(SendMessageResponse::Task(task_from_v03_json(value)?))
            } else if obj.contains_key("role") && obj.contains_key("parts") {
                Ok(SendMessageResponse::Message(message_from_v03_json(value)?))
            } else {
                Err(CompatError::new(
                    V03,
                    "sendMessageResponse",
                    "unable to distinguish task vs message (missing 'kind')",
                ))
            }
        }
    }
}

/// Converts a [`StreamResponse`] into a bare A2A v0.3.0 `Task` JSON payload
/// (`{"kind": "task", ...}`) for v0.3 push notification webhook delivery.
///
/// When `task_snapshot` is provided for the same task, its full state
/// (`artifacts`, `history`, `metadata`) is preserved while applying the
/// event's status or artifact update so every webhook delivery reflects the
/// current event as a complete v0.3 `Task`.
#[must_use]
pub fn stream_response_to_v03_task_json(
    event: &StreamResponse,
    task_snapshot: Option<&Task>,
) -> Value {
    match event {
        StreamResponse::Task(t) => task_to_v03_json(t),
        StreamResponse::StatusUpdate(ev) => {
            let mut task = task_snapshot
                .filter(|t| t.id == ev.task_id)
                .cloned()
                .unwrap_or_else(|| {
                    Task::new(ev.task_id.clone(), ev.context_id.clone(), ev.status.clone())
                });
            task.status = ev.status.clone();
            task_to_v03_json(&task)
        }
        StreamResponse::ArtifactUpdate(ev) => {
            let mut task = task_snapshot
                .filter(|t| t.id == ev.task_id)
                .cloned()
                .unwrap_or_else(|| {
                    Task::new(
                        ev.task_id.clone(),
                        ev.context_id.clone(),
                        TaskStatus::new(TaskState::Working),
                    )
                });
            let artifacts = task.artifacts.get_or_insert_with(Vec::new);
            if let Some(existing) = artifacts.iter_mut().find(|a| a.id == ev.artifact.id) {
                if ev.append != Some(true) && existing.parts.is_empty() {
                    *existing = ev.artifact.clone();
                }
            } else {
                artifacts.push(ev.artifact.clone());
            }
            task_to_v03_json(&task)
        }
        StreamResponse::Message(m) => {
            task_snapshot.map_or_else(|| message_to_v03_json(m), task_to_v03_json)
        }
        StreamResponse::MessageUpdate(ev) => {
            task_snapshot.map_or_else(|| message_to_v03_json(&ev.message), task_to_v03_json)
        }
        StreamResponse::Error(err) => serde_json::to_value(err).unwrap_or(Value::Null),
    }
}

/// Converts a v1.0 [`StreamResponse`] into an unwrapped A2A v0.3.0 JSON-RPC SSE
/// event object with `"kind"` discriminator and computed `"final"` boolean on
/// status updates.
#[must_use]
pub fn stream_response_to_v03_json(event: &StreamResponse) -> Value {
    match event {
        StreamResponse::Task(t) => task_to_v03_json(t),
        StreamResponse::Message(m) => message_to_v03_json(m),
        StreamResponse::StatusUpdate(ev) => {
            let mut obj = Map::new();
            obj.insert("kind".into(), Value::String("status-update".into()));
            obj.insert("taskId".into(), Value::String(ev.task_id.0.clone()));
            obj.insert("contextId".into(), Value::String(ev.context_id.0.clone()));
            obj.insert("status".into(), task_status_to_v03_json(&ev.status));
            obj.insert(
                "final".into(),
                Value::Bool(is_v0_final_state(ev.status.state)),
            );
            if let Some(ref meta) = ev.metadata {
                obj.insert("metadata".into(), meta.clone());
            }
            Value::Object(obj)
        }
        StreamResponse::ArtifactUpdate(ev) => {
            let mut obj = Map::new();
            obj.insert("kind".into(), Value::String("artifact-update".into()));
            obj.insert("taskId".into(), Value::String(ev.task_id.0.clone()));
            obj.insert("contextId".into(), Value::String(ev.context_id.0.clone()));
            obj.insert("artifact".into(), artifact_to_v03_json(&ev.artifact));
            if let Some(append) = ev.append {
                obj.insert("append".into(), Value::Bool(append));
            }
            if let Some(last_chunk) = ev.last_chunk {
                obj.insert("lastChunk".into(), Value::Bool(last_chunk));
            }
            if let Some(ref meta) = ev.metadata {
                obj.insert("metadata".into(), meta.clone());
            }
            Value::Object(obj)
        }
        // v1.1-only stream variants are filtered out before reaching v0.3
        // streams; degrade gracefully if invoked directly.
        StreamResponse::MessageUpdate(ev) => message_to_v03_json(&ev.message),
        StreamResponse::Error(err) => serde_json::to_value(err).unwrap_or(Value::Null),
    }
}

/// Converts an A2A v0.3.0 JSON-RPC SSE event object into a v1.0 [`StreamResponse`].
///
/// # Errors
///
/// Returns [`CompatError`] if the event object is malformed or has an unknown
/// `"kind"`.
pub fn stream_response_from_v03_json(value: &Value) -> CompatResult<StreamResponse> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V03, "streamResponse", "expected JSON object"))?;

    match obj.get("kind").and_then(Value::as_str) {
        Some("task") => Ok(StreamResponse::Task(task_from_v03_json(value)?)),
        Some("message") => Ok(StreamResponse::Message(message_from_v03_json(value)?)),
        Some("status-update") => {
            let task_id = obj
                .get("taskId")
                .or_else(|| obj.get("task_id"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| CompatError::missing(V03, "statusUpdate.taskId"))?;
            let context_id = obj
                .get("contextId")
                .or_else(|| obj.get("context_id"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let status_val = obj
                .get("status")
                .ok_or_else(|| CompatError::missing(V03, "statusUpdate.status"))?;
            let status = task_status_from_v03_json(status_val)?;
            let mut ev = TaskStatusUpdateEvent::new(
                TaskId::new(task_id),
                ContextId::new(context_id),
                status,
            );
            ev.metadata = obj.get("metadata").cloned();
            Ok(StreamResponse::StatusUpdate(ev))
        }
        Some("artifact-update") => {
            let task_id = obj
                .get("taskId")
                .or_else(|| obj.get("task_id"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| CompatError::missing(V03, "artifactUpdate.taskId"))?;
            let context_id = obj
                .get("contextId")
                .or_else(|| obj.get("context_id"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let artifact_val = obj
                .get("artifact")
                .ok_or_else(|| CompatError::missing(V03, "artifactUpdate.artifact"))?;
            let artifact = artifact_from_v03_json(artifact_val)?;
            let mut ev = TaskArtifactUpdateEvent::new(
                TaskId::new(task_id),
                ContextId::new(context_id),
                artifact,
            );
            ev.append = obj.get("append").and_then(Value::as_bool);
            ev.last_chunk = obj
                .get("lastChunk")
                .or_else(|| obj.get("last_chunk"))
                .and_then(Value::as_bool);
            ev.metadata = obj.get("metadata").cloned();
            Ok(StreamResponse::ArtifactUpdate(ev))
        }
        Some(other) => Err(CompatError::new(
            V03,
            "streamResponse.kind",
            format!("unsupported stream event kind: {other:?}"),
        )),
        None => {
            // Fall back to ProtoJSON wrapped union if peer omitted `kind`.
            if let Some(t) = obj.get("task").filter(|v| !v.is_null()) {
                Ok(StreamResponse::Task(task_from_v03_json(t)?))
            } else if let Some(m) = obj.get("message").filter(|v| !v.is_null()) {
                Ok(StreamResponse::Message(message_from_v03_json(m)?))
            } else if let Some(su) = obj
                .get("statusUpdate")
                .filter(|v| !v.is_null())
                .or_else(|| obj.get("status_update").filter(|v| !v.is_null()))
            {
                let mut patched = su.as_object().cloned().unwrap_or_default();
                patched.insert("kind".into(), Value::String("status-update".into()));
                stream_response_from_v03_json(&Value::Object(patched))
            } else if let Some(au) = obj
                .get("artifactUpdate")
                .filter(|v| !v.is_null())
                .or_else(|| obj.get("artifact_update").filter(|v| !v.is_null()))
            {
                let mut patched = au.as_object().cloned().unwrap_or_default();
                patched.insert("kind".into(), Value::String("artifact-update".into()));
                stream_response_from_v03_json(&Value::Object(patched))
            } else {
                Err(CompatError::missing(V03, "streamResponse.kind"))
            }
        }
    }
}

// ── Push notification configs ─────────────────────────────────────────────────

/// Converts a v1.0 [`AuthenticationInfo`] into v0.3.0 `PushNotificationAuthenticationInfo`.
#[must_use]
pub fn auth_info_to_v03_json(auth: &AuthenticationInfo) -> Value {
    let mut obj = Map::new();
    let schemes = if auth.scheme.is_empty() {
        Vec::new()
    } else {
        vec![Value::String(auth.scheme.clone())]
    };
    obj.insert("schemes".into(), Value::Array(schemes));
    if let Some(ref creds) = auth.credentials {
        obj.insert("credentials".into(), Value::String(creds.clone()));
    }
    Value::Object(obj)
}

/// Converts a v0.3.0 `PushNotificationAuthenticationInfo` into a v1.0 [`AuthenticationInfo`].
///
/// # Errors
///
/// Returns [`CompatError`] if the JSON object is invalid or has no scheme.
pub fn auth_info_from_v03_json(value: &Value) -> CompatResult<AuthenticationInfo> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V03, "authentication", "expected JSON object"))?;
    let scheme = if let Some(arr) = obj.get("schemes").and_then(Value::as_array) {
        arr.iter()
            .filter_map(Value::as_str)
            .find(|s| !s.is_empty())
            .ok_or_else(|| {
                CompatError::new(
                    V03,
                    "authentication.schemes",
                    "schemes must contain at least one non-empty scheme",
                )
            })?
            .to_owned()
    } else if let Some(s) = obj.get("scheme").and_then(Value::as_str) {
        s.to_owned()
    } else {
        return Err(CompatError::missing(V03, "authentication.schemes"));
    };
    let mut auth = AuthenticationInfo::new(scheme);
    auth.credentials = obj
        .get("credentials")
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok(auth)
}

/// Converts a v1.0 [`TaskPushNotificationConfig`] into the v0.3.0 inner
/// `PushNotificationConfig` JSON object (`{id?, url, token?, authentication?}`).
#[must_use]
pub fn push_config_inner_to_v03_json(cfg: &TaskPushNotificationConfig) -> Value {
    let mut inner = Map::new();
    if let Some(ref id) = cfg.id {
        inner.insert("id".into(), Value::String(id.clone()));
    }
    inner.insert("url".into(), Value::String(cfg.url.clone()));
    if let Some(ref token) = cfg.token {
        inner.insert("token".into(), Value::String(token.clone()));
    }
    if let Some(ref auth) = cfg.authentication {
        inner.insert("authentication".into(), auth_info_to_v03_json(auth));
    }
    Value::Object(inner)
}

/// Converts a v1.0 [`TaskPushNotificationConfig`] into the v0.3.0 nested
/// `TaskPushNotificationConfig` JSON object (`{taskId, pushNotificationConfig}`).
#[must_use]
pub fn push_config_to_v03_json(cfg: &TaskPushNotificationConfig) -> Value {
    json!({
        "taskId": cfg.task_id.as_deref().unwrap_or(""),
        "pushNotificationConfig": push_config_inner_to_v03_json(cfg),
    })
}

/// Converts a v0.3.0 inner `PushNotificationConfig` object into a v1.0
/// [`TaskPushNotificationConfig`] with optional `task_id`.
///
/// # Errors
///
/// Returns [`CompatError`] if `url` is missing or `authentication` is malformed.
pub fn push_config_inner_from_v03_json(
    value: &Value,
    task_id: Option<String>,
) -> CompatResult<TaskPushNotificationConfig> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V03, "pushNotificationConfig", "expected JSON object"))?;
    let url = obj
        .get("url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CompatError::missing(V03, "pushNotificationConfig.url"))?;
    let mut cfg = TaskPushNotificationConfig::new("", url);
    cfg.task_id = task_id;
    cfg.id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    cfg.token = obj
        .get("token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if let Some(auth_val) = obj.get("authentication")
        && !auth_val.is_null()
        && auth_val.as_object().is_some_and(|m| !m.is_empty())
    {
        cfg.authentication = Some(auth_info_from_v03_json(auth_val)?);
    }
    Ok(cfg)
}

/// Converts a v0.3.0 nested `TaskPushNotificationConfig` JSON object
/// (`{taskId, pushNotificationConfig}`) into a v1.0 [`TaskPushNotificationConfig`].
///
/// # Errors
///
/// Returns [`CompatError`] if `taskId` or `pushNotificationConfig` is missing
/// or invalid.
pub fn push_config_from_v03_json(value: &Value) -> CompatResult<TaskPushNotificationConfig> {
    let obj = value.as_object().ok_or_else(|| {
        CompatError::new(V03, "taskPushNotificationConfig", "expected JSON object")
    })?;
    let task_id = obj
        .get("taskId")
        .or_else(|| obj.get("task_id"))
        .or_else(|| obj.get("id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let inner = obj
        .get("pushNotificationConfig")
        .or_else(|| obj.get("push_notification_config"))
        .ok_or_else(|| CompatError::missing(V03, "pushNotificationConfig"))?;
    push_config_inner_from_v03_json(inner, task_id)
}

// ── Request parameter translators (JSON-RPC) ──────────────────────────────────

/// Converts v0.3.0 `MessageSendParams` JSON into v1.0 [`MessageSendParams`].
///
/// Translates `configuration.blocking` to `configuration.return_immediately`
/// (negated) and `configuration.pushNotificationConfig` to
/// `configuration.task_push_notification_config`.
///
/// # Errors
///
/// Returns [`CompatError`] if `message` or `configuration` is malformed.
pub fn send_params_from_v03_json(value: &Value) -> CompatResult<MessageSendParams> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V03, "params", "expected JSON object"))?;
    let msg_val = obj
        .get("message")
        .ok_or_else(|| CompatError::missing(V03, "params.message"))?;
    let message = message_from_v03_json(msg_val)?;

    let mut params = MessageSendParams::new(message);
    params.metadata = obj.get("metadata").cloned();

    if let Some(cfg_val) = obj.get("configuration")
        && !cfg_val.is_null()
    {
        let cfg_obj = cfg_val
            .as_object()
            .ok_or_else(|| CompatError::new(V03, "params.configuration", "expected JSON object"))?;
        let mut cfg = SendMessageConfiguration::default();
        if let Some(modes) = parse_string_vec(
            cfg_obj
                .get("acceptedOutputModes")
                .or_else(|| cfg_obj.get("accepted_output_modes")),
            V03,
            "configuration.acceptedOutputModes",
        )? {
            cfg.accepted_output_modes = modes;
        }
        if let Some(hl) = cfg_obj
            .get("historyLength")
            .or_else(|| cfg_obj.get("history_length"))
            && !hl.is_null()
        {
            let n = hl.as_u64().ok_or_else(|| {
                CompatError::new(
                    V03,
                    "configuration.historyLength",
                    "expected non-negative integer",
                )
            })?;
            cfg.history_length = Some(u32::try_from(n).map_err(|_| {
                CompatError::new(V03, "configuration.historyLength", "integer out of range")
            })?);
        }
        if let Some(blocking) = cfg_obj.get("blocking").and_then(Value::as_bool) {
            cfg.return_immediately = Some(!blocking);
        }
        if let Some(push) = cfg_obj
            .get("pushNotificationConfig")
            .or_else(|| cfg_obj.get("pushNotification"))
            .or_else(|| cfg_obj.get("push_notification"))
            && !push.is_null()
        {
            cfg.task_push_notification_config = Some(push_config_inner_from_v03_json(push, None)?);
        }
        params.configuration = Some(cfg);
    }

    Ok(params)
}

/// Converts v1.0 [`MessageSendParams`] into A2A v0.3.0 JSON-RPC params.
#[must_use]
pub fn send_params_to_v03_json(params: &MessageSendParams) -> Value {
    let mut obj = Map::new();
    if let Some(ref msg) = params.message {
        obj.insert("message".into(), message_to_v03_json(msg));
    }
    if let Some(ref cfg) = params.configuration {
        let mut cfg_obj = Map::new();
        if !cfg.accepted_output_modes.is_empty() {
            cfg_obj.insert(
                "acceptedOutputModes".into(),
                Value::Array(
                    cfg.accepted_output_modes
                        .iter()
                        .cloned()
                        .map(Value::String)
                        .collect(),
                ),
            );
        }
        if let Some(hl) = cfg.history_length {
            cfg_obj.insert("historyLength".into(), Value::from(hl));
        }
        if let Some(ret_imm) = cfg.return_immediately {
            cfg_obj.insert("blocking".into(), Value::Bool(!ret_imm));
        }
        if let Some(ref push) = cfg.task_push_notification_config {
            cfg_obj.insert(
                "pushNotificationConfig".into(),
                push_config_inner_to_v03_json(push),
            );
        }
        if !cfg_obj.is_empty() {
            obj.insert("configuration".into(), Value::Object(cfg_obj));
        }
    }
    if let Some(ref meta) = params.metadata {
        obj.insert("metadata".into(), meta.clone());
    }
    Value::Object(obj)
}

/// Converts v0.3.0 `TaskQueryParams` JSON (`tasks/get`) into v1.0 [`TaskQueryParams`].
///
/// # Errors
///
/// Returns [`CompatError`] if `id` is missing or `historyLength` is invalid.
pub fn task_query_params_from_v03_json(value: &Value) -> CompatResult<TaskQueryParams> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V03, "params", "expected JSON object"))?;
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CompatError::missing(V03, "params.id"))?;
    let mut params = TaskQueryParams::new(id);
    if let Some(hl) = obj
        .get("historyLength")
        .or_else(|| obj.get("history_length"))
        && !hl.is_null()
    {
        let n = hl.as_u64().ok_or_else(|| {
            CompatError::new(V03, "params.historyLength", "expected non-negative integer")
        })?;
        params.history_length =
            Some(u32::try_from(n).map_err(|_| {
                CompatError::new(V03, "params.historyLength", "integer out of range")
            })?);
    }
    Ok(params)
}

/// Converts v0.3.0 `TaskIdParams` JSON (`tasks/cancel`) into v1.0 [`CancelTaskParams`].
///
/// # Errors
///
/// Returns [`CompatError`] if `id` is missing.
pub fn cancel_params_from_v03_json(value: &Value) -> CompatResult<CancelTaskParams> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V03, "params", "expected JSON object"))?;
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CompatError::missing(V03, "params.id"))?;
    let mut params = CancelTaskParams::new(id);
    params.metadata = obj.get("metadata").cloned();
    Ok(params)
}

/// Converts v0.3.0 `TaskIdParams` JSON (`tasks/resubscribe`) into v1.0 [`TaskIdParams`].
///
/// # Errors
///
/// Returns [`CompatError`] if `id` is missing.
pub fn resubscribe_params_from_v03_json(value: &Value) -> CompatResult<TaskIdParams> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V03, "params", "expected JSON object"))?;
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CompatError::missing(V03, "params.id"))?;
    Ok(TaskIdParams::new(id))
}

/// Converts v0.3.0 `GetTaskPushNotificationConfigParams` JSON into v1.0 [`GetPushConfigParams`].
///
/// # Errors
///
/// Returns [`CompatError`] if `id` is missing.
pub fn get_push_params_from_v03_json(value: &Value) -> CompatResult<GetPushConfigParams> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V03, "params", "expected JSON object"))?;
    let task_id = obj
        .get("id")
        .or_else(|| obj.get("taskId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CompatError::missing(V03, "params.id"))?;
    // v0.3 `GetTaskPushNotificationConfigParams.pushNotificationConfigId` is
    // optional; when omitted, leave `id` empty so the server dispatcher
    // resolves the task's configured webhook via the single-config fallback.
    let config_id = obj
        .get("pushNotificationConfigId")
        .or_else(|| obj.get("push_notification_config_id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("");
    Ok(GetPushConfigParams::new(task_id, config_id))
}

/// Converts v0.3.0 `ListTaskPushNotificationConfigParams` JSON into v1.0
/// [`ListPushConfigsParams`].
///
/// # Errors
///
/// Returns [`CompatError`] if `id` is missing.
pub fn list_push_params_from_v03_json(value: &Value) -> CompatResult<ListPushConfigsParams> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V03, "params", "expected JSON object"))?;
    let task_id = obj
        .get("id")
        .or_else(|| obj.get("taskId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CompatError::missing(V03, "params.id"))?;
    Ok(ListPushConfigsParams::new(task_id))
}

/// Converts v0.3.0 `DeleteTaskPushNotificationConfigParams` JSON into v1.0
/// [`DeletePushConfigParams`].
///
/// # Errors
///
/// Returns [`CompatError`] if `id` or `pushNotificationConfigId` is missing.
pub fn delete_push_params_from_v03_json(value: &Value) -> CompatResult<DeletePushConfigParams> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V03, "params", "expected JSON object"))?;
    let task_id = obj
        .get("id")
        .or_else(|| obj.get("taskId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CompatError::missing(V03, "params.id"))?;
    let config_id = obj
        .get("pushNotificationConfigId")
        .or_else(|| obj.get("push_notification_config_id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CompatError::missing(V03, "params.pushNotificationConfigId"))?;
    Ok(DeletePushConfigParams::new(task_id, config_id))
}

/// Converts a v1.0 [`ListPushConfigsResponse`] into a v0.3.0 JSON array of
/// `TaskPushNotificationConfig` objects.
#[must_use]
pub fn list_push_response_to_v03_json(resp: &ListPushConfigsResponse) -> Value {
    Value::Array(resp.configs.iter().map(push_config_to_v03_json).collect())
}

// ── High-level client JSON-RPC translation helpers ────────────────────────────

/// Translates an outbound v1.0 JSON-RPC call `(method, params)` into its A2A
/// v0.3.0 wire `(method, params)`.
///
/// # Errors
///
/// Returns [`CompatError`] if `method` has no v0.3.0 JSON-RPC equivalent (such
/// as `ListTasks`) or `params` cannot be converted.
pub fn encode_jsonrpc_request(method: &str, params: &Value) -> CompatResult<(&'static str, Value)> {
    let wire_method = v1_method_to_v03(method).ok_or_else(|| {
        CompatError::new(
            V03,
            "method",
            format!("method {method:?} is not supported in A2A v0.3 JSON-RPC"),
        )
    })?;

    let wire_params = match method {
        "SendMessage" | "SendStreamingMessage" => {
            let parsed: MessageSendParams = serde_json::from_value(params.clone())
                .map_err(|e| CompatError::new(V03, "params", e.to_string()))?;
            send_params_to_v03_json(&parsed)
        }
        "GetTask" => {
            let parsed: TaskQueryParams = serde_json::from_value(params.clone())
                .map_err(|e| CompatError::new(V03, "params", e.to_string()))?;
            let mut m = Map::new();
            m.insert("id".into(), Value::String(parsed.id));
            if let Some(hl) = parsed.history_length {
                m.insert("historyLength".into(), Value::from(hl));
            }
            Value::Object(m)
        }
        "CancelTask" => {
            let parsed: CancelTaskParams = serde_json::from_value(params.clone())
                .map_err(|e| CompatError::new(V03, "params", e.to_string()))?;
            let mut m = Map::new();
            m.insert("id".into(), Value::String(parsed.id));
            if let Some(meta) = parsed.metadata {
                m.insert("metadata".into(), meta);
            }
            Value::Object(m)
        }
        "SubscribeToTask" => {
            let parsed: TaskIdParams = serde_json::from_value(params.clone())
                .map_err(|e| CompatError::new(V03, "params", e.to_string()))?;
            json!({ "id": parsed.id })
        }
        "CreateTaskPushNotificationConfig" => {
            let cfg: TaskPushNotificationConfig = serde_json::from_value(params.clone())
                .map_err(|e| CompatError::new(V03, "params", e.to_string()))?;
            push_config_to_v03_json(&cfg)
        }
        "GetTaskPushNotificationConfig" => {
            let parsed: GetPushConfigParams = serde_json::from_value(params.clone())
                .map_err(|e| CompatError::new(V03, "params", e.to_string()))?;
            let mut m = Map::new();
            m.insert("id".into(), Value::String(parsed.task_id));
            if !parsed.id.is_empty() {
                m.insert("pushNotificationConfigId".into(), Value::String(parsed.id));
            }
            Value::Object(m)
        }
        "ListTaskPushNotificationConfigs" => {
            let parsed: ListPushConfigsParams = serde_json::from_value(params.clone())
                .map_err(|e| CompatError::new(V03, "params", e.to_string()))?;
            json!({ "id": parsed.task_id })
        }
        "DeleteTaskPushNotificationConfig" => {
            let parsed: DeletePushConfigParams = serde_json::from_value(params.clone())
                .map_err(|e| CompatError::new(V03, "params", e.to_string()))?;
            json!({
                "id": parsed.task_id,
                "pushNotificationConfigId": parsed.id,
            })
        }
        "GetExtendedAgentCard" => json!({}),
        _ => params.clone(),
    };

    Ok((wire_method, wire_params))
}

/// Translates an inbound A2A v0.3.0 JSON-RPC `result` value for `v1_method`
/// into the canonical A2A v1.0 JSON response value.
///
/// # Errors
///
/// Returns [`CompatError`] if the v0.3.0 result payload is malformed.
pub fn decode_jsonrpc_response(v1_method: &str, v03_result: &Value) -> CompatResult<Value> {
    match v1_method {
        "SendMessage" => {
            let resp = send_response_from_v03_json(v03_result)?;
            serde_json::to_value(resp)
                .map_err(|e| CompatError::new(V03, "sendMessageResponse", e.to_string()))
        }
        "GetTask" | "CancelTask" => {
            let task = task_from_v03_json(v03_result)?;
            serde_json::to_value(task).map_err(|e| CompatError::new(V03, "task", e.to_string()))
        }
        "CreateTaskPushNotificationConfig" | "GetTaskPushNotificationConfig" => {
            let cfg = push_config_from_v03_json(v03_result)?;
            serde_json::to_value(cfg)
                .map_err(|e| CompatError::new(V03, "pushNotificationConfig", e.to_string()))
        }
        "ListTaskPushNotificationConfigs" => {
            let items = if let Some(arr) = v03_result.as_array() {
                arr.as_slice()
            } else if let Some(arr) = v03_result.get("configs").and_then(Value::as_array) {
                arr.as_slice()
            } else {
                return Err(CompatError::new(
                    V03,
                    "listPushConfigsResponse",
                    "expected JSON array of push notification configs",
                ));
            };
            let mut configs = Vec::with_capacity(items.len());
            for item in items {
                configs.push(push_config_from_v03_json(item)?);
            }
            let resp = ListPushConfigsResponse::new(configs);
            serde_json::to_value(resp)
                .map_err(|e| CompatError::new(V03, "listPushConfigsResponse", e.to_string()))
        }
        "DeleteTaskPushNotificationConfig" => Ok(json!({})),
        "GetExtendedAgentCard" => {
            let card = agent_card_from_v03_json(v03_result)?;
            serde_json::to_value(card)
                .map_err(|e| CompatError::new(V03, "agentCard", e.to_string()))
        }
        _ => Ok(v03_result.clone()),
    }
}

/// Translates an inbound A2A v0.3.0 JSON-RPC SSE `result` payload into a
/// canonical A2A v1.0 [`StreamResponse`] JSON value.
///
/// # Errors
///
/// Returns [`CompatError`] if the event is malformed.
pub fn decode_jsonrpc_stream_event(v03_event: &Value) -> CompatResult<Value> {
    let ev = stream_response_from_v03_json(v03_event)?;
    serde_json::to_value(ev).map_err(|e| CompatError::new(V03, "streamResponse", e.to_string()))
}

pub(crate) fn parse_string_vec(
    val: Option<&Value>,
    version: ProtocolVersion,
    field: &'static str,
) -> CompatResult<Option<Vec<String>>> {
    let Some(v) = val else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    let arr = v
        .as_array()
        .ok_or_else(|| CompatError::new(version, field, "expected JSON array of strings"))?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item
            .as_str()
            .ok_or_else(|| CompatError::new(version, field, "expected string element"))?;
        out.push(s.to_owned());
    }
    Ok(Some(out))
}
