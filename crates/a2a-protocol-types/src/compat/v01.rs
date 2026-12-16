// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Thin A2A `v0.1.0` client compatibility shim.
//!
//! Translates canonical A2A v1.0 client operations to and from the original
//! A2A `v0.1.0` JSON-RPC wire format (`A2A-v0.1.0/specification/json/a2a.json`):
//!
//! - JSON-RPC methods: `tasks/send`, `tasks/sendSubscribe`, `tasks/get`,
//!   `tasks/cancel`, `tasks/resubscribe`, `tasks/pushNotification/set`,
//!   `tasks/pushNotification/get`
//! - `Part.type` (`"text" | "file" | "data"`) instead of `Part.kind`
//! - `TaskSendParams { id, sessionId, message, pushNotification, historyLength, metadata }`
//! - `Task.sessionId` instead of `Task.contextId`
//! - `TaskStatusUpdateEvent` and `TaskArtifactUpdateEvent` keyed by `id` (with
//!   `append`/`lastChunk` on `artifact`)
//! - `AgentCard.authentication { schemes, credentials }` folded into
//!   `securitySchemes` and `securityRequirements`, and `url` folded into
//!   `supportedInterfaces` with `protocolVersion: "0.1"`

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::{Map, Value, json};

use crate::ProtocolVersion;
use crate::agent_card::AgentCard;
use crate::artifact::{Artifact, ArtifactId};
use crate::compat::v03::{
    auth_info_to_v03_json, part_from_v0_json, push_config_inner_from_v03_json, role_from_v03,
    role_to_v03, task_state_from_v03,
};
use crate::compat::{CompatError, CompatResult};
use crate::events::{StreamResponse, TaskArtifactUpdateEvent, TaskStatusUpdateEvent};
use crate::message::{Message, MessageId, Part, PartContent};
use crate::params::{
    CancelTaskParams, GetPushConfigParams, MessageSendParams, TaskIdParams, TaskQueryParams,
};
use crate::push::TaskPushNotificationConfig;
use crate::responses::SendMessageResponse;
use crate::task::{ContextId, Task, TaskId, TaskStatus};

const V01: ProtocolVersion = ProtocolVersion::V0_1;

/// Maps a canonical v1.0 method name to its A2A `v0.1.0` JSON-RPC method name.
///
/// Returns `None` for operations introduced after `v0.1.0` (`ListTasks`,
/// `ListTaskPushNotificationConfigs`, `DeleteTaskPushNotificationConfig`,
/// `GetExtendedAgentCard`).
#[must_use]
pub fn v1_method_to_v01(method: &str) -> Option<&'static str> {
    match method {
        "SendMessage" => Some("tasks/send"),
        "SendStreamingMessage" => Some("tasks/sendSubscribe"),
        "GetTask" => Some("tasks/get"),
        "CancelTask" => Some("tasks/cancel"),
        "SubscribeToTask" => Some("tasks/resubscribe"),
        "CreateTaskPushNotificationConfig" => Some("tasks/pushNotification/set"),
        "GetTaskPushNotificationConfig" => Some("tasks/pushNotification/get"),
        _ => None,
    }
}

