// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The `CLIENT` span each call runs in, and the trace context it sends.
//!
//! One span per A2A call, opened after the interceptors have run and closed
//! when the response is in — or, for a streaming method, when the stream is
//! dropped, which is when the caller has finished consuming it. Retries
//! inside the transport are one call. Named, like the server's span, for the
//! fully qualified gRPC method, so a call and the server span it caused share
//! a name on every binding (ADR 0013).
//!
//! The attributes are the draft OpenTelemetry A2A conventions' `a2a.client`
//! span (`open-telemetry/semantic-conventions-genai` pull request #195 at
//! `842a839`, `model/a2a/spans.yaml`): `a2a.method.name`,
//! `a2a.protocol.version`, the message, task and context, the agent from its
//! card when the client was built from one, `server.address` and
//! `server.port`, and `error.type` on failure. As that file requires of A2A
//! instrumentation, nothing here reports a `GenAI` agent operation.
//!
//! Each attribute is recorded once, at the end, when its final value is
//! known: `tracing-opentelemetry` 0.34.0 exports a field recorded twice as two
//! attributes with one key.
//!
//! With the `otel` feature and a `tracing-opentelemetry` layer recording,
//! the call's `traceparent` names this span — so the agent called is a child
//! of the call, not of whatever was current — on transports that propagate
//! per-request W3C Trace Context (JSON-RPC, HTTP+JSON, gRPC headers, and
//! WebSocket in-band `params._meta`). [`ClientConfig::with_trace_propagation`](crate::ClientConfig::with_trace_propagation)
//! turns that off for a client calling agents that should not learn its
//! trace ids.

use std::sync::Arc;

use a2a_protocol_types::agent_card::AgentCard;

/// The agent's name, description and version from `card`, as a client's
/// spans carry them.
pub fn agent_identity(card: &AgentCard) -> Arc<(String, String, String)> {
    Arc::new((
        card.name.clone(),
        card.description.clone(),
        card.version.clone(),
    ))
}

mod peer;
pub use peer::Peer;

mod in_flight;
pub use in_flight::InFlight;

/// A call's span, from open to the recording of its outcome.
#[cfg(feature = "tracing")]
#[derive(Debug)]
pub struct CallSpan {
    pub(crate) span: tracing::Span,
    /// `rpc.system.name`, which decides the form of `rpc.status_code`.
    pub(crate) system: Option<&'static str>,
    task_id: Option<String>,
    context_id: Option<String>,
}

