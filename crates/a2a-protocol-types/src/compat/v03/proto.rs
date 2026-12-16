// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Generated A2A `v0.3.0` (`a2a.v1`) protobuf message types and lossless
//! conversions to and from canonical A2A v1.0 domain types.

#[path = "a2a_v1.rs"]
mod a2a_v1;

pub use a2a_v1::*;
pub use conv::parse_task_resource_name;

mod conv {
    use std::collections::HashMap;

    use super::a2a_v1;
    use crate::agent_card::{
        AgentCapabilities, AgentCard, AgentInterface, AgentProvider, AgentSkill,
    };
    use crate::artifact::{Artifact, ArtifactId};
    use crate::compat::is_v0_final_state;
    use crate::compat::v03::card::V03_CARD_PROTOCOL_VERSION;
    use crate::compat::v03::rest::parse_task_and_config_from_resource_name;
    use crate::events::{StreamResponse, TaskArtifactUpdateEvent, TaskStatusUpdateEvent};
    use crate::extensions::{AgentCardSignature, AgentExtension};
    use crate::message::{Message, MessageId, MessageRole, Part, PartContent};
    use crate::params::{
        CancelTaskParams, DeletePushConfigParams, GetPushConfigParams, ListPushConfigsParams,
        MessageSendParams, SendMessageConfiguration, TaskIdParams, TaskQueryParams,
    };
    use crate::proto::convert::{
        ConvertError, empty_if_none, i32_from_u32, json_to_struct, none_if_empty, none_if_false,
        required, rfc3339_to_timestamp, struct_to_json, timestamp_to_rfc3339, u32_from_i32,
    };
    use crate::push::{AuthenticationInfo, TaskPushNotificationConfig};
    use crate::responses::{ListPushConfigsResponse, SendMessageResponse};
    use crate::security::{
        ApiKeyLocation, ApiKeySecurityScheme, AuthorizationCodeFlow, ClientCredentialsFlow,
        HttpAuthSecurityScheme, ImplicitFlow, MutualTlsSecurityScheme, OAuth2SecurityScheme,
        OAuthFlows, OpenIdConnectSecurityScheme, PasswordOAuthFlow, SecurityRequirement,
        SecurityScheme, StringList,
    };
    use crate::task::{ContextId, Task, TaskId, TaskState, TaskStatus};

    // ── Resource name helpers ─────────────────────────────────────────────────────

    /// Parses `tasks/{task_id}` (or bare `{task_id}`) into `{task_id}`.
    ///
    /// # Errors
    ///
    /// Returns [`ConvertError`] if the task ID segment is empty.
    pub fn parse_task_resource_name(
        name: &str,
        field: &'static str,
    ) -> Result<String, ConvertError> {
        let trimmed = name.trim_start_matches('/');
        let id = trimmed
            .strip_prefix("tasks/")
            .or_else(|| trimmed.strip_prefix("task/"))
            .unwrap_or(trimmed);
        if id.is_empty() || id.contains('/') {
            return Err(ConvertError::new(
                field,
                format!("invalid task resource name {name:?}; expected \"tasks/{{id}}\""),
            ));
        }
        Ok(id.to_owned())
    }

    /// Formats a task ID as a v0.3 `tasks/{id}` resource name.
    #[must_use]
    pub fn format_task_resource_name(task_id: &str) -> String {
        format!("tasks/{task_id}")
    }

    /// Formats `(task_id, config_id)` as a v0.3 push-config resource name.
    #[must_use]
    pub fn format_push_config_resource_name(task_id: &str, config_id: &str) -> String {
        format!("tasks/{task_id}/pushNotificationConfigs/{config_id}")
    }

    /// Parses `tasks/{task_id}/pushNotificationConfigs/{config_id}` into `(task_id, config_id)`.
    ///
    /// # Errors
    ///
    /// Returns [`ConvertError`] if the name does not contain both segments.
    pub fn parse_push_config_resource_name(
        name: &str,
        field: &'static str,
    ) -> Result<(String, String), ConvertError> {
        match parse_task_and_config_from_resource_name(name) {
            (Some(tid), Some(cid)) => Ok((tid, cid)),
            _ => Err(ConvertError::new(
                field,
                format!(
                    "invalid push config resource name {name:?}; expected \"tasks/{{id}}/pushNotificationConfigs/{{config_id}}\""
                ),
            )),
        }
    }

    // ── Enums ─────────────────────────────────────────────────────────────────────

    /// Converts a v0.3 protobuf `TaskState` number to a domain [`TaskState`].
    ///
    /// # Errors
    ///
    /// Returns [`ConvertError`] if `value` is not a defined `a2a.v1.TaskState` variant.
    pub fn task_state_from_proto(value: i32) -> Result<TaskState, ConvertError> {
        match a2a_v1::TaskState::try_from(value) {
            Ok(a2a_v1::TaskState::Unspecified) => Ok(TaskState::Unspecified),
            Ok(a2a_v1::TaskState::Submitted) => Ok(TaskState::Submitted),
            Ok(a2a_v1::TaskState::Working) => Ok(TaskState::Working),
            Ok(a2a_v1::TaskState::Completed) => Ok(TaskState::Completed),
            Ok(a2a_v1::TaskState::Failed) => Ok(TaskState::Failed),
            Ok(a2a_v1::TaskState::Cancelled) => Ok(TaskState::Canceled),
            Ok(a2a_v1::TaskState::InputRequired) => Ok(TaskState::InputRequired),
            Ok(a2a_v1::TaskState::Rejected) => Ok(TaskState::Rejected),
            Ok(a2a_v1::TaskState::AuthRequired) => Ok(TaskState::AuthRequired),
            Err(_) => Err(ConvertError::new(
                "taskStatus.state",
                format!("unknown a2a.v1.TaskState value: {value}"),
            )),
        }
    }