/// Converts a v1.0 [`Part`] into an A2A `v0.1.0` Part JSON object tagged by
/// `"type": "text" | "file" | "data"`.
#[must_use]
pub fn part_to_v01_json(part: &Part) -> Value {
    let mut obj = Map::new();
    match &part.content {
        PartContent::Text(text) => {
            obj.insert("type".into(), Value::String("text".into()));
            obj.insert("text".into(), Value::String(text.clone()));
        }
        PartContent::Raw(raw) => {
            obj.insert("type".into(), Value::String("file".into()));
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
            obj.insert("type".into(), Value::String("file".into()));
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
            obj.insert("type".into(), Value::String("data".into()));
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

/// Converts a v1.0 [`Message`] into an A2A `v0.1.0` Message JSON object
/// (`{role, parts, metadata?}`).
#[must_use]
pub fn message_to_v01_json(msg: &Message) -> Value {
    let mut obj = Map::new();
    obj.insert(
        "role".into(),
        Value::String(role_to_v03(msg.role).to_owned()),
    );
    obj.insert(
        "parts".into(),
        Value::Array(msg.parts.iter().map(part_to_v01_json).collect()),
    );
    if let Some(ref meta) = msg.metadata {
        obj.insert("metadata".into(), meta.clone());
    }
    Value::Object(obj)
}

/// Parses an A2A `v0.1.0` Message JSON object into a v1.0 [`Message`].
///
/// Synthesizes a deterministic placeholder `messageId` when `v0.1.0` omits it.
///
/// # Errors
///
/// Returns [`CompatError`] if `role` or `parts` is missing or invalid.
pub fn message_from_v01_json(value: &Value, fallback_id: &str) -> CompatResult<Message> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V01, "message", "expected JSON object"))?;
    let role_str = obj
        .get("role")
        .and_then(Value::as_str)
        .ok_or_else(|| CompatError::missing(V01, "message.role"))?;
    let role = role_from_v03(role_str).ok_or_else(|| {
        CompatError::new(V01, "message.role", format!("invalid role: {role_str:?}"))
    })?;
    let parts_val = obj
        .get("parts")
        .and_then(Value::as_array)
        .ok_or_else(|| CompatError::missing(V01, "message.parts"))?;
    let mut parts = Vec::with_capacity(parts_val.len());
    for p in parts_val {
        parts.push(part_from_v0_json(p, V01)?);
    }
    let id = obj
        .get("messageId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_id);
    let mut msg = Message::new(MessageId::new(id), role, parts);
    msg.metadata = obj.get("metadata").cloned();
    Ok(msg)
}

/// Parses an A2A `v0.1.0` Artifact JSON object (where `artifactId` is absent
/// and `index` is used instead) into a v1.0 [`Artifact`], returning
/// `(artifact, append, last_chunk)`.
///
/// # Errors
///
/// Returns [`CompatError`] if `parts` is missing or malformed.
pub fn artifact_from_v01_json(
    value: &Value,
    fallback_index: usize,
) -> CompatResult<(Artifact, Option<bool>, Option<bool>)> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V01, "artifact", "expected JSON object"))?;
    let parts_val = obj
        .get("parts")
        .and_then(Value::as_array)
        .ok_or_else(|| CompatError::missing(V01, "artifact.parts"))?;
    let mut parts = Vec::with_capacity(parts_val.len());
    for p in parts_val {
        parts.push(part_from_v0_json(p, V01)?);
    }
    let id = obj
        .get("artifactId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            obj.get("index")
                .and_then(Value::as_i64)
                .map(|i| format!("artifact-{i}"))
        })
        .unwrap_or_else(|| format!("artifact-{fallback_index}"));
    let mut art = Artifact::unchecked(ArtifactId::new(id), parts);
    art.name = obj.get("name").and_then(Value::as_str).map(str::to_owned);
    art.description = obj
        .get("description")
        .and_then(Value::as_str)
        .map(str::to_owned);
    art.metadata = obj.get("metadata").cloned();
    let append = obj.get("append").and_then(Value::as_bool);
    let last_chunk = obj.get("lastChunk").and_then(Value::as_bool);
    Ok((art, append, last_chunk))
}