#[cfg(feature = "tracing")]
impl CallSpan {
    /// Opens the span for `method` and reads what the request says about
    /// its message, task and context.
    pub(crate) fn open(method: &str, peer: &Peer, params: &serde_json::Value) -> Self {
        let span = Self::new_span(method, peer);
        // With nothing recording, read nothing: a default build pays the
        // level check and no more.
        if span.is_disabled() {
            return Self {
                span,
                system: peer.system,
                task_id: None,
                context_id: None,
            };
        }
        record_agent(&span, peer);
        let message = params.get("message");
        if let Some(id) = message
            .and_then(|m| m.get("messageId"))
            .and_then(|v| v.as_str())
        {
            span.record("a2a.message.id", id);
        }
        let str_at = |v: Option<&serde_json::Value>, key: &str| {
            v.and_then(|v| v.get(key))
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned)
        };
        Self {
            span,
            system: peer.system,
            // A task-scoped request names its task as `id` (the task
            // methods) or `taskId` (push configuration); a send continuing
            // one names it on the message.
            task_id: if method.contains("PushNotificationConfig") {
                str_at(Some(params), "taskId")
            } else if message.is_some() {
                str_at(message, "taskId")
            } else {
                str_at(Some(params), "id")
            },
            context_id: str_at(message, "contextId"),
        }
    }

    /// Opens the span for a typed request without constructing a
    /// [`serde_json::Value`].
    pub(crate) fn open_typed(peer: &Peer, req: &crate::transport::TypedRequest) -> Self {
        use crate::transport::TypedRequest;

        let span = Self::new_span(req.method_name(), peer);
        if span.is_disabled() {
            return Self {
                span,
                system: peer.system,
                task_id: None,
                context_id: None,
            };
        }
        record_agent(&span, peer);
        let (task_id, context_id) = match req {
            TypedRequest::SendMessage(p) | TypedRequest::SendStreamingMessage(p) => {
                if let Some(msg) = p.message.as_ref() {
                    span.record("a2a.message.id", msg.id.as_ref());
                    (
                        msg.task_id.as_ref().map(|t| t.as_ref().to_owned()),
                        msg.context_id.as_ref().map(|c| c.as_ref().to_owned()),
                    )
                } else {
                    let first = p.artifact_updates_slice().first();
                    (
                        first
                            .filter(|u| !u.task_id.0.is_empty())
                            .map(|u| u.task_id.0.clone()),
                        first
                            .filter(|u| !u.context_id.0.is_empty())
                            .map(|u| u.context_id.0.clone()),
                    )
                }
            }
            TypedRequest::GetTask(p) => (Some(p.id.clone()), None),
            TypedRequest::CancelTask(p) => (Some(p.id.clone()), None),
            TypedRequest::SubscribeToTask(p) => (Some(p.id.clone()), None),
            TypedRequest::CreateTaskPushNotificationConfig(p) => (p.task_id.clone(), None),
            TypedRequest::GetTaskPushNotificationConfig(p) => (Some(p.task_id.clone()), None),
            TypedRequest::ListTaskPushNotificationConfigs(p) => (Some(p.task_id.clone()), None),
            TypedRequest::DeleteTaskPushNotificationConfig(p) => (Some(p.task_id.clone()), None),
            TypedRequest::ListTasks(_) | TypedRequest::GetExtendedAgentCard(_) => (None, None),
        };
        Self {
            span,
            system: peer.system,
            task_id,
            context_id,
        }
    }

    fn new_span(method: &str, peer: &Peer) -> tracing::Span {
        let qualified = qualified(method);
        // `docs/rpc/rpc-spans.md`: a span whose `rpc.method` is `_OTHER` is
        // named `{rpc.system.name}`, and carries the method as sent.
        let other = qualified == "_OTHER";
        tracing::info_span!(
            target: "a2a_protocol_client::rpc",
            "a2a.rpc.client",
            otel.name = if other { peer.system.unwrap_or(qualified) } else { qualified },
            otel.kind = "client",
            otel.status_code = tracing::field::Empty,
            rpc.system.name = peer.system,
            rpc.method = qualified,
            // On JSON-RPC the method as sent (`SendMessage`) always differs
            // from `rpc.method`, so it is Conditionally Required there.
            rpc.method_original = (other || peer.system == Some("jsonrpc")).then_some(method),
            jsonrpc.protocol.version = (peer.system == Some("jsonrpc")).then_some("2.0"),
            jsonrpc.request.id = tracing::field::Empty,
            a2a.method.name = method,
            a2a.protocol.version = a2a_protocol_types::A2A_VERSION,
            server.address = peer.address.as_deref(),
            server.port = peer.port,
            rpc.status_code = tracing::field::Empty,
            error.type = tracing::field::Empty,
            a2a.message.id = tracing::field::Empty,
            a2a.task.id = tracing::field::Empty,
            a2a.task.state = tracing::field::Empty,
            gen_ai.conversation.id = tracing::field::Empty,
            gen_ai.agent.name = tracing::field::Empty,
            gen_ai.agent.description = tracing::field::Empty,
            gen_ai.agent.version = tracing::field::Empty,
        )
    }

    /// Records what the agent's typed response says of its task.
    pub(crate) fn response_typed(&mut self, resp: &crate::transport::TypedResponse) {
        use crate::transport::TypedResponse;
        use a2a_protocol_types::responses::SendMessageResponse;

        if self.span.is_disabled() {
            return;
        }
        let task = match resp {
            TypedResponse::Task(t) => Some(t.as_ref()),
            TypedResponse::SendMessage(r) => match r.as_ref() {
                SendMessageResponse::Task(t) => Some(t),
                _ => None,
            },
            _ => None,
        };
        if let Some(task) = task {
            self.task_id = Some(task.id.as_ref().to_owned());
            self.context_id = Some(task.context_id.as_ref().to_owned());
            self.span
                .record("a2a.task.state", task_state_wire_name(task.status.state));
        }
    }

    /// Records what the agent's response, `result` — the response's JSON — says
    /// of its task: a task, bare or as a send's `{"task": …}`, names the task,
    /// its context and its state.
    pub(crate) fn response(&mut self, result: Option<&serde_json::Value>) {
        if self.span.is_disabled() {
            return;
        }
        let task = result.map(|r| r.get("task").unwrap_or(r));
        let state = task
            .and_then(|t| t.get("status"))
            .and_then(|s| s.get("state"))
            .and_then(|s| s.as_str());
        if let Some(state) = state {
            // Only a task carries a status; take its id and context too.
            let field = |k: &str| {
                task.and_then(|t| t.get(k))
                    .and_then(|v| v.as_str())
                    .map(ToOwned::to_owned)
            };
            self.task_id = field("id").or_else(|| self.task_id.take());
            self.context_id = field("contextId").or_else(|| self.context_id.take());
            self.span.record("a2a.task.state", state);
        }
    }

    /// Records how the call ended — `rpc.status_code`, and for a failure
    /// `error.type` and `Error` status — and the task and context it was
    /// about. Once: a field recorded twice is exported twice.
    pub(crate) fn end(&self, status: &Status) {
        if self.span.is_disabled() {
            return;
        }
        ended(&self.span, status);
        self.finish();
    }

    /// Records `id`, the JSON-RPC id the call's response answers (once: a
    /// field recorded twice is exported twice).
    pub(crate) fn request_id(&self, id: Option<&str>) {
        if let Some(id) = id {
            self.span.record("jsonrpc.request.id", id);
        }
    }

    /// Records the task and context the call was about.
    fn finish(&self) {
        if let Some(id) = &self.task_id {
            self.span.record("a2a.task.id", id.as_str());
        }
        if let Some(id) = &self.context_id {
            self.span.record("gen_ai.conversation.id", id.as_str());
        }
    }
}