    /// Converts a domain [`TaskState`] to its v0.3 protobuf enum number.
    #[must_use]
    pub const fn task_state_to_proto(state: TaskState) -> i32 {
        match state {
            TaskState::Unspecified => a2a_v1::TaskState::Unspecified as i32,
            TaskState::Submitted => a2a_v1::TaskState::Submitted as i32,
            TaskState::Working => a2a_v1::TaskState::Working as i32,
            TaskState::Completed => a2a_v1::TaskState::Completed as i32,
            TaskState::Failed => a2a_v1::TaskState::Failed as i32,
            TaskState::Canceled => a2a_v1::TaskState::Cancelled as i32,
            TaskState::InputRequired => a2a_v1::TaskState::InputRequired as i32,
            TaskState::Rejected => a2a_v1::TaskState::Rejected as i32,
            TaskState::AuthRequired => a2a_v1::TaskState::AuthRequired as i32,
        }
    }

    /// Converts a v0.3 protobuf `Role` number to a domain [`MessageRole`].
    ///
    /// # Errors
    ///
    /// Returns [`ConvertError`] if `value` is not a defined `a2a.v1.Role` variant.
    pub fn role_from_proto(value: i32) -> Result<MessageRole, ConvertError> {
        match a2a_v1::Role::try_from(value) {
            Ok(a2a_v1::Role::Unspecified) => Ok(MessageRole::Unspecified),
            Ok(a2a_v1::Role::User) => Ok(MessageRole::User),
            Ok(a2a_v1::Role::Agent) => Ok(MessageRole::Agent),
            Err(_) => Err(ConvertError::new(
                "message.role",
                format!("unknown a2a.v1.Role value: {value}"),
            )),
        }
    }

    /// Converts a domain [`MessageRole`] to its v0.3 protobuf enum number.
    #[must_use]
    pub const fn role_to_proto(role: MessageRole) -> i32 {
        match role {
            MessageRole::Unspecified => a2a_v1::Role::Unspecified as i32,
            MessageRole::User => a2a_v1::Role::User as i32,
            MessageRole::Agent => a2a_v1::Role::Agent as i32,
        }
    }

    // ── Metadata helpers ──────────────────────────────────────────────────────────

    fn opt_struct_to_json(
        s: Option<prost_types::Struct>,
    ) -> Result<Option<serde_json::Value>, ConvertError> {
        s.map(struct_to_json).transpose()
    }

    fn opt_json_to_struct(
        v: Option<serde_json::Value>,
    ) -> Result<Option<prost_types::Struct>, ConvertError> {
        v.map(json_to_struct).transpose()
    }

    // ── Part / Message / Artifact / Task ──────────────────────────────────────────

    impl TryFrom<a2a_v1::Part> for Part {
        type Error = ConvertError;

        fn try_from(p: a2a_v1::Part) -> Result<Self, Self::Error> {
            let variant = p.part.ok_or_else(|| ConvertError::missing("part.part"))?;
            match variant {
                a2a_v1::part::Part::Text(text) => Ok(Part::text(text)),
                a2a_v1::part::Part::File(file) => {
                    let mime = none_if_empty(file.mime_type);
                    let mut part = match file.file {
                        Some(a2a_v1::file_part::File::FileWithUri(uri)) => Part::url(uri),
                        Some(a2a_v1::file_part::File::FileWithBytes(bytes)) => Part::raw(bytes),
                        None => {
                            return Err(ConvertError::missing("part.file"));
                        }
                    };
                    part.media_type = mime;
                    Ok(part)
                }
                a2a_v1::part::Part::Data(data) => {
                    let val = match data.data {
                        Some(s) => struct_to_json(s)?,
                        None => serde_json::json!({}),
                    };
                    Ok(Part::data(val))
                }
            }
        }
    }

    impl TryFrom<Part> for a2a_v1::Part {
        type Error = ConvertError;

        fn try_from(p: Part) -> Result<Self, Self::Error> {
            let variant = match p.content {
                PartContent::Text(text) => a2a_v1::part::Part::Text(text),
                PartContent::Raw(bytes) => a2a_v1::part::Part::File(a2a_v1::FilePart {
                    mime_type: empty_if_none(p.media_type),
                    file: Some(a2a_v1::file_part::File::FileWithBytes(bytes)),
                }),
                PartContent::Url(uri) => a2a_v1::part::Part::File(a2a_v1::FilePart {
                    mime_type: empty_if_none(p.media_type),
                    file: Some(a2a_v1::file_part::File::FileWithUri(uri)),
                }),
                PartContent::Data(val) => {
                    let obj = match val {
                        serde_json::Value::Object(_) => val,
                        other => serde_json::json!({ "value": other }),
                    };
                    a2a_v1::part::Part::Data(a2a_v1::DataPart {
                        data: Some(json_to_struct(obj)?),
                    })
                }
            };
            Ok(Self {
                part: Some(variant),
            })
        }
    }

    impl TryFrom<a2a_v1::Message> for Message {
        type Error = ConvertError;

        fn try_from(m: a2a_v1::Message) -> Result<Self, Self::Error> {
            let id = required(m.message_id, "message.message_id")?;
            let role = role_from_proto(m.role)?;
            let parts = m
                .content
                .into_iter()
                .map(Part::try_from)
                .collect::<Result<Vec<_>, _>>()?;
            let mut msg = Message::new(MessageId::new(id), role, parts);
            msg.context_id = none_if_empty(m.context_id).map(ContextId::new);
            msg.task_id = none_if_empty(m.task_id).map(TaskId::new);
            msg.metadata = opt_struct_to_json(m.metadata)?;
            msg.extensions = if m.extensions.is_empty() {
                None
            } else {
                Some(m.extensions)
            };
            Ok(msg)
        }
    }

    impl TryFrom<Message> for a2a_v1::Message {
        type Error = ConvertError;

        fn try_from(m: Message) -> Result<Self, Self::Error> {
            Ok(Self {
                message_id: m.id.0,
                context_id: m.context_id.map_or_else(String::new, |c| c.0),
                task_id: m.task_id.map_or_else(String::new, |t| t.0),
                role: role_to_proto(m.role),
                content: m
                    .parts
                    .into_iter()
                    .map(a2a_v1::Part::try_from)
                    .collect::<Result<Vec<_>, _>>()?,
                metadata: opt_json_to_struct(m.metadata)?,
                extensions: m.extensions.unwrap_or_default(),
            })
        }
    }

    impl TryFrom<a2a_v1::Artifact> for Artifact {
        type Error = ConvertError;