/// Parses an A2A `v0.1.0` `TaskStatus` JSON object into a v1.0 [`TaskStatus`].
///
/// # Errors
///
/// Returns [`CompatError`] if `state` is missing or invalid.
pub fn task_status_from_v01_json(value: &Value, task_id: &str) -> CompatResult<TaskStatus> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V01, "status", "expected JSON object"))?;
    let state_str = obj
        .get("state")
        .and_then(Value::as_str)
        .ok_or_else(|| CompatError::missing(V01, "status.state"))?;
    let state = task_state_from_v03(state_str).ok_or_else(|| {
        CompatError::new(
            V01,
            "status.state",
            format!("invalid task state: {state_str:?}"),
        )
    })?;
    let mut status = TaskStatus::new(state);
    if let Some(msg_val) = obj.get("message")
        && !msg_val.is_null()
    {
        status.message = Some(message_from_v01_json(
            msg_val,
            &format!("{task_id}-status"),
        )?);
    }
    status.timestamp = obj
        .get("timestamp")
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok(status)
}

/// Parses an A2A `v0.1.0` Task JSON object (`sessionId` → `contextId`) into a
/// v1.0 [`Task`].
///
/// # Errors
///
/// Returns [`CompatError`] if `id` or `status` is missing or malformed.
pub fn task_from_v01_json(value: &Value) -> CompatResult<Task> {
    let obj = value
        .as_object()
        .ok_or_else(|| CompatError::new(V01, "task", "expected JSON object"))?;
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CompatError::missing(V01, "task.id"))?;
    let session_id = obj
        .get("sessionId")
        .or_else(|| obj.get("contextId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(id);
    let status_val = obj
        .get("status")
        .ok_or_else(|| CompatError::missing(V01, "task.status"))?;
    let status = task_status_from_v01_json(status_val, id)?;
    let mut task = Task::new(TaskId::new(id), ContextId::new(session_id), status);
    if let Some(arr) = obj.get("artifacts").and_then(Value::as_array) {
        let mut arts = Vec::with_capacity(arr.len());
        for (idx, a) in arr.iter().enumerate() {
            arts.push(artifact_from_v01_json(a, idx)?.0);
        }
        task.artifacts = Some(arts);
    }
    if let Some(arr) = obj.get("history").and_then(Value::as_array) {
        let mut hist = Vec::with_capacity(arr.len());
        for (idx, m) in arr.iter().enumerate() {
            hist.push(message_from_v01_json(m, &format!("{id}-hist-{idx}"))?);
        }
        task.history = Some(hist);
    }
    task.metadata = obj.get("metadata").cloned();
    Ok(task)
}

/// Parses an A2A `v0.1.0` JSON Agent Card (with `authentication: {schemes, credentials}`,
/// no `protocolVersion`, and optional `description`/`tags`/`defaultInputModes`)
/// into a canonical v1.0 [`AgentCard`].
///
/// # Errors
///
/// Returns [`CompatError`] if the JSON cannot be normalized into a valid
/// [`AgentCard`].
pub fn agent_card_from_v01_json(value: &Value) -> CompatResult<AgentCard> {
    let mut upgraded = value.clone();
    upgrade_v01_card_value(&mut upgraded);
    serde_json::from_value(upgraded).map_err(|e| CompatError::new(V01, "agentCard", e.to_string()))
}

/// Normalizes an A2A `v0.1.0` Agent Card JSON value in place into v1.0 shape.
pub fn upgrade_v01_card_value(card: &mut Value) {
    let Some(obj) = card.as_object_mut() else {
        return;
    };

    // v0.1.0 `description` was optional; v1.0 requires a non-empty string.
    let missing_desc = card_str_empty(obj.get("description"));
    if missing_desc {
        let fallback = obj
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("A2A v0.1 agent")
            .to_owned();
        obj.insert("description".into(), Value::String(fallback));
    }

    // v0.1.0 `defaultInputModes` / `defaultOutputModes` defaulted to `["text/plain"]`.
    for mode_key in ["defaultInputModes", "defaultOutputModes"] {
        let missing_modes = obj
            .get(mode_key)
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty);
        if missing_modes {
            obj.insert(mode_key.into(), json!(["text/plain"]));
        }
    }

    // Fold `url` into `supportedInterfaces` tagged with `0.1`.
    let has_interfaces = obj
        .get("supportedInterfaces")
        .and_then(Value::as_array)
        .is_some_and(|l| !l.is_empty());
    if !has_interfaces && let Some(url) = obj.get("url").and_then(Value::as_str).map(str::to_owned)
    {
        let version = obj
            .get("protocolVersion")
            .and_then(Value::as_str)
            .filter(|v| !v.trim().is_empty())
            .unwrap_or("0.1")
            .to_owned();
        obj.insert(
            "supportedInterfaces".into(),
            json!([{
                "url": url,
                "protocolBinding": "JSONRPC",
                "protocolVersion": version,
            }]),
        );
    }

    // Fold v0.1.0 `authentication: { schemes: ["Bearer", ...], credentials? }`
    // into `securitySchemes` and `securityRequirements` if neither is set.
    if !obj.contains_key("securitySchemes")
        && let Some(auth) = obj.get("authentication").and_then(Value::as_object)
        && let Some(schemes) = auth.get("schemes").and_then(Value::as_array)
    {
        let mut sec_schemes = Map::new();
        let mut sec_reqs = Vec::new();
        for raw_scheme in schemes {
            let Some(name) = raw_scheme.as_str().filter(|s| !s.is_empty()) else {
                continue;
            };
            let key = name.to_ascii_lowercase();
            let scheme_obj = if key == "bearer" || key == "basic" || key == "digest" {
                json!({ "httpAuthSecurityScheme": { "scheme": name } })
            } else if key == "apikey" || key == "api_key" || key == "api-key" {
                json!({
                    "apiKeySecurityScheme": {
                        "location": "header",
                        "name": "X-API-Key"
                    }
                })
            } else {
                json!({ "httpAuthSecurityScheme": { "scheme": name } })
            };
            sec_schemes.insert(key.clone(), scheme_obj);
            sec_reqs.push(json!({ "schemes": { key: { "list": [] } } }));
        }
        if !sec_schemes.is_empty() {
            obj.insert("securitySchemes".into(), Value::Object(sec_schemes));
            if !obj.contains_key("securityRequirements") {
                obj.insert("securityRequirements".into(), Value::Array(sec_reqs));
            }
        }
    }

    // Ensure v0.1.0 skills have non-empty `description` and `tags` (both optional in v0.1.0).
    if let Some(skills) = obj.get_mut("skills").and_then(Value::as_array_mut) {
        for skill in skills {
            if let Some(s_obj) = skill.as_object_mut() {
                if card_str_empty(s_obj.get("description")) {
                    let fallback = s_obj
                        .get("name")
                        .or_else(|| s_obj.get("id"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("skill")
                        .to_owned();
                    s_obj.insert("description".into(), Value::String(fallback));
                }
                let missing_tags = s_obj
                    .get("tags")
                    .and_then(Value::as_array)
                    .is_none_or(Vec::is_empty);
                if missing_tags {
                    let tag = s_obj
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("general")
                        .to_owned();
                    s_obj.insert("tags".into(), json!([tag]));
                }
            }
        }
    }
}

fn card_str_empty(val: Option<&Value>) -> bool {
    val.and_then(Value::as_str).is_none_or(str::is_empty)
}

/// Translates an outbound v1.0 JSON-RPC request `(method, params)` into its
/// A2A `v0.1.0` wire `(method, params)`.
///
/// For `SendMessage` (`tasks/send`) and `SendStreamingMessage`
/// (`tasks/sendSubscribe`), populates `TaskSendParams.id` from
/// `message.task_id` or `message.id` (falling back to `"task-1"` if empty) and
/// maps `message.context_id` → `sessionId`.
///
/// # Errors
///
/// Returns [`CompatError`] if the method has no `v0.1.0` equivalent or `params`
/// cannot be translated.
pub fn encode_jsonrpc_request(method: &str, params: &Value) -> CompatResult<(&'static str, Value)> {
    let wire_method = v1_method_to_v01(method).ok_or_else(|| {
        CompatError::new(
            V01,
            "method",
            format!("method {method:?} is not supported in A2A v0.1 JSON-RPC"),
        )
    })?;

    let wire_params = match method {
        "SendMessage" | "SendStreamingMessage" => {
            let parsed: MessageSendParams = serde_json::from_value(params.clone())
                .map_err(|e| CompatError::new(V01, "params", e.to_string()))?;
            let msg = parsed
                .message
                .as_ref()
                .ok_or_else(|| CompatError::missing(V01, "params.message"))?;
            let task_id = msg
                .task_id
                .as_ref()
                .map(|t| t.0.as_str())
                .filter(|s| !s.is_empty())
                .or_else(|| (!msg.id.0.is_empty()).then_some(msg.id.0.as_str()))
                .unwrap_or("task-1")
                .to_owned();
            let mut m = Map::new();
            m.insert("id".into(), Value::String(task_id));
            if let Some(ref ctx) = msg.context_id {
                m.insert("sessionId".into(), Value::String(ctx.0.clone()));
            }
            m.insert("message".into(), message_to_v01_json(msg));
            if let Some(ref cfg) = parsed.configuration {
                if let Some(hl) = cfg.history_length {
                    m.insert("historyLength".into(), Value::from(hl));
                }
                if let Some(ref push) = cfg.task_push_notification_config {
                    m.insert("pushNotification".into(), v01_push_inner(push));
                }
            }
            if let Some(meta) = parsed.metadata {
                m.insert("metadata".into(), meta);
            }
            Value::Object(m)
        }
        "GetTask" => {
            let parsed: TaskQueryParams = serde_json::from_value(params.clone())
                .map_err(|e| CompatError::new(V01, "params", e.to_string()))?;
            let mut m = Map::new();
            m.insert("id".into(), Value::String(parsed.id));
            if let Some(hl) = parsed.history_length {
                m.insert("historyLength".into(), Value::from(hl));
            }
            Value::Object(m)
        }
        "CancelTask" => {
            let parsed: CancelTaskParams = serde_json::from_value(params.clone())
                .map_err(|e| CompatError::new(V01, "params", e.to_string()))?;
            let mut m = Map::new();
            m.insert("id".into(), Value::String(parsed.id));
            if let Some(meta) = parsed.metadata {
                m.insert("metadata".into(), meta);
            }
            Value::Object(m)
        }
        "SubscribeToTask" => {
            let parsed: TaskIdParams = serde_json::from_value(params.clone())
                .map_err(|e| CompatError::new(V01, "params", e.to_string()))?;
            json!({ "id": parsed.id })
        }
        "CreateTaskPushNotificationConfig" => {
            let cfg: TaskPushNotificationConfig = serde_json::from_value(params.clone())
                .map_err(|e| CompatError::new(V01, "params", e.to_string()))?;
            json!({
                "id": cfg.task_id.as_deref().unwrap_or(""),
                "pushNotificationConfig": v01_push_inner(&cfg),
            })
        }
        "GetTaskPushNotificationConfig" => {
            let parsed: GetPushConfigParams = serde_json::from_value(params.clone())
                .map_err(|e| CompatError::new(V01, "params", e.to_string()))?;
            json!({ "id": parsed.task_id })
        }
        _ => params.clone(),
    };

    Ok((wire_method, wire_params))
}

fn v01_push_inner(cfg: &TaskPushNotificationConfig) -> Value {
    let mut inner = Map::new();
    inner.insert("url".into(), Value::String(cfg.url.clone()));
    if let Some(ref token) = cfg.token {
        inner.insert("token".into(), Value::String(token.clone()));
    }
    if let Some(ref auth) = cfg.authentication {
        inner.insert("authentication".into(), auth_info_to_v03_json(auth));
    }
    Value::Object(inner)
}

/// Translates an inbound A2A `v0.1.0` JSON-RPC `result` payload into canonical
/// v1.0 JSON.
///
/// # Errors
///
/// Returns [`CompatError`] if the payload is malformed.
pub fn decode_jsonrpc_response(v1_method: &str, v01_result: &Value) -> CompatResult<Value> {
    match v1_method {
        "SendMessage" => {
            let task = task_from_v01_json(v01_result)?;
            serde_json::to_value(SendMessageResponse::Task(task))
                .map_err(|e| CompatError::new(V01, "sendMessageResponse", e.to_string()))
        }
        "GetTask" | "CancelTask" => {
            let task = task_from_v01_json(v01_result)?;
            serde_json::to_value(task).map_err(|e| CompatError::new(V01, "task", e.to_string()))
        }
        "CreateTaskPushNotificationConfig" | "GetTaskPushNotificationConfig" => {
            let obj = v01_result.as_object().ok_or_else(|| {
                CompatError::new(V01, "taskPushNotificationConfig", "expected JSON object")
            })?;
            let task_id = obj
                .get("id")
                .or_else(|| obj.get("taskId"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let inner = obj
                .get("pushNotificationConfig")
                .ok_or_else(|| CompatError::missing(V01, "pushNotificationConfig"))?;
            let cfg = push_config_inner_from_v03_json(inner, task_id)
                .map_err(|e| CompatError::new(V01, e.field, e.reason))?;
            serde_json::to_value(cfg)
                .map_err(|e| CompatError::new(V01, "pushNotificationConfig", e.to_string()))
        }
        _ => Ok(v01_result.clone()),
    }
}

/// Translates an inbound A2A `v0.1.0` SSE event (`TaskStatusUpdateEvent` or
/// `TaskArtifactUpdateEvent`, keyed by `id`) into a canonical v1.0
/// [`StreamResponse`].
///
/// # Errors
///
/// Returns [`CompatError`] if the event is malformed.
pub fn stream_response_from_v01_json(v01_event: &Value) -> CompatResult<StreamResponse> {
    let obj = v01_event
        .as_object()
        .ok_or_else(|| CompatError::new(V01, "streamResponse", "expected JSON object"))?;
    let id = obj
        .get("id")
        .or_else(|| obj.get("taskId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CompatError::missing(V01, "streamResponse.id"))?;

    let context_id = obj
        .get("sessionId")
        .or_else(|| obj.get("contextId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(id);

    if let Some(status_val) = obj.get("status").filter(|v| !v.is_null()) {
        let status = task_status_from_v01_json(status_val, id)?;
        let mut su =
            TaskStatusUpdateEvent::new(TaskId::new(id), ContextId::new(context_id), status);
        su.metadata = obj.get("metadata").cloned();
        Ok(StreamResponse::StatusUpdate(su))
    } else if let Some(artifact_val) = obj.get("artifact").filter(|v| !v.is_null()) {
        let (artifact, append, last_chunk) = artifact_from_v01_json(artifact_val, 0)?;
        let mut au =
            TaskArtifactUpdateEvent::new(TaskId::new(id), ContextId::new(context_id), artifact);
        au.append = append;
        au.last_chunk = last_chunk;
        au.metadata = obj.get("metadata").cloned();
        Ok(StreamResponse::ArtifactUpdate(au))
    } else {
        Err(CompatError::new(
            V01,
            "streamResponse",
            "expected 'status' or 'artifact' field in v0.1 stream event",
        ))
    }
}

/// Translates an inbound A2A `v0.1.0` SSE event (`TaskStatusUpdateEvent` or
/// `TaskArtifactUpdateEvent`, keyed by `id`) into a canonical v1.0
/// [`StreamResponse`] JSON value.
///
/// # Errors
///
/// Returns [`CompatError`] if the event is malformed.
pub fn decode_jsonrpc_stream_event(v01_event: &Value) -> CompatResult<Value> {
    let ev = stream_response_from_v01_json(v01_event)?;
    serde_json::to_value(ev).map_err(|e| CompatError::new(V01, "streamResponse", e.to_string()))
}