#[cfg(feature = "tracing")]
tokio::task_local! {
    /// The JSON-RPC id the transport last sent for the call in this scope.
    static REQUEST_ID: std::sync::Arc<std::sync::Mutex<Option<String>>>;
}

/// Notes `id`, the JSON-RPC id a transport is sending, for the call's
/// `jsonrpc.request.id`. A retry sends a new id; the last one is the one
/// the response answers, so it replaces the earlier. Outside a call (a
/// transport used directly) there is no scope and nothing is noted.
#[cfg(feature = "tracing")]
pub fn note_request_id(id: &serde_json::Value) {
    if id.is_null() {
        return;
    }
    let _ = REQUEST_ID.try_with(|slot| {
        let rendered = match id {
            serde_json::Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        if let Ok(mut slot) = slot.lock() {
            *slot = Some(rendered);
        }
    });
}

/// Runs `send` with a slot for its JSON-RPC id, and returns what it
/// returned with the last id noted.
#[cfg(feature = "tracing")]
pub async fn noting_request_id<F: std::future::Future>(send: F) -> (F::Output, Option<String>) {
    let slot = std::sync::Arc::new(std::sync::Mutex::new(None));
    let output = REQUEST_ID.scope(std::sync::Arc::clone(&slot), send).await;
    let id = slot.lock().ok().and_then(|mut s| s.take());
    (output, id)
}

/// Records how a call ended on its span: `rpc.status_code`, and for a
/// failure `error.type` and `Error` status. Once per span: a field recorded
/// twice is exported twice.
#[cfg(feature = "tracing")]
pub fn ended(span: &tracing::Span, status: &Status) {
    if let Some(code) = status.code {
        span.record("rpc.status_code", code);
    }
    if let Some(error) = status.error {
        span.record("error.type", error);
        span.record("otel.status_code", "ERROR");
    }
}

/// How a call ended, as `rpc.status_code` and `error.type`.
#[cfg(feature = "tracing")]
#[derive(Clone, Copy, Debug, Default)]
pub struct Status {
    /// The status the agent answered with, in its binding's terms: the
    /// JSON-RPC error code, the HTTP status, the gRPC status name (`OK` on
    /// success) — as the server records the same call — or `None` where the
    /// binding has none (a successful JSON-RPC or HTTP+JSON call, or a call
    /// that failed before the agent answered).
    pub(crate) code: Option<&'static str>,
    /// For a failure, the status, or the failure's class when there is none
    /// (`docs/rpc/rpc-metrics.md`: "If a status code is returned and it
    /// indicates an error, `error.type` SHOULD be set to that status code").
    pub(crate) error: Option<&'static str>,
}

#[cfg(feature = "tracing")]
impl Status {
    /// A call on `system` that succeeded.
    pub(crate) const fn ok(system: Option<&str>) -> Self {
        Self {
            code: if grpc_coded(system) { Some("OK") } else { None },
            error: None,
        }
    }

    /// A call whose caller dropped it unfinished: no status came back.
    pub(crate) const fn cancelled() -> Self {
        Self {
            code: None,
            error: Some("cancelled"),
        }
    }

    /// A call on `system` that failed with `error`.
    pub(crate) fn failed(system: Option<&str>, error: &crate::error::ClientError) -> Self {
        use crate::error::ClientError as E;
        let code = match (error, system) {
            (E::Protocol(e), Some("jsonrpc")) => Some(error_code_str(e.code)),
            (E::Protocol(e), Some("a2a_http_json")) => {
                Some(http_status_label(e.code.http_status()))
            }
            (E::Protocol(e), _) if grpc_coded(system) => Some(e.code.grpc_status()),
            (E::UnexpectedStatus { status, .. }, Some("a2a_http_json")) => {
                Some(http_status_label(*status))
            }
            _ => None,
        };
        Self {
            error: Some(code.unwrap_or_else(|| error_type(error))),
            code,
        }
    }
}

/// Maps a standard JSON-RPC / A2A [`ErrorCode`] to its static wire number
/// string without heap allocation.
#[cfg(feature = "tracing")]
const fn error_code_str(code: a2a_protocol_types::error::ErrorCode) -> &'static str {
    use a2a_protocol_types::error::ErrorCode as C;
    match code {
        C::ParseError => "-32700",
        C::InvalidRequest => "-32600",
        C::MethodNotFound => "-32601",
        C::InvalidParams => "-32602",
        C::InternalError => "-32603",
        C::TaskNotFound => "-32001",
        C::TaskNotCancelable => "-32002",
        C::PushNotificationNotSupported => "-32003",
        C::UnsupportedOperation => "-32004",
        C::ContentTypeNotSupported => "-32005",
        C::InvalidAgentResponse => "-32006",
        C::ExtendedAgentCardNotConfigured => "-32007",
        C::ExtensionSupportRequired => "-32008",
        C::VersionNotSupported => "-32009",
        C::TaskGenerationMismatch => "-32010",
        _ => "_OTHER",
    }
}