        fn try_from(a: a2a_v1::Artifact) -> Result<Self, Self::Error> {
            let id = required(a.artifact_id, "artifact.artifact_id")?;
            let parts = a
                .parts
                .into_iter()
                .map(Part::try_from)
                .collect::<Result<Vec<_>, _>>()?;
            let mut art = Artifact::unchecked(ArtifactId::new(id), parts);
            art.name = none_if_empty(a.name);
            art.description = none_if_empty(a.description);
            art.metadata = opt_struct_to_json(a.metadata)?;
            art.extensions = if a.extensions.is_empty() {
                None
            } else {
                Some(a.extensions)
            };
            Ok(art)
        }
    }

    impl TryFrom<Artifact> for a2a_v1::Artifact {
        type Error = ConvertError;

        fn try_from(a: Artifact) -> Result<Self, Self::Error> {
            Ok(Self {
                artifact_id: a.id.0,
                name: empty_if_none(a.name),
                description: empty_if_none(a.description),
                parts: a
                    .parts
                    .into_iter()
                    .map(a2a_v1::Part::try_from)
                    .collect::<Result<Vec<_>, _>>()?,
                metadata: opt_json_to_struct(a.metadata)?,
                extensions: a.extensions.unwrap_or_default(),
            })
        }
    }

    impl TryFrom<a2a_v1::TaskStatus> for TaskStatus {
        type Error = ConvertError;

        fn try_from(s: a2a_v1::TaskStatus) -> Result<Self, Self::Error> {
            let state = task_state_from_proto(s.state)?;
            let mut status = TaskStatus::new(state);
            status.message = s.update.map(Message::try_from).transpose()?;
            status.timestamp = s
                .timestamp
                .as_ref()
                .map(|ts| timestamp_to_rfc3339(ts, "taskStatus.timestamp"))
                .transpose()?;
            Ok(status)
        }
    }

    impl TryFrom<TaskStatus> for a2a_v1::TaskStatus {
        type Error = ConvertError;

        fn try_from(s: TaskStatus) -> Result<Self, Self::Error> {
            Ok(Self {
                state: task_state_to_proto(s.state),
                update: s.message.map(a2a_v1::Message::try_from).transpose()?,
                timestamp: s
                    .timestamp
                    .as_deref()
                    .map(|ts| rfc3339_to_timestamp(ts, "taskStatus.timestamp"))
                    .transpose()?,
            })
        }
    }

    impl TryFrom<a2a_v1::Task> for Task {
        type Error = ConvertError;

        fn try_from(t: a2a_v1::Task) -> Result<Self, Self::Error> {
            let id = required(t.id, "task.id")?;
            let status = t
                .status
                .ok_or_else(|| ConvertError::missing("task.status"))?
                .try_into()?;
            let mut task = Task::new(TaskId::new(id), ContextId::new(t.context_id), status);
            if !t.artifacts.is_empty() {
                task.artifacts = Some(
                    t.artifacts
                        .into_iter()
                        .map(Artifact::try_from)
                        .collect::<Result<Vec<_>, _>>()?,
                );
            }
            if !t.history.is_empty() {
                task.history = Some(
                    t.history
                        .into_iter()
                        .map(Message::try_from)
                        .collect::<Result<Vec<_>, _>>()?,
                );
            }
            task.metadata = opt_struct_to_json(t.metadata)?;
            Ok(task)
        }
    }

    impl TryFrom<Task> for a2a_v1::Task {
        type Error = ConvertError;

        fn try_from(t: Task) -> Result<Self, Self::Error> {
            Ok(Self {
                id: t.id.0,
                context_id: t.context_id.0,
                status: Some(t.status.try_into()?),
                artifacts: t
                    .artifacts
                    .unwrap_or_default()
                    .into_iter()
                    .map(a2a_v1::Artifact::try_from)
                    .collect::<Result<Vec<_>, _>>()?,
                history: t
                    .history
                    .unwrap_or_default()
                    .into_iter()
                    .map(a2a_v1::Message::try_from)
                    .collect::<Result<Vec<_>, _>>()?,
                metadata: opt_json_to_struct(t.metadata)?,
            })
        }
    }

    // ── Push notification configs ─────────────────────────────────────────────────

    impl From<a2a_v1::AuthenticationInfo> for AuthenticationInfo {
        fn from(a: a2a_v1::AuthenticationInfo) -> Self {
            let scheme = a.schemes.into_iter().next().unwrap_or_default();
            let mut info = AuthenticationInfo::new(scheme);
            info.credentials = none_if_empty(a.credentials);
            info
        }
    }

    impl From<AuthenticationInfo> for a2a_v1::AuthenticationInfo {
        fn from(a: AuthenticationInfo) -> Self {
            Self {
                schemes: if a.scheme.is_empty() {
                    Vec::new()
                } else {
                    vec![a.scheme]
                },
                credentials: empty_if_none(a.credentials),
            }
        }
    }

    impl TryFrom<a2a_v1::PushNotificationConfig> for TaskPushNotificationConfig {
        type Error = ConvertError;

        fn try_from(p: a2a_v1::PushNotificationConfig) -> Result<Self, Self::Error> {
            let url = required(p.url, "pushNotificationConfig.url")?;
            let mut cfg = TaskPushNotificationConfig::new("", url);
            cfg.task_id = None;
            cfg.id = none_if_empty(p.id);
            cfg.token = none_if_empty(p.token);
            cfg.authentication = match p.authentication {
                None => None,
                Some(auth) => {
                    let scheme = auth
                        .schemes
                        .into_iter()
                        .find(|s| !s.trim().is_empty())
                        .unwrap_or_default();
                    let creds = none_if_empty(auth.credentials);
                    if scheme.is_empty() {
                        if creds.is_some() {
                            return Err(ConvertError::new(
                                "pushNotificationConfig.authentication.schemes",
                                "credentials provided without an authentication scheme",
                            ));
                        }
                        None
                    } else {
                        let mut info = AuthenticationInfo::new(scheme);
                        info.credentials = creds;
                        Some(info)
                    }
                }
            };
            Ok(cfg)
        }
    }

    impl From<TaskPushNotificationConfig> for a2a_v1::PushNotificationConfig {
        fn from(cfg: TaskPushNotificationConfig) -> Self {
            Self {
                id: empty_if_none(cfg.id),
                url: cfg.url,
                token: empty_if_none(cfg.token),
                authentication: cfg.authentication.map(a2a_v1::AuthenticationInfo::from),
            }
        }
    }

