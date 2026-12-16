// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A2A `v0.3.0` HTTP+JSON / REST (`/v1/...`) `ProtoJSON` translators.
//!
//! In A2A `v0.3.0`, the REST binding is defined via `google.api.http`
//! annotations on `a2a.v1.A2AService` (`proto/a2a_v03/a2a.proto`):
//!
//! | Operation | HTTP verb | Path |
//! |---|---|---|
//! | `SendMessage` | `POST` | `/v1/message:send` |
//! | `SendStreamingMessage` | `POST` | `/v1/message:stream` |
//! | `GetTask` | `GET` | `/v1/tasks/{id}` |
//! | `ListTasks` | `GET` | `/v1/tasks` |
//! | `CancelTask` | `POST` | `/v1/tasks/{id}:cancel` |
//! | `SubscribeToTask` | `GET` / `POST` | `/v1/tasks/{id}:subscribe` |
//! | `CreateTaskPushNotificationConfig` | `POST` | `/v1/tasks/{id}/pushNotificationConfigs` |
//! | `GetTaskPushNotificationConfig` | `GET` | `/v1/tasks/{id}/pushNotificationConfigs/{configId}` |
//! | `ListTaskPushNotificationConfigs` | `GET` | `/v1/tasks/{id}/pushNotificationConfigs` |
//! | `DeleteTaskPushNotificationConfig` | `DELETE` | `/v1/tasks/{id}/pushNotificationConfigs/{configId}` |
//! | `GetExtendedAgentCard` | `GET` | `/v1/card` |
//!
//! Payloads follow `ProtoJSON` for `a2a.v1` (`message.content`, `ROLE_*`,
//! `TASK_STATE_*`, `file_with_uri`/`file_with_bytes`/`mime_type`,
//! `data: {"data": {...}}`, `{"task": ...}` / `{"message": ...}` wrappers).
//! Decoders accept both `camelCase` and `snake_case` field names as required
//! by `ProtoJSON`.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bytes::Bytes;
use serde_json::{Map, Value, json};

use crate::ProtocolVersion;
use crate::artifact::{Artifact, ArtifactId};
use crate::compat::v03::{
    agent_card_from_v03_json, agent_card_to_v03_json, auth_info_to_v03_json, parse_string_vec,
    push_config_inner_from_v03_json, push_config_inner_to_v03_json, role_from_v03,
    task_state_from_v03,
};
use crate::compat::{CompatError, CompatResult, is_v0_final_state};
use crate::events::{StreamResponse, TaskArtifactUpdateEvent, TaskStatusUpdateEvent};
use crate::message::{Message, MessageId, MessageRole, Part, PartContent};
use crate::params::{MessageSendParams, SendMessageConfiguration};
use crate::push::TaskPushNotificationConfig;
use crate::responses::{ListPushConfigsResponse, SendMessageResponse, TaskListResponse};
use crate::task::{ContextId, Task, TaskId, TaskState, TaskStatus};

const V03: ProtocolVersion = ProtocolVersion::V0_3;

/// Encodes a [`TaskState`] as its `a2a.v1` protobuf enum name.
#[must_use]
pub const fn proto_task_state(state: TaskState) -> &'static str {
    match state {
        TaskState::Unspecified => "TASK_STATE_UNSPECIFIED",
        TaskState::Submitted => "TASK_STATE_SUBMITTED",
        TaskState::Working => "TASK_STATE_WORKING",
        TaskState::Completed => "TASK_STATE_COMPLETED",
        TaskState::Failed => "TASK_STATE_FAILED",
        TaskState::Canceled => "TASK_STATE_CANCELLED",
        TaskState::InputRequired => "TASK_STATE_INPUT_REQUIRED",
        TaskState::Rejected => "TASK_STATE_REJECTED",
        TaskState::AuthRequired => "TASK_STATE_AUTH_REQUIRED",
    }
}

/// Encodes a [`MessageRole`] as its `a2a.v1` protobuf enum name.
#[must_use]
pub const fn proto_role(role: MessageRole) -> &'static str {
    match role {
        MessageRole::Unspecified => "ROLE_UNSPECIFIED",
        MessageRole::User => "ROLE_USER",
        MessageRole::Agent => "ROLE_AGENT",
    }
}