/// Returns a bounded, zero-allocation metric label for a peer HTTP status code.
///
/// Standard RFC 9110 error statuses retain their exact code; non-standard codes
/// are bucketed into `"4xx"`, `"5xx"`, or `"other"` so quirky or hostile peers
/// returning arbitrary 3-digit codes cannot inflate metric series cardinality.
#[cfg(feature = "tracing")]
#[allow(clippy::match_overlapping_arm)]
pub(crate) const fn http_status_label(status: u16) -> &'static str {
    match status {
        400 => "400",
        401 => "401",
        402 => "402",
        403 => "403",
        404 => "404",
        405 => "405",
        406 => "406",
        407 => "407",
        408 => "408",
        409 => "409",
        410 => "410",
        411 => "411",
        412 => "412",
        413 => "413",
        414 => "414",
        415 => "415",
        416 => "416",
        417 => "417",
        421 => "421",
        422 => "422",
        426 => "426",
        428 => "428",
        429 => "429",
        431 => "431",
        451 => "451",
        500 => "500",
        501 => "501",
        502 => "502",
        503 => "503",
        504 => "504",
        505 => "505",
        507 => "507",
        508 => "508",
        510 => "510",
        511 => "511",
        400..=499 => "4xx",
        500..=599 => "5xx",
        _ => "other",
    }
}