    impl TryFrom<a2a_v1::TaskPushNotificationConfig> for TaskPushNotificationConfig {
        type Error = ConvertError;

        fn try_from(p: a2a_v1::TaskPushNotificationConfig) -> Result<Self, Self::Error> {
            let (name_task, name_cfg) = parse_task_and_config_from_resource_name(&p.name);
            let inner = p.push_notification_config.ok_or_else(|| {
                ConvertError::missing("taskPushNotificationConfig.push_notification_config")
            })?;
            let mut cfg = TaskPushNotificationConfig::try_from(inner)?;
            cfg.task_id = name_task;
            if cfg.id.is_none() {
                cfg.id = name_cfg;
            }
            Ok(cfg)
        }
    }

    impl From<TaskPushNotificationConfig> for a2a_v1::TaskPushNotificationConfig {
        fn from(cfg: TaskPushNotificationConfig) -> Self {
            let task_id = cfg.task_id.as_deref().unwrap_or("");
            let config_id = cfg
                .id
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("default");
            let name = if task_id.is_empty() {
                String::new()
            } else {
                format_push_config_resource_name(task_id, config_id)
            };
            Self {
                name,
                push_notification_config: Some(a2a_v1::PushNotificationConfig::from(cfg)),
            }
        }
    }

    // ── Requests & Responses ──────────────────────────────────────────────────────

    impl TryFrom<a2a_v1::SendMessageRequest> for MessageSendParams {
        type Error = ConvertError;

        fn try_from(req: a2a_v1::SendMessageRequest) -> Result<Self, Self::Error> {
            let msg = req
                .request
                .ok_or_else(|| ConvertError::missing("sendMessageRequest.request"))?
                .try_into()?;
            let mut params = MessageSendParams::new(msg);
            if let Some(cfg) = req.configuration {
                let history_length = if cfg.history_length != 0 {
                    Some(u32_from_i32(
                        cfg.history_length,
                        "configuration.history_length",
                    )?)
                } else {
                    None
                };
                // In v0.3 proto `blocking == true` means wait; `false` means
                // return immediately when configuration is present.
                let out = SendMessageConfiguration {
                    accepted_output_modes: cfg.accepted_output_modes,
                    history_length,
                    return_immediately: Some(!cfg.blocking),
                    task_push_notification_config: cfg
                        .push_notification
                        .map(TaskPushNotificationConfig::try_from)
                        .transpose()?,
                    if_generation_match: None,
                    task_view: None,
                };
                params.configuration = Some(out);
            }
            params.metadata = opt_struct_to_json(req.metadata)?;
            Ok(params)
        }
    }

    impl TryFrom<MessageSendParams> for a2a_v1::SendMessageRequest {
        type Error = ConvertError;

        fn try_from(params: MessageSendParams) -> Result<Self, Self::Error> {
            // Proto3 `SendMessageConfiguration.blocking` defaults to `false`
            // when omitted, whereas v1.0 defaults to blocking. Always populate
            // `configuration.blocking` explicitly so proto3 v0.3 servers (such
            // as official `a2a-python@0.3.x`) honor blocking sends.
            let configuration = match params.configuration {
                Some(cfg) => Some(a2a_v1::SendMessageConfiguration {
                    accepted_output_modes: cfg.accepted_output_modes,
                    push_notification: cfg
                        .task_push_notification_config
                        .map(a2a_v1::PushNotificationConfig::from),
                    history_length: match cfg.history_length {
                        Some(hl) => i32_from_u32(hl, "configuration.history_length")?,
                        None => 0,
                    },
                    blocking: !cfg.return_immediately.unwrap_or(false),
                }),
                None => Some(a2a_v1::SendMessageConfiguration {
                    accepted_output_modes: Vec::new(),
                    push_notification: None,
                    history_length: 0,
                    blocking: true,
                }),
            };
            let msg = params
                .message
                .ok_or_else(|| ConvertError::missing("sendMessageRequest.message"))?;
            Ok(Self {
                request: Some(msg.try_into()?),
                configuration,
                metadata: opt_json_to_struct(params.metadata)?,
            })
        }
    }

    impl TryFrom<a2a_v1::GetTaskRequest> for TaskQueryParams {
        type Error = ConvertError;

        fn try_from(req: a2a_v1::GetTaskRequest) -> Result<Self, Self::Error> {
            let id = parse_task_resource_name(&req.name, "getTaskRequest.name")?;
            let mut params = TaskQueryParams::new(id);
            if req.history_length != 0 {
                params.history_length = Some(u32_from_i32(
                    req.history_length,
                    "getTaskRequest.history_length",
                )?);
            }
            Ok(params)
        }
    }

    impl TryFrom<TaskQueryParams> for a2a_v1::GetTaskRequest {
        type Error = ConvertError;

        fn try_from(params: TaskQueryParams) -> Result<Self, Self::Error> {
            Ok(Self {
                name: format_task_resource_name(&params.id),
                history_length: match params.history_length {
                    Some(hl) => i32_from_u32(hl, "getTaskRequest.history_length")?,
                    None => 0,
                },
            })
        }
    }

    impl TryFrom<a2a_v1::CancelTaskRequest> for CancelTaskParams {
        type Error = ConvertError;

        fn try_from(req: a2a_v1::CancelTaskRequest) -> Result<Self, Self::Error> {
            let id = parse_task_resource_name(&req.name, "cancelTaskRequest.name")?;
            Ok(CancelTaskParams::new(id))
        }
    }

    impl From<CancelTaskParams> for a2a_v1::CancelTaskRequest {
        fn from(params: CancelTaskParams) -> Self {
            Self {
                name: format_task_resource_name(&params.id),
            }
        }
    }

    impl TryFrom<a2a_v1::TaskSubscriptionRequest> for TaskIdParams {
        type Error = ConvertError;

        fn try_from(req: a2a_v1::TaskSubscriptionRequest) -> Result<Self, Self::Error> {
            let id = parse_task_resource_name(&req.name, "taskSubscriptionRequest.name")?;
            Ok(TaskIdParams::new(id))
        }
    }