/// Converts a v1.0 [`Part`] to `a2a.v1` REST `ProtoJSON`.
#[must_use]
pub fn part_to_rest_json(part: &Part) -> Value {
    let mut obj = Map::new();
    match &part.content {
        PartContent::Text(text) => {
            obj.insert("text".into(), Value::String(text.clone()));
        }
        PartContent::Raw(raw) => {
            let mut f = Map::new();
            f.insert("file_with_bytes".into(), Value::String(BASE64.encode(raw)));
            if let Some(ref mime) = part.media_type {
                f.insert("mime_type".into(), Value::String(mime.clone()));
            }
            obj.insert("file".into(), Value::Object(f));
        }
        PartContent::Url(uri) => {
            let mut f = Map::new();
            f.insert("file_with_uri".into(), Value::String(uri.clone()));
            if let Some(ref mime) = part.media_type {
                f.insert("mime_type".into(), Value::String(mime.clone()));
            }
            obj.insert("file".into(), Value::Object(f));
        }
        PartContent::Data(data) => {
            let inner = match data {
                Value::Object(_) => data.clone(),
                other => json!({ "value": other }),
            };
            obj.insert("data".into(), json!({ "data": inner }));
        }
    }
    Value::Object(obj)
}

/// Parses an `a2a.v1` REST `ProtoJSON` (or v0.3 JSON-RPC `kind`-tagged) Part into
/// a v1.0 [`Part`].
///
/// # Errors
///
/// Returns [`CompatError`] if the part payload is malformed.
pub fn part_from_rest_json(value: &Value) -> CompatResult<Part> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V03, "part", "expected JSON object"))?;

    if obj.contains_key("kind") || obj.contains_key("type") {
        return super::part_from_v03_json(value);
    }

    let metadata = obj.get("metadata").cloned();
    if let Some(text) = obj.get("text").and_then(Value::as_str) {
        let mut p = Part::text(text);
        p.metadata = metadata;
        return Ok(p);
    }
    if let Some(file) = obj.get("file").and_then(Value::as_object) {
        let mime = file
            .get("mime_type")
            .or_else(|| file.get("mimeType"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let name = file
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let mut part = if let Some(b64) = file
            .get("file_with_bytes")
            .or_else(|| file.get("fileWithBytes"))
            .or_else(|| file.get("bytes"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            let bytes = BASE64.decode(b64).map_err(|e| {
                CompatError::new(
                    V03,
                    "part.file.file_with_bytes",
                    format!("invalid base64: {e}"),
                )
            })?;
            Part::raw(Bytes::from(bytes))
        } else if let Some(uri) = file
            .get("file_with_uri")
            .or_else(|| file.get("fileWithUri"))
            .or_else(|| file.get("uri"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            Part::url(uri)
        } else {
            return Err(CompatError::new(
                V03,
                "part.file",
                "file part must include file_with_uri or file_with_bytes",
            ));
        };
        part.media_type = mime;
        part.filename = name;
        part.metadata = metadata;
        return Ok(part);
    }
    if let Some(data_val) = obj.get("data").filter(|v| !v.is_null()) {
        let inner = data_val
            .as_object()
            .and_then(|m| {
                if m.len() == 1 && m.contains_key("data") {
                    m.get("data")
                } else {
                    None
                }
            })
            .unwrap_or(data_val);
        let mut p = Part::data(inner.clone());
        p.metadata = metadata;
        return Ok(p);
    }
    Err(CompatError::new(
        V03,
        "part",
        "part must contain one of text, file, or data",
    ))
}

/// Converts a v1.0 [`Message`] into `a2a.v1` REST `ProtoJSON`.
#[must_use]
pub fn message_to_rest_json(msg: &Message) -> Value {
    let mut obj = Map::new();
    obj.insert("message_id".into(), Value::String(msg.id.0.clone()));
    if let Some(ref ctx) = msg.context_id {
        obj.insert("context_id".into(), Value::String(ctx.0.clone()));
    }
    if let Some(ref tid) = msg.task_id {
        obj.insert("task_id".into(), Value::String(tid.0.clone()));
    }
    obj.insert(
        "role".into(),
        Value::String(proto_role(msg.role).to_owned()),
    );
    obj.insert(
        "content".into(),
        Value::Array(msg.parts.iter().map(part_to_rest_json).collect()),
    );
    if let Some(ref meta) = msg.metadata {
        obj.insert("metadata".into(), meta.clone());
    }
    if let Some(ref exts) = msg.extensions {
        obj.insert(
            "extensions".into(),
            Value::Array(exts.iter().cloned().map(Value::String).collect()),
        );
    }
    Value::Object(obj)
}

/// Parses an `a2a.v1` REST `ProtoJSON` message into a v1.0 [`Message`].
///
/// # Errors
///
/// Returns [`CompatError`] if required fields (`message_id`, `role`, `content`)
/// are missing or invalid.
pub fn message_from_rest_json(value: &Value) -> CompatResult<Message> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V03, "message", "expected JSON object"))?;
    let message_id = obj
        .get("message_id")
        .or_else(|| obj.get("messageId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CompatError::missing(V03, "message.message_id"))?;
    let role_str = obj
        .get("role")
        .and_then(Value::as_str)
        .ok_or_else(|| CompatError::missing(V03, "message.role"))?;
    let role = role_from_v03(role_str).ok_or_else(|| {
        CompatError::new(V03, "message.role", format!("invalid role: {role_str:?}"))
    })?;
    let parts_val = obj
        .get("content")
        .or_else(|| obj.get("parts"))
        .and_then(Value::as_array)
        .ok_or_else(|| CompatError::missing(V03, "message.content"))?;
    let mut parts = Vec::with_capacity(parts_val.len());
    for p in parts_val {
        parts.push(part_from_rest_json(p)?);
    }
    let mut msg = Message::new(MessageId::new(message_id), role, parts);
    msg.context_id = obj
        .get("context_id")
        .or_else(|| obj.get("contextId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ContextId::new);
    msg.task_id = obj
        .get("task_id")
        .or_else(|| obj.get("taskId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(TaskId::new);
    msg.metadata = obj.get("metadata").cloned();
    msg.extensions = parse_string_vec(obj.get("extensions"), V03, "message.extensions")?;
    Ok(msg)
}

/// Converts a v1.0 [`Artifact`] into `a2a.v1` REST `ProtoJSON`.
#[must_use]
pub fn artifact_to_rest_json(artifact: &Artifact) -> Value {
    let mut obj = Map::new();
    obj.insert("artifact_id".into(), Value::String(artifact.id.0.clone()));
    if let Some(ref name) = artifact.name {
        obj.insert("name".into(), Value::String(name.clone()));
    }
    if let Some(ref desc) = artifact.description {
        obj.insert("description".into(), Value::String(desc.clone()));
    }
    obj.insert(
        "parts".into(),
        Value::Array(artifact.parts.iter().map(part_to_rest_json).collect()),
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

/// Parses an `a2a.v1` REST `ProtoJSON` artifact into a v1.0 [`Artifact`].
///
/// # Errors
///
/// Returns [`CompatError`] if required fields are missing or invalid.
pub fn artifact_from_rest_json(value: &Value) -> CompatResult<Artifact> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V03, "artifact", "expected JSON object"))?;
    let id = obj
        .get("artifact_id")
        .or_else(|| obj.get("artifactId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CompatError::missing(V03, "artifact.artifact_id"))?;
    let parts_val = obj
        .get("parts")
        .and_then(Value::as_array)
        .ok_or_else(|| CompatError::missing(V03, "artifact.parts"))?;
    let mut parts = Vec::with_capacity(parts_val.len());
    for p in parts_val {
        parts.push(part_from_rest_json(p)?);
    }
    let mut art = Artifact::unchecked(ArtifactId::new(id), parts);
    art.name = obj.get("name").and_then(Value::as_str).map(str::to_owned);
    art.description = obj
        .get("description")
        .and_then(Value::as_str)
        .map(str::to_owned);
    art.metadata = obj.get("metadata").cloned();
    art.extensions = parse_string_vec(obj.get("extensions"), V03, "artifact.extensions")?;
    Ok(art)
}

/// Converts a v1.0 [`TaskStatus`] into `a2a.v1` REST `ProtoJSON`.
#[must_use]
pub fn task_status_to_rest_json(status: &TaskStatus) -> Value {
    let mut obj = Map::new();
    obj.insert(
        "state".into(),
        Value::String(proto_task_state(status.state).to_owned()),
    );
    if let Some(ref msg) = status.message {
        obj.insert("message".into(), message_to_rest_json(msg));
    }
    if let Some(ref ts) = status.timestamp {
        obj.insert("timestamp".into(), Value::String(ts.clone()));
    }
    Value::Object(obj)
}

/// Parses an `a2a.v1` REST `ProtoJSON` task status into a v1.0 [`TaskStatus`].
///
/// # Errors
///
/// Returns [`CompatError`] if `state` is missing or unrecognized.
pub fn task_status_from_rest_json(value: &Value) -> CompatResult<TaskStatus> {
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
        status.message = Some(message_from_rest_json(msg_val)?);
    }
    status.timestamp = obj
        .get("timestamp")
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok(status)
}

/// Converts a v1.0 [`Task`] into `a2a.v1` REST `ProtoJSON`.
#[must_use]
pub fn task_to_rest_json(task: &Task) -> Value {
    let mut obj = Map::new();
    obj.insert("id".into(), Value::String(task.id.0.clone()));
    obj.insert(
        "context_id".into(),
        Value::String(task.context_id.0.clone()),
    );
    obj.insert("status".into(), task_status_to_rest_json(&task.status));
    if let Some(ref artifacts) = task.artifacts {
        obj.insert(
            "artifacts".into(),
            Value::Array(artifacts.iter().map(artifact_to_rest_json).collect()),
        );
    }
    if let Some(ref history) = task.history {
        obj.insert(
            "history".into(),
            Value::Array(history.iter().map(message_to_rest_json).collect()),
        );
    }
    if let Some(ref meta) = task.metadata {
        obj.insert("metadata".into(), meta.clone());
    }
    Value::Object(obj)
}

/// Parses an `a2a.v1` REST `ProtoJSON` task into a v1.0 [`Task`].
///
/// # Errors
///
/// Returns [`CompatError`] if required fields are missing or invalid.
pub fn task_from_rest_json(value: &Value) -> CompatResult<Task> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V03, "task", "expected JSON object"))?;
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CompatError::missing(V03, "task.id"))?;
    let context_id = obj
        .get("context_id")
        .or_else(|| obj.get("contextId"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let status_val = obj
        .get("status")
        .ok_or_else(|| CompatError::missing(V03, "task.status"))?;
    let status = task_status_from_rest_json(status_val)?;
    let mut task = Task::new(TaskId::new(id), ContextId::new(context_id), status);
    if let Some(arr) = obj.get("artifacts").and_then(Value::as_array) {
        let mut arts = Vec::with_capacity(arr.len());
        for a in arr {
            arts.push(artifact_from_rest_json(a)?);
        }
        task.artifacts = Some(arts);
    }
    if let Some(arr) = obj.get("history").and_then(Value::as_array) {
        let mut hist = Vec::with_capacity(arr.len());
        for m in arr {
            hist.push(message_from_rest_json(m)?);
        }
        task.history = Some(hist);
    }
    task.metadata = obj.get("metadata").cloned();
    Ok(task)
}

/// Converts a v1.0 [`SendMessageResponse`] into `a2a.v1` REST `ProtoJSON`
/// (`{"task": ...}` or `{"message": ...}`).
#[must_use]
pub fn send_response_to_rest_json(resp: &SendMessageResponse) -> Value {
    match resp {
        SendMessageResponse::Task(t) => json!({ "task": task_to_rest_json(t) }),
        SendMessageResponse::Message(m) => json!({ "message": message_to_rest_json(m) }),
    }
}

/// Parses an `a2a.v1` REST `ProtoJSON` `SendMessageResponse` into a v1.0
/// [`SendMessageResponse`].
///
/// # Errors
///
/// Returns [`CompatError`] if neither `task` nor `message` is present.
pub fn send_response_from_rest_json(value: &Value) -> CompatResult<SendMessageResponse> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V03, "sendMessageResponse", "expected JSON object"))?;
    if let Some(t) = obj.get("task").filter(|v| !v.is_null()) {
        Ok(SendMessageResponse::Task(task_from_rest_json(t)?))
    } else if let Some(m) = obj.get("message").filter(|v| !v.is_null()) {
        Ok(SendMessageResponse::Message(message_from_rest_json(m)?))
    } else if obj.contains_key("status") && obj.contains_key("id") {
        Ok(SendMessageResponse::Task(task_from_rest_json(value)?))
    } else if obj.contains_key("role") && (obj.contains_key("content") || obj.contains_key("parts"))
    {
        Ok(SendMessageResponse::Message(message_from_rest_json(value)?))
    } else {
        Err(CompatError::new(
            V03,
            "sendMessageResponse",
            "expected 'task' or 'message' wrapper",
        ))
    }
}

/// Converts a v1.0 [`StreamResponse`] into `a2a.v1` REST `ProtoJSON` SSE frame
/// (`{"task": ...}` / `{"message": ...}` / `{"statusUpdate": ...}` / `{"artifactUpdate": ...}`).
#[must_use]
pub fn stream_response_to_rest_json(event: &StreamResponse) -> Value {
    match event {
        StreamResponse::Task(t) => json!({ "task": task_to_rest_json(t) }),
        StreamResponse::Message(m) => json!({ "message": message_to_rest_json(m) }),
        StreamResponse::StatusUpdate(ev) => {
            let mut inner = Map::new();
            inner.insert("task_id".into(), Value::String(ev.task_id.0.clone()));
            inner.insert("context_id".into(), Value::String(ev.context_id.0.clone()));
            inner.insert("status".into(), task_status_to_rest_json(&ev.status));
            inner.insert(
                "final".into(),
                Value::Bool(is_v0_final_state(ev.status.state)),
            );
            if let Some(ref meta) = ev.metadata {
                inner.insert("metadata".into(), meta.clone());
            }
            json!({ "statusUpdate": Value::Object(inner) })
        }
        StreamResponse::ArtifactUpdate(ev) => {
            let mut inner = Map::new();
            inner.insert("task_id".into(), Value::String(ev.task_id.0.clone()));
            inner.insert("context_id".into(), Value::String(ev.context_id.0.clone()));
            inner.insert("artifact".into(), artifact_to_rest_json(&ev.artifact));
            if let Some(append) = ev.append {
                inner.insert("append".into(), Value::Bool(append));
            }
            if let Some(last_chunk) = ev.last_chunk {
                inner.insert("last_chunk".into(), Value::Bool(last_chunk));
            }
            if let Some(ref meta) = ev.metadata {
                inner.insert("metadata".into(), meta.clone());
            }
            json!({ "artifactUpdate": Value::Object(inner) })
        }
        // v1.1-only stream variants are filtered out before reaching v0.3
        // streams; degrade gracefully if invoked directly.
        StreamResponse::MessageUpdate(ev) => {
            json!({ "message": message_to_rest_json(&ev.message) })
        }
        StreamResponse::Error(err) => {
            json!({ "error": serde_json::to_value(err).unwrap_or(Value::Null) })
        }
    }
}

/// Parses an `a2a.v1` REST `ProtoJSON` SSE frame into a v1.0 [`StreamResponse`].
///
/// # Errors
///
/// Returns [`CompatError`] if the event cannot be parsed.
pub fn stream_response_from_rest_json(value: &Value) -> CompatResult<StreamResponse> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V03, "streamResponse", "expected JSON object"))?;
    if obj.get("kind").is_some_and(Value::is_string) {
        return super::stream_response_from_v03_json(value);
    }
    if let Some(t) = obj.get("task").filter(|v| !v.is_null()) {
        return Ok(StreamResponse::Task(task_from_rest_json(t)?));
    }
    if let Some(m) = obj.get("message").filter(|v| !v.is_null()) {
        return Ok(StreamResponse::Message(message_from_rest_json(m)?));
    }
    if let Some(su) = obj
        .get("statusUpdate")
        .filter(|v| !v.is_null())
        .or_else(|| obj.get("status_update").filter(|v| !v.is_null()))
    {
        let su_obj = su
            .as_object()
            .ok_or_else(|| CompatError::new(V03, "statusUpdate", "expected JSON object"))?;
        let task_id = su_obj
            .get("task_id")
            .or_else(|| su_obj.get("taskId"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| CompatError::missing(V03, "statusUpdate.task_id"))?;
        let context_id = su_obj
            .get("context_id")
            .or_else(|| su_obj.get("contextId"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let status_val = su_obj
            .get("status")
            .ok_or_else(|| CompatError::missing(V03, "statusUpdate.status"))?;
        let status = task_status_from_rest_json(status_val)?;
        let mut ev =
            TaskStatusUpdateEvent::new(TaskId::new(task_id), ContextId::new(context_id), status);
        ev.metadata = su_obj.get("metadata").cloned();
        return Ok(StreamResponse::StatusUpdate(ev));
    }
    if let Some(au) = obj
        .get("artifactUpdate")
        .filter(|v| !v.is_null())
        .or_else(|| obj.get("artifact_update").filter(|v| !v.is_null()))
    {
        let au_obj = au
            .as_object()
            .ok_or_else(|| CompatError::new(V03, "artifactUpdate", "expected JSON object"))?;
        let task_id = au_obj
            .get("task_id")
            .or_else(|| au_obj.get("taskId"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| CompatError::missing(V03, "artifactUpdate.task_id"))?;
        let context_id = au_obj
            .get("context_id")
            .or_else(|| au_obj.get("contextId"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let artifact_val = au_obj
            .get("artifact")
            .ok_or_else(|| CompatError::missing(V03, "artifactUpdate.artifact"))?;
        let artifact = artifact_from_rest_json(artifact_val)?;
        let mut ev = TaskArtifactUpdateEvent::new(
            TaskId::new(task_id),
            ContextId::new(context_id),
            artifact,
        );
        ev.append = au_obj.get("append").and_then(Value::as_bool);
        ev.last_chunk = au_obj
            .get("last_chunk")
            .or_else(|| au_obj.get("lastChunk"))
            .and_then(Value::as_bool);
        ev.metadata = au_obj.get("metadata").cloned();
        return Ok(StreamResponse::ArtifactUpdate(ev));
    }
    Err(CompatError::new(
        V03,
        "streamResponse",
        "expected task, message, statusUpdate, or artifactUpdate",
    ))
}

/// Converts a v0.3.0 REST `POST /v1/message:send` or `/v1/message:stream`
/// request body into v1.0 [`MessageSendParams`].
///
/// # Errors
///
/// Returns [`CompatError`] if the body is missing `message` or has invalid fields.
pub fn send_params_from_rest_json(value: &Value) -> CompatResult<MessageSendParams> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V03, "sendMessageRequest", "expected JSON object"))?;
    let msg_val = obj
        .get("message")
        .or_else(|| obj.get("request"))
        .ok_or_else(|| CompatError::missing(V03, "sendMessageRequest.message"))?;
    let message = message_from_rest_json(msg_val)?;
    let mut params = MessageSendParams::new(message);
    params.metadata = obj.get("metadata").cloned();
    if let Some(cfg_val) = obj.get("configuration")
        && !cfg_val.is_null()
    {
        let cfg_obj = cfg_val
            .as_object()
            .ok_or_else(|| CompatError::new(V03, "configuration", "expected JSON object"))?;
        let mut cfg = SendMessageConfiguration::default();
        if let Some(modes) = parse_string_vec(
            cfg_obj
                .get("accepted_output_modes")
                .or_else(|| cfg_obj.get("acceptedOutputModes")),
            V03,
            "configuration.accepted_output_modes",
        )? {
            cfg.accepted_output_modes = modes;
        }
        if let Some(hl) = cfg_obj
            .get("history_length")
            .or_else(|| cfg_obj.get("historyLength"))
            && !hl.is_null()
        {
            let n = hl.as_u64().ok_or_else(|| {
                CompatError::new(
                    V03,
                    "configuration.history_length",
                    "expected non-negative integer",
                )
            })?;
            cfg.history_length = Some(u32::try_from(n).map_err(|_| {
                CompatError::new(V03, "configuration.history_length", "integer out of range")
            })?);
        }
        if let Some(blocking) = cfg_obj.get("blocking").and_then(Value::as_bool) {
            cfg.return_immediately = Some(!blocking);
        }
        if let Some(push) = cfg_obj
            .get("push_notification")
            .or_else(|| cfg_obj.get("pushNotification"))
            .or_else(|| cfg_obj.get("pushNotificationConfig"))
            && !push.is_null()
        {
            cfg.task_push_notification_config = Some(push_config_inner_from_v03_json(push, None)?);
        }
        params.configuration = Some(cfg);
    }
    Ok(params)
}

/// Converts v1.0 [`MessageSendParams`] into an `a2a.v1` REST `ProtoJSON` request body.
///
/// Proto3 `SendMessageConfiguration.blocking` defaults to `false` when omitted,
/// whereas v1.0 defaults to blocking (`return_immediately == false`). This
/// encoder therefore always emits `configuration.blocking` explicitly (`true`
/// unless `return_immediately == Some(true)`).
#[must_use]
pub fn send_params_to_rest_json(params: &MessageSendParams) -> Value {
    let mut obj = Map::new();
    if let Some(ref msg) = params.message {
        obj.insert("message".into(), message_to_rest_json(msg));
    }
    let mut cfg_obj = Map::new();
    let blocking = params
        .configuration
        .as_ref()
        .and_then(|c| c.return_immediately)
        .is_none_or(|ret_imm| !ret_imm);
    cfg_obj.insert("blocking".into(), Value::Bool(blocking));
    if let Some(ref cfg) = params.configuration {
        if !cfg.accepted_output_modes.is_empty() {
            cfg_obj.insert(
                "accepted_output_modes".into(),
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
            cfg_obj.insert("history_length".into(), Value::from(hl));
        }
        if let Some(ref push) = cfg.task_push_notification_config {
            cfg_obj.insert(
                "push_notification".into(),
                push_config_inner_to_v03_json(push),
            );
        }
    }
    obj.insert("configuration".into(), Value::Object(cfg_obj));
    if let Some(ref meta) = params.metadata {
        obj.insert("metadata".into(), meta.clone());
    }
    Value::Object(obj)
}

/// Parses a v0.3.0 REST `POST /v1/tasks/{id}/pushNotificationConfigs` request
/// body into a v1.0 [`TaskPushNotificationConfig`].
///
/// Accepts both the proto `CreateTaskPushNotificationConfigRequest` envelope
/// (`{parent, config_id, config: {name, push_notification_config: {...}}}`),
/// the `TaskPushNotificationConfig` body (`{name, push_notification_config: {...}}`),
/// and a direct `PushNotificationConfig` body (`{id, url, token, authentication}`).
///
/// # Errors
///
/// Returns [`CompatError`] if `url` is missing or authentication is malformed.
pub fn create_push_config_from_rest_json(
    value: &Value,
    task_id: &str,
) -> CompatResult<TaskPushNotificationConfig> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V03, "pushNotificationConfig", "expected JSON object"))?;

    // Unwrap `{config: {name, push_notification_config}}` if present.
    let top_config_id = obj
        .get("config_id")
        .or_else(|| obj.get("configId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let candidate = obj.get("config").unwrap_or(value);
    let cand_obj = candidate
        .as_object()
        .ok_or_else(|| CompatError::new(V03, "config", "expected JSON object"))?;

    let name_config_id = cand_obj
        .get("name")
        .and_then(Value::as_str)
        .and_then(parse_config_id_from_resource_name);

    let inner = cand_obj
        .get("push_notification_config")
        .or_else(|| cand_obj.get("pushNotificationConfig"))
        .unwrap_or(candidate);

    let mut cfg = push_config_inner_from_v03_json(inner, Some(task_id.to_owned()))?;
    if cfg.id.is_none() {
        cfg.id = top_config_id.or(name_config_id);
    }
    Ok(cfg)
}

/// Converts a v1.0 [`TaskPushNotificationConfig`] into an `a2a.v1` REST
/// `ProtoJSON` `TaskPushNotificationConfig` (`{name, pushNotificationConfig}`).
#[must_use]
pub fn push_config_to_rest_json(cfg: &TaskPushNotificationConfig) -> Value {
    let task_id = cfg.task_id.as_deref().unwrap_or("");
    let config_id = cfg.id.as_deref().unwrap_or("");
    let name = if task_id.is_empty() {
        String::new()
    } else if config_id.is_empty() {
        format!("tasks/{task_id}/pushNotificationConfigs/default")
    } else {
        format!("tasks/{task_id}/pushNotificationConfigs/{config_id}")
    };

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

    json!({
        "name": name,
        "pushNotificationConfig": Value::Object(inner),
    })
}

/// Parses an `a2a.v1` REST `ProtoJSON` `TaskPushNotificationConfig` response
/// into a v1.0 [`TaskPushNotificationConfig`].
///
/// # Errors
///
/// Returns [`CompatError`] if the response object is malformed.
pub fn push_config_from_rest_json(
    value: &Value,
    fallback_task_id: Option<&str>,
) -> CompatResult<TaskPushNotificationConfig> {
    let outer = value.as_object().ok_or_else(|| {
        CompatError::new(V03, "taskPushNotificationConfig", "expected JSON object")
    })?;
    // `POST /v1/tasks/{id}/pushNotificationConfigs` sends
    // `{ parent?, config_id?, config: { name?, push_notification_config: {...} } }`,
    // whereas responses and direct objects send `{ name?, push_notification_config: {...} }`.
    let outer_parent_task = outer
        .get("parent")
        .and_then(Value::as_str)
        .map(|p| {
            let trimmed = p.trim_start_matches('/');
            trimmed
                .strip_prefix("tasks/")
                .or_else(|| trimmed.strip_prefix("task/"))
                .unwrap_or(trimmed)
        })
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let outer_config_id = outer
        .get("config_id")
        .or_else(|| outer.get("configId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let cfg_obj_val = outer.get("config").unwrap_or(value);
    let obj = cfg_obj_val.as_object().ok_or_else(|| {
        CompatError::new(
            V03,
            "taskPushNotificationConfig.config",
            "expected JSON object",
        )
    })?;
    let (name_task, name_cfg) = obj
        .get("name")
        .and_then(Value::as_str)
        .map_or((None, None), parse_task_and_config_from_resource_name);

    let task_id = obj
        .get("taskId")
        .or_else(|| obj.get("task_id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or(name_task)
        .or(outer_parent_task)
        .or_else(|| fallback_task_id.map(str::to_owned));

    let inner = obj
        .get("push_notification_config")
        .or_else(|| obj.get("pushNotificationConfig"))
        .unwrap_or(cfg_obj_val);
    let mut cfg = push_config_inner_from_v03_json(inner, task_id)?;
    if cfg.id.is_none() {
        cfg.id = name_cfg.or(outer_config_id);
    }
    Ok(cfg)
}

/// Converts a v1.0 [`ListPushConfigsResponse`] into an `a2a.v1` REST `ProtoJSON`
/// `ListTaskPushNotificationConfigResponse` (`{configs, next_page_token?}`).
#[must_use]
pub fn list_push_response_to_rest_json(resp: &ListPushConfigsResponse) -> Value {
    let mut obj = Map::new();
    obj.insert(
        "configs".into(),
        Value::Array(resp.configs.iter().map(push_config_to_rest_json).collect()),
    );
    if let Some(ref token) = resp.next_page_token
        && !token.is_empty()
    {
        obj.insert("next_page_token".into(), Value::String(token.clone()));
    }
    Value::Object(obj)
}

/// Converts a v1.0 [`TaskListResponse`] into an `a2a.v1` REST `ProtoJSON` list
/// response (`{tasks, next_page_token?}`).
#[must_use]
pub fn task_list_to_rest_json(resp: &TaskListResponse) -> Value {
    let mut obj = Map::new();
    obj.insert(
        "tasks".into(),
        Value::Array(resp.tasks.iter().map(task_to_rest_json).collect()),
    );
    if !resp.next_page_token.is_empty() {
        obj.insert(
            "next_page_token".into(),
            Value::String(resp.next_page_token.clone()),
        );
    }
    obj.insert("page_size".into(), Value::from(resp.page_size));
    obj.insert("total_size".into(), Value::from(resp.total_size));
    Value::Object(obj)
}

/// Translates an outbound v1.0 REST response value from v0.3.0 REST `ProtoJSON`
/// into canonical v1.0 JSON for client deserialization.
///
/// # Errors
///
/// Returns [`CompatError`] if the response payload cannot be parsed.
pub fn decode_rest_response(
    v1_method: &str,
    v03_body: &Value,
    fallback_task_id: Option<&str>,
) -> CompatResult<Value> {
    match v1_method {
        "SendMessage" => {
            let resp = send_response_from_rest_json(v03_body)?;
            serde_json::to_value(resp)
                .map_err(|e| CompatError::new(V03, "sendMessageResponse", e.to_string()))
        }
        "GetTask" | "CancelTask" => {
            let task = task_from_rest_json(v03_body)?;
            serde_json::to_value(task).map_err(|e| CompatError::new(V03, "task", e.to_string()))
        }
        "ListTasks" => {
            let tasks_val = v03_body
                .get("tasks")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            let mut tasks = Vec::with_capacity(tasks_val.len());
            for t in tasks_val {
                tasks.push(task_from_rest_json(t)?);
            }
            let next_page_token = v03_body
                .get("next_page_token")
                .or_else(|| v03_body.get("nextPageToken"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let mut resp = TaskListResponse::new(tasks);
            resp.next_page_token = next_page_token;
            serde_json::to_value(resp)
                .map_err(|e| CompatError::new(V03, "taskListResponse", e.to_string()))
        }
        "CreateTaskPushNotificationConfig" | "GetTaskPushNotificationConfig" => {
            let cfg = push_config_from_rest_json(v03_body, fallback_task_id)?;
            serde_json::to_value(cfg)
                .map_err(|e| CompatError::new(V03, "pushNotificationConfig", e.to_string()))
        }
        "ListTaskPushNotificationConfigs" => {
            let items = v03_body
                .get("configs")
                .and_then(Value::as_array)
                .or_else(|| v03_body.as_array())
                .map_or(&[][..], Vec::as_slice);
            let mut configs = Vec::with_capacity(items.len());
            for item in items {
                configs.push(push_config_from_rest_json(item, fallback_task_id)?);
            }
            let mut resp = ListPushConfigsResponse::new(configs);
            resp.next_page_token = v03_body
                .get("next_page_token")
                .or_else(|| v03_body.get("nextPageToken"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            serde_json::to_value(resp)
                .map_err(|e| CompatError::new(V03, "listPushConfigsResponse", e.to_string()))
        }
        "DeleteTaskPushNotificationConfig" => Ok(json!({})),
        "GetExtendedAgentCard" => {
            let card = agent_card_from_v03_json(v03_body)?;
            serde_json::to_value(card)
                .map_err(|e| CompatError::new(V03, "agentCard", e.to_string()))
        }
        _ => Ok(v03_body.clone()),
    }
}

/// Converts a v1.0 [`TaskPushNotificationConfig`] into a v0.3.0 REST
/// `CreateTaskPushNotificationConfigRequest` body.
#[must_use]
pub fn create_push_config_to_rest_json(cfg: &TaskPushNotificationConfig) -> Value {
    let task_id = cfg.task_id.as_deref().unwrap_or("");
    let config_id = cfg
        .id
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("default");
    json!({
        "parent": format!("tasks/{task_id}"),
        "config_id": config_id,
        "config": push_config_to_rest_json(cfg),
    })
}

/// Re-export card serialization helper for REST `/v1/card` handlers.
#[must_use]
pub fn card_to_rest_json(card: &crate::agent_card::AgentCard) -> Value {
    agent_card_to_v03_json(card)
}

/// Extracts `(task_id, config_id)` from `tasks/{task_id}/pushNotificationConfigs/{config_id}`.
pub(crate) fn parse_task_and_config_from_resource_name(
    name: &str,
) -> (Option<String>, Option<String>) {
    let parts: Vec<&str> = name.trim_start_matches('/').split('/').collect();
    if parts.len() == 4
        && (parts[0] == "tasks" || parts[0] == "task")
        && parts[2] == "pushNotificationConfigs"
    {
        let tid = (!parts[1].is_empty()).then(|| parts[1].to_owned());
        let cid = (!parts[3].is_empty()).then(|| parts[3].to_owned());
        return (tid, cid);
    }
    (None, None)
}

fn parse_config_id_from_resource_name(name: &str) -> Option<String> {
    parse_task_and_config_from_resource_name(name).1
}