/// Maps a [`TaskState`](a2a_protocol_types::task::TaskState) to its wire
/// `ProtoJSON` enum name without allocating.
#[cfg(feature = "tracing")]
const fn task_state_wire_name(state: a2a_protocol_types::task::TaskState) -> &'static str {
    use a2a_protocol_types::task::TaskState;
    match state {
        TaskState::Submitted => "TASK_STATE_SUBMITTED",
        TaskState::Working => "TASK_STATE_WORKING",
        TaskState::InputRequired => "TASK_STATE_INPUT_REQUIRED",
        TaskState::AuthRequired => "TASK_STATE_AUTH_REQUIRED",
        TaskState::Completed => "TASK_STATE_COMPLETED",
        TaskState::Failed => "TASK_STATE_FAILED",
        TaskState::Canceled => "TASK_STATE_CANCELED",
        TaskState::Rejected => "TASK_STATE_REJECTED",
        _ => "TASK_STATE_UNSPECIFIED",
    }
}

/// Whether `system` answers with gRPC's status codes, `OK` included: gRPC,
/// and SLIMRPC, which uses them.
#[cfg(feature = "tracing")]
const fn grpc_coded(system: Option<&str>) -> bool {
    match system {
        Some(s) => {
            let b = s.as_bytes();
            matches!(b, b"grpc" | b"slimrpc")
        }
        None => false,
    }
}

/// `gen_ai.agent.*` from the card the client was built from — "when
/// available from the Agent Card".
#[cfg(feature = "tracing")]
fn record_agent(span: &tracing::Span, peer: &Peer) {
    if let Some(agent) = &peer.agent {
        let (name, description, version) = &**agent;
        span.record("gen_ai.agent.name", name.as_str());
        if !description.is_empty() {
            span.record("gen_ai.agent.description", description.as_str());
        }
        if !version.is_empty() {
            span.record("gen_ai.agent.version", version.as_str());
        }
    }
}

/// The fully qualified gRPC method — `rpc.method` and the span's name — for
/// one of the client's method names, without allocating.
#[cfg(feature = "tracing")]
pub fn qualified(method: &str) -> &'static str {
    match method {
        "SendMessage" => "lf.a2a.v1.A2AService/SendMessage",
        "SendStreamingMessage" => "lf.a2a.v1.A2AService/SendStreamingMessage",
        "GetTask" => "lf.a2a.v1.A2AService/GetTask",
        "ListTasks" => "lf.a2a.v1.A2AService/ListTasks",
        "CancelTask" => "lf.a2a.v1.A2AService/CancelTask",
        "SubscribeToTask" => "lf.a2a.v1.A2AService/SubscribeToTask",
        "CreateTaskPushNotificationConfig" => {
            "lf.a2a.v1.A2AService/CreateTaskPushNotificationConfig"
        }
        "GetTaskPushNotificationConfig" => "lf.a2a.v1.A2AService/GetTaskPushNotificationConfig",
        "ListTaskPushNotificationConfigs" => "lf.a2a.v1.A2AService/ListTaskPushNotificationConfigs",
        "DeleteTaskPushNotificationConfig" => {
            "lf.a2a.v1.A2AService/DeleteTaskPushNotificationConfig"
        }
        "GetExtendedAgentCard" => "lf.a2a.v1.A2AService/GetExtendedAgentCard",
        _ => "_OTHER",
    }
}