    impl From<TaskIdParams> for a2a_v1::TaskSubscriptionRequest {
        fn from(params: TaskIdParams) -> Self {
            Self {
                name: format_task_resource_name(&params.id),
            }
        }
    }

    impl TryFrom<a2a_v1::CreateTaskPushNotificationConfigRequest> for TaskPushNotificationConfig {
        type Error = ConvertError;

        fn try_from(
            req: a2a_v1::CreateTaskPushNotificationConfigRequest,
        ) -> Result<Self, Self::Error> {
            let task_id = parse_task_resource_name(&req.parent, "createPushConfig.parent")?;
            let proto_cfg = req
                .config
                .ok_or_else(|| ConvertError::missing("createPushConfig.config"))?;
            let mut cfg = TaskPushNotificationConfig::try_from(proto_cfg)?;
            cfg.task_id = Some(task_id);
            if cfg.id.is_none() {
                cfg.id = none_if_empty(req.config_id);
            }
            Ok(cfg)
        }
    }

    impl From<TaskPushNotificationConfig> for a2a_v1::CreateTaskPushNotificationConfigRequest {
        fn from(cfg: TaskPushNotificationConfig) -> Self {
            let parent = format_task_resource_name(cfg.task_id.as_deref().unwrap_or(""));
            let config_id = cfg
                .id
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("default")
                .to_owned();
            Self {
                parent,
                config_id,
                config: Some(a2a_v1::TaskPushNotificationConfig::from(cfg)),
            }
        }
    }

    impl TryFrom<a2a_v1::GetTaskPushNotificationConfigRequest> for GetPushConfigParams {
        type Error = ConvertError;

        fn try_from(
            req: a2a_v1::GetTaskPushNotificationConfigRequest,
        ) -> Result<Self, Self::Error> {
            let (task_id, config_id) =
                parse_push_config_resource_name(&req.name, "getPushConfig.name")?;
            Ok(GetPushConfigParams::new(task_id, config_id))
        }
    }

    impl From<GetPushConfigParams> for a2a_v1::GetTaskPushNotificationConfigRequest {
        fn from(params: GetPushConfigParams) -> Self {
            Self {
                name: format_push_config_resource_name(&params.task_id, &params.id),
            }
        }
    }

    impl TryFrom<a2a_v1::DeleteTaskPushNotificationConfigRequest> for DeletePushConfigParams {
        type Error = ConvertError;

        fn try_from(
            req: a2a_v1::DeleteTaskPushNotificationConfigRequest,
        ) -> Result<Self, Self::Error> {
            let (task_id, config_id) =
                parse_push_config_resource_name(&req.name, "deletePushConfig.name")?;
            Ok(DeletePushConfigParams::new(task_id, config_id))
        }
    }

    impl From<DeletePushConfigParams> for a2a_v1::DeleteTaskPushNotificationConfigRequest {
        fn from(params: DeletePushConfigParams) -> Self {
            Self {
                name: format_push_config_resource_name(&params.task_id, &params.id),
            }
        }
    }

    impl TryFrom<a2a_v1::ListTaskPushNotificationConfigRequest> for ListPushConfigsParams {
        type Error = ConvertError;

        fn try_from(
            req: a2a_v1::ListTaskPushNotificationConfigRequest,
        ) -> Result<Self, Self::Error> {
            let task_id = parse_task_resource_name(&req.parent, "listPushConfig.parent")?;
            let mut params = ListPushConfigsParams::new(task_id);
            if req.page_size != 0 {
                params.page_size = Some(u32_from_i32(req.page_size, "listPushConfig.page_size")?);
            }
            params.page_token = none_if_empty(req.page_token);
            Ok(params)
        }
    }

    impl TryFrom<ListPushConfigsParams> for a2a_v1::ListTaskPushNotificationConfigRequest {
        type Error = ConvertError;

        fn try_from(params: ListPushConfigsParams) -> Result<Self, Self::Error> {
            Ok(Self {
                parent: format_task_resource_name(&params.task_id),
                page_size: match params.page_size {
                    Some(ps) => i32_from_u32(ps, "listPushConfig.page_size")?,
                    None => 0,
                },
                page_token: empty_if_none(params.page_token),
            })
        }
    }

    impl TryFrom<a2a_v1::ListTaskPushNotificationConfigResponse> for ListPushConfigsResponse {
        type Error = ConvertError;

        fn try_from(
            resp: a2a_v1::ListTaskPushNotificationConfigResponse,
        ) -> Result<Self, Self::Error> {
            let configs = resp
                .configs
                .into_iter()
                .map(TaskPushNotificationConfig::try_from)
                .collect::<Result<Vec<_>, _>>()?;
            let mut out = ListPushConfigsResponse::new(configs);
            out.next_page_token = none_if_empty(resp.next_page_token);
            Ok(out)
        }
    }

    impl From<ListPushConfigsResponse> for a2a_v1::ListTaskPushNotificationConfigResponse {
        fn from(resp: ListPushConfigsResponse) -> Self {
            Self {
                configs: resp
                    .configs
                    .into_iter()
                    .map(a2a_v1::TaskPushNotificationConfig::from)
                    .collect(),
                next_page_token: empty_if_none(resp.next_page_token),
            }
        }
    }

    impl TryFrom<a2a_v1::SendMessageResponse> for SendMessageResponse {
        type Error = ConvertError;

        fn try_from(resp: a2a_v1::SendMessageResponse) -> Result<Self, Self::Error> {
            match resp.payload {
                Some(a2a_v1::send_message_response::Payload::Task(t)) => {
                    Ok(SendMessageResponse::Task(t.try_into()?))
                }
                Some(a2a_v1::send_message_response::Payload::Msg(m)) => {
                    Ok(SendMessageResponse::Message(m.try_into()?))
                }
                None => Err(ConvertError::missing("sendMessageResponse.payload")),
            }
        }
    }

    impl TryFrom<SendMessageResponse> for a2a_v1::SendMessageResponse {
        type Error = ConvertError;

        fn try_from(resp: SendMessageResponse) -> Result<Self, Self::Error> {
            let payload = match resp {
                SendMessageResponse::Task(t) => {
                    a2a_v1::send_message_response::Payload::Task(t.try_into()?)
                }
                SendMessageResponse::Message(m) => {
                    a2a_v1::send_message_response::Payload::Msg(m.try_into()?)
                }
            };
            Ok(Self {
                payload: Some(payload),
            })
        }
    }

    impl TryFrom<a2a_v1::StreamResponse> for StreamResponse {
        type Error = ConvertError;

        fn try_from(resp: a2a_v1::StreamResponse) -> Result<Self, ConvertError> {
            match resp.payload {
                Some(a2a_v1::stream_response::Payload::Task(t)) => {
                    Ok(StreamResponse::Task(t.try_into()?))
                }
                Some(a2a_v1::stream_response::Payload::Msg(m)) => {
                    Ok(StreamResponse::Message(m.try_into()?))
                }
                Some(a2a_v1::stream_response::Payload::StatusUpdate(su)) => {
                    let task_id = required(su.task_id, "statusUpdate.task_id")?;
                    let status = su
                        .status
                        .ok_or_else(|| ConvertError::missing("statusUpdate.status"))?
                        .try_into()?;
                    let mut ev = TaskStatusUpdateEvent::new(
                        TaskId::new(task_id),
                        ContextId::new(su.context_id),
                        status,
                    );
                    ev.metadata = opt_struct_to_json(su.metadata)?;
                    Ok(StreamResponse::StatusUpdate(ev))
                }
                Some(a2a_v1::stream_response::Payload::ArtifactUpdate(au)) => {
                    let task_id = required(au.task_id, "artifactUpdate.task_id")?;
                    let artifact = au
                        .artifact
                        .ok_or_else(|| ConvertError::missing("artifactUpdate.artifact"))?
                        .try_into()?;
                    let mut ev = TaskArtifactUpdateEvent::new(
                        TaskId::new(task_id),
                        ContextId::new(au.context_id),
                        artifact,
                    );
                    ev.append = none_if_false(au.append);
                    ev.last_chunk = none_if_false(au.last_chunk);
                    ev.metadata = opt_struct_to_json(au.metadata)?;
                    Ok(StreamResponse::ArtifactUpdate(ev))
                }
                None => Err(ConvertError::missing("streamResponse.payload")),
            }
        }
    }

    impl TryFrom<StreamResponse> for a2a_v1::StreamResponse {
        type Error = ConvertError;

        fn try_from(resp: StreamResponse) -> Result<Self, Self::Error> {
            let payload = match resp {
                StreamResponse::Task(t) => a2a_v1::stream_response::Payload::Task(t.try_into()?),
                StreamResponse::Message(m) => a2a_v1::stream_response::Payload::Msg(m.try_into()?),
                StreamResponse::StatusUpdate(ev) => {
                    let is_final = is_v0_final_state(ev.status.state);
                    a2a_v1::stream_response::Payload::StatusUpdate(a2a_v1::TaskStatusUpdateEvent {
                        task_id: ev.task_id.0,
                        context_id: ev.context_id.0,
                        status: Some(ev.status.try_into()?),
                        r#final: is_final,
                        metadata: opt_json_to_struct(ev.metadata)?,
                    })
                }
                StreamResponse::ArtifactUpdate(ev) => {
                    a2a_v1::stream_response::Payload::ArtifactUpdate(
                        a2a_v1::TaskArtifactUpdateEvent {
                            task_id: ev.task_id.0,
                            context_id: ev.context_id.0,
                            artifact: Some(ev.artifact.try_into()?),
                            append: ev.append.unwrap_or(false),
                            last_chunk: ev.last_chunk.unwrap_or(false),
                            metadata: opt_json_to_struct(ev.metadata)?,
                        },
                    )
                }
                StreamResponse::MessageUpdate(_) | StreamResponse::Error(_) => {
                    return Err(ConvertError::new(
                        "streamResponse.payload",
                        "v1.1 stream event is not representable in A2A v0.3",
                    ));
                }
            };
            Ok(Self {
                payload: Some(payload),
            })
        }
    }

    // ── AgentCard & Security ──────────────────────────────────────────────────────

    #[allow(deprecated)]
    impl TryFrom<a2a_v1::SecurityScheme> for SecurityScheme {
        type Error = ConvertError;

        fn try_from(s: a2a_v1::SecurityScheme) -> Result<Self, Self::Error> {
            match s.scheme {
                Some(a2a_v1::security_scheme::Scheme::ApiKeySecurityScheme(k)) => {
                    let location = match k.location.as_str() {
                        "query" => ApiKeyLocation::Query,
                        "cookie" => ApiKeyLocation::Cookie,
                        _ => ApiKeyLocation::Header,
                    };
                    let mut scheme = ApiKeySecurityScheme::new(location, k.name);
                    scheme.description = none_if_empty(k.description);
                    Ok(SecurityScheme::ApiKey(scheme))
                }
                Some(a2a_v1::security_scheme::Scheme::HttpAuthSecurityScheme(h)) => {
                    let mut scheme = HttpAuthSecurityScheme::new(h.scheme);
                    scheme.description = none_if_empty(h.description);
                    scheme.bearer_format = none_if_empty(h.bearer_format);
                    Ok(SecurityScheme::Http(scheme))
                }
                Some(a2a_v1::security_scheme::Scheme::Oauth2SecurityScheme(o)) => {
                    let flows = match o.flows.and_then(|f| f.flow) {
                        Some(a2a_v1::o_auth_flows::Flow::AuthorizationCode(f)) => {
                            let mut out =
                                AuthorizationCodeFlow::new(f.authorization_url, f.token_url);
                            out.refresh_url = none_if_empty(f.refresh_url);
                            out.scopes = f.scopes;
                            OAuthFlows::AuthorizationCode(out)
                        }
                        Some(a2a_v1::o_auth_flows::Flow::ClientCredentials(f)) => {
                            let mut out = ClientCredentialsFlow::new(f.token_url);
                            out.refresh_url = none_if_empty(f.refresh_url);
                            out.scopes = f.scopes;
                            OAuthFlows::ClientCredentials(out)
                        }
                        Some(a2a_v1::o_auth_flows::Flow::Implicit(f)) => {
                            let mut out = ImplicitFlow::new(f.authorization_url);
                            out.refresh_url = none_if_empty(f.refresh_url);
                            out.scopes = f.scopes;
                            OAuthFlows::Implicit(out)
                        }
                        Some(a2a_v1::o_auth_flows::Flow::Password(f)) => {
                            let mut out = PasswordOAuthFlow::new(f.token_url);
                            out.refresh_url = none_if_empty(f.refresh_url);
                            out.scopes = f.scopes;
                            OAuthFlows::Password(out)
                        }
                        None => {
                            return Err(ConvertError::missing("securityScheme.oauth2.flows"));
                        }
                    };
                    let mut scheme = OAuth2SecurityScheme::new(flows);
                    scheme.description = none_if_empty(o.description);
                    scheme.oauth2_metadata_url = none_if_empty(o.oauth2_metadata_url);
                    Ok(SecurityScheme::OAuth2(Box::new(scheme)))
                }
                Some(a2a_v1::security_scheme::Scheme::OpenIdConnectSecurityScheme(oidc)) => {
                    let mut scheme = OpenIdConnectSecurityScheme::new(oidc.open_id_connect_url);
                    scheme.description = none_if_empty(oidc.description);
                    Ok(SecurityScheme::OpenIdConnect(scheme))
                }
                Some(a2a_v1::security_scheme::Scheme::MtlsSecurityScheme(mtls)) => {
                    let mut scheme = MutualTlsSecurityScheme::new();
                    scheme.description = none_if_empty(mtls.description);
                    Ok(SecurityScheme::MutualTls(scheme))
                }
                None => Err(ConvertError::missing("securityScheme.scheme")),
            }
        }
    }