/// The failure's class: the JSON-RPC error code an agent answered with, the
/// bounded HTTP status, or what went wrong — `error.type` when the binding has
/// no status for it ([`Status::failed`]).
#[cfg(feature = "tracing")]
pub const fn error_type(error: &crate::error::ClientError) -> &'static str {
    use crate::error::ClientError as E;
    match error {
        E::Protocol(e) => error_code_str(e.code),
        E::UnexpectedStatus { status, .. } => http_status_label(*status),
        E::Timeout(_) => "timeout",
        E::Http(_) | E::HttpClient(_) | E::Transport(_) => "transport",
        E::Serialization(_) => "serialization",
        E::InvalidEndpoint(_) => "invalid_endpoint",
        E::AuthRequired { .. } => "auth_required",
        E::InvalidAgentResponse(_) => "invalid_response",
        E::ContentNotVerified(_) => "content_not_verified",
        _ => "_OTHER",
    }
}

/// Makes the call a child of the ambient [`CurrentTrace`](crate::CurrentTrace)
/// when no recorded span is current, then writes its own context as the
/// call's `traceparent`.
#[cfg(feature = "otel")]
pub fn propagate(
    call: &CallSpan,
    peer: &Peer,
    enabled: bool,
    headers: &mut std::collections::HashMap<String, String>,
) {
    use a2a_protocol_types::trace_context::{TRACEPARENT_HEADER, TRACESTATE_HEADER, TraceContext};
    use opentelemetry::trace::TraceContextExt as _;
    use tracing_opentelemetry::OpenTelemetrySpanExt as _;

    if call.span.is_disabled() {
        return;
    }
    let current_is_recorded = tracing::Span::current()
        .context()
        .span()
        .span_context()
        .is_valid();
    if !current_is_recorded
        && let Some(parent) = crate::CurrentTrace::current()
            .as_ref()
            .and_then(remote_context)
    {
        let _ = call.span.set_parent(parent);
    }
    if !(enabled && peer.carries_trace_context) {
        return;
    }
    let context = call.span.context();
    let span = context.span();
    let sc = span.span_context();
    if !sc.is_valid() {
        // No OpenTelemetry layer records this span: leave whatever the
        // interceptors wrote.
        return;
    }
    if let Ok(trace) = TraceContext::from_bytes(
        sc.trace_id().to_bytes(),
        sc.span_id().to_bytes(),
        sc.trace_flags().to_u8(),
    ) {
        headers.insert(TRACEPARENT_HEADER.to_owned(), trace.traceparent());
        let state = sc.trace_state().header();
        if state.is_empty() {
            headers.remove(TRACESTATE_HEADER);
        } else {
            headers.insert(TRACESTATE_HEADER.to_owned(), state);
        }
    }
}

#[cfg(feature = "otel")]
pub fn remote_context(
    trace: &a2a_protocol_types::trace_context::TraceContext,
) -> Option<opentelemetry::Context> {
    use opentelemetry::trace::{
        SpanContext, SpanId, TraceContextExt as _, TraceFlags, TraceId, TraceState,
    };
    let state = trace
        .tracestate()
        .and_then(|s| s.parse::<TraceState>().ok())
        .unwrap_or_default();
    let context = SpanContext::new(
        TraceId::from_hex(trace.trace_id()).ok()?,
        SpanId::from_hex(trace.span_id()).ok()?,
        TraceFlags::new(trace.flags()),
        true,
        state,
    );
    Some(opentelemetry::Context::new().with_remote_span_context(context))
}

#[cfg(test)]
mod jsonrpc_tests;
#[cfg(test)]
pub mod tests;