    #[allow(deprecated)]
    impl From<SecurityScheme> for a2a_v1::SecurityScheme {
        fn from(s: SecurityScheme) -> Self {
            let scheme = match s {
                SecurityScheme::ApiKey(k) => {
                    let loc = match k.location {
                        ApiKeyLocation::Header => "header",
                        ApiKeyLocation::Query => "query",
                        ApiKeyLocation::Cookie => "cookie",
                    };
                    a2a_v1::security_scheme::Scheme::ApiKeySecurityScheme(
                        a2a_v1::ApiKeySecurityScheme {
                            description: empty_if_none(k.description),
                            location: loc.to_owned(),
                            name: k.name,
                        },
                    )
                }
                SecurityScheme::Http(h) => a2a_v1::security_scheme::Scheme::HttpAuthSecurityScheme(
                    a2a_v1::HttpAuthSecurityScheme {
                        description: empty_if_none(h.description),
                        scheme: h.scheme,
                        bearer_format: empty_if_none(h.bearer_format),
                    },
                ),
                SecurityScheme::OAuth2(o) => {
                    let flow = match o.flows {
                        OAuthFlows::AuthorizationCode(f) => {
                            Some(a2a_v1::o_auth_flows::Flow::AuthorizationCode(
                                a2a_v1::AuthorizationCodeOAuthFlow {
                                    authorization_url: f.authorization_url,
                                    token_url: f.token_url,
                                    refresh_url: empty_if_none(f.refresh_url),
                                    scopes: f.scopes,
                                },
                            ))
                        }
                        OAuthFlows::ClientCredentials(f) => {
                            Some(a2a_v1::o_auth_flows::Flow::ClientCredentials(
                                a2a_v1::ClientCredentialsOAuthFlow {
                                    token_url: f.token_url,
                                    refresh_url: empty_if_none(f.refresh_url),
                                    scopes: f.scopes,
                                },
                            ))
                        }
                        OAuthFlows::Implicit(f) => Some(a2a_v1::o_auth_flows::Flow::Implicit(
                            a2a_v1::ImplicitOAuthFlow {
                                authorization_url: f.authorization_url,
                                refresh_url: empty_if_none(f.refresh_url),
                                scopes: f.scopes,
                            },
                        )),
                        OAuthFlows::Password(f) => Some(a2a_v1::o_auth_flows::Flow::Password(
                            a2a_v1::PasswordOAuthFlow {
                                token_url: f.token_url,
                                refresh_url: empty_if_none(f.refresh_url),
                                scopes: f.scopes,
                            },
                        )),
                        OAuthFlows::DeviceCode(_) => None,
                    };
                    a2a_v1::security_scheme::Scheme::Oauth2SecurityScheme(
                        a2a_v1::OAuth2SecurityScheme {
                            description: empty_if_none(o.description),
                            flows: Some(a2a_v1::OAuthFlows { flow }),
                            oauth2_metadata_url: empty_if_none(o.oauth2_metadata_url),
                        },
                    )
                }
                SecurityScheme::OpenIdConnect(oidc) => {
                    a2a_v1::security_scheme::Scheme::OpenIdConnectSecurityScheme(
                        a2a_v1::OpenIdConnectSecurityScheme {
                            description: empty_if_none(oidc.description),
                            open_id_connect_url: oidc.open_id_connect_url,
                        },
                    )
                }
                SecurityScheme::MutualTls(mtls) => {
                    a2a_v1::security_scheme::Scheme::MtlsSecurityScheme(
                        a2a_v1::MutualTlsSecurityScheme {
                            description: empty_if_none(mtls.description),
                        },
                    )
                }
            };
            Self {
                scheme: Some(scheme),
            }
        }
    }

    fn security_from_proto(sec: a2a_v1::Security) -> SecurityRequirement {
        let schemes = sec
            .schemes
            .into_iter()
            .map(|(k, v)| (k, StringList::new(v.list)))
            .collect();
        SecurityRequirement::new(schemes)
    }

    fn security_to_proto(req: SecurityRequirement) -> a2a_v1::Security {
        a2a_v1::Security {
            schemes: req
                .schemes
                .into_iter()
                .map(|(k, v)| (k, a2a_v1::StringList { list: v.list }))
                .collect(),
        }
    }

    impl TryFrom<a2a_v1::AgentCard> for AgentCard {
        type Error = ConvertError;

        fn try_from(c: a2a_v1::AgentCard) -> Result<Self, Self::Error> {
            let version_str = if c.protocol_version.is_empty() {
                V03_CARD_PROTOCOL_VERSION.to_owned()
            } else {
                c.protocol_version
            };
            let preferred = if c.preferred_transport.is_empty() {
                "JSONRPC".to_owned()
            } else {
                c.preferred_transport
            };
            let primary = AgentInterface::new(c.url.clone(), preferred.clone())
                .with_protocol_version(version_str.clone());
            let mut interfaces = vec![primary.clone()];
            for extra in c.additional_interfaces {
                if extra.url == c.url && extra.transport.eq_ignore_ascii_case(&preferred) {
                    continue;
                }
                interfaces.push(
                    AgentInterface::new(extra.url, extra.transport)
                        .with_protocol_version(version_str.clone()),
                );
            }

            let mut card = AgentCard::new(c.name, c.version, primary);
            card.description = c.description;
            card.supported_interfaces = interfaces;
            card.provider = c
                .provider
                .map(|p| AgentProvider::new(p.organization, p.url));
            card.documentation_url = none_if_empty(c.documentation_url);
            let mut caps = AgentCapabilities::none();
            if let Some(pc) = c.capabilities {
                caps.streaming = none_if_false(pc.streaming);
                caps.push_notifications = none_if_false(pc.push_notifications);
                if !pc.extensions.is_empty() {
                    caps.extensions = Some(
                        pc.extensions
                            .into_iter()
                            .map(|e| {
                                let mut ext = AgentExtension::new(e.uri);
                                ext.description = none_if_empty(e.description);
                                ext.required = none_if_false(e.required);
                                ext.params = opt_struct_to_json(e.params)?;
                                Ok(ext)
                            })
                            .collect::<Result<Vec<_>, ConvertError>>()?,
                    );
                }
            }
            caps.extended_agent_card = none_if_false(c.supports_authenticated_extended_card);
            card.capabilities = caps;
            if !c.security_schemes.is_empty() {
                let mut map = HashMap::with_capacity(c.security_schemes.len());
                for (k, v) in c.security_schemes {
                    map.insert(k, SecurityScheme::try_from(v)?);
                }
                card.security_schemes = Some(map);
            }
            if !c.security.is_empty() {
                card.security_requirements =
                    Some(c.security.into_iter().map(security_from_proto).collect());
            }
            card.default_input_modes = c.default_input_modes;
            card.default_output_modes = c.default_output_modes;
            card.skills = c
                .skills
                .into_iter()
                .map(|s| {
                    let mut skill = AgentSkill::new(s.id, s.name, s.description);
                    skill.tags = s.tags;
                    if !s.examples.is_empty() {
                        skill.examples = Some(s.examples);
                    }
                    if !s.input_modes.is_empty() {
                        skill.input_modes = Some(s.input_modes);
                    }
                    if !s.output_modes.is_empty() {
                        skill.output_modes = Some(s.output_modes);
                    }
                    if !s.security.is_empty() {
                        skill.security_requirements =
                            Some(s.security.into_iter().map(security_from_proto).collect());
                    }
                    skill
                })
                .collect();
            if !c.signatures.is_empty() {
                card.signatures = Some(
                    c.signatures
                        .into_iter()
                        .map(|s| {
                            let mut sig = AgentCardSignature::new(s.protected, s.signature);
                            sig.header = opt_struct_to_json(s.header)?;
                            Ok(sig)
                        })
                        .collect::<Result<Vec<_>, ConvertError>>()?,
                );
            }
            Ok(card)
        }
    }

    impl TryFrom<AgentCard> for a2a_v1::AgentCard {
        type Error = ConvertError;

        fn try_from(card: AgentCard) -> Result<Self, Self::Error> {
            let (url, preferred_transport, additional) =
                crate::compat::v03::card::v03_interface_tuples(&card);
            let additional_interfaces = additional
                .into_iter()
                .map(|(u, transport)| a2a_v1::AgentInterface { url: u, transport })
                .collect();

            let extensions = card
                .capabilities
                .extensions
                .unwrap_or_default()
                .into_iter()
                .map(|e| {
                    Ok(a2a_v1::AgentExtension {
                        uri: e.uri,
                        description: empty_if_none(e.description),
                        required: e.required.unwrap_or(false),
                        params: opt_json_to_struct(e.params)?,
                    })
                })
                .collect::<Result<Vec<_>, ConvertError>>()?;

            let security_schemes = card
                .security_schemes
                .unwrap_or_default()
                .into_iter()
                .map(|(k, v)| (k, a2a_v1::SecurityScheme::from(v)))
                .collect();

            let security = card
                .security_requirements
                .unwrap_or_default()
                .into_iter()
                .map(security_to_proto)
                .collect();

            let skills = card
                .skills
                .into_iter()
                .map(|s| a2a_v1::AgentSkill {
                    id: s.id,
                    name: s.name,
                    description: s.description,
                    tags: s.tags,
                    examples: s.examples.unwrap_or_default(),
                    input_modes: s.input_modes.unwrap_or_default(),
                    output_modes: s.output_modes.unwrap_or_default(),
                    security: s
                        .security_requirements
                        .unwrap_or_default()
                        .into_iter()
                        .map(security_to_proto)
                        .collect(),
                })
                .collect();

            let signatures = card
                .signatures
                .unwrap_or_default()
                .into_iter()
                .map(|s| {
                    Ok(a2a_v1::AgentCardSignature {
                        protected: s.protected,
                        signature: s.signature,
                        header: opt_json_to_struct(s.header)?,
                    })
                })
                .collect::<Result<Vec<_>, ConvertError>>()?;

            Ok(Self {
                protocol_version: V03_CARD_PROTOCOL_VERSION.to_owned(),
                name: card.name,
                description: card.description,
                url,
                preferred_transport,
                additional_interfaces,
                provider: card.provider.map(|p| a2a_v1::AgentProvider {
                    url: p.url,
                    organization: p.organization,
                }),
                version: card.version,
                documentation_url: empty_if_none(card.documentation_url),
                capabilities: Some(a2a_v1::AgentCapabilities {
                    streaming: card.capabilities.streaming.unwrap_or(false),
                    push_notifications: card.capabilities.push_notifications.unwrap_or(false),
                    extensions,
                }),
                security_schemes,
                security,
                default_input_modes: card.default_input_modes,
                default_output_modes: card.default_output_modes,
                skills,
                supports_authenticated_extended_card: card
                    .capabilities
                    .extended_agent_card
                    .unwrap_or(false),
                signatures,
            })
        }
    }
}
