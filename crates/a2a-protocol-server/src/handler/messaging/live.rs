// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! `SendLiveMessage` bidirectional exchange and unified live-input delivery.
//!
//! Covers both native duplex transports (gRPC, WebSocket) and HTTP bindings
//! (JSON-RPC `SendLiveMessage`, HTTP+JSON `POST /message:live`, Axum) where a
//! call's payload and `Accept` field determine whether it opens a downlink or
//! acts as an uplink delivering input to an existing task.

use std::collections::HashMap;

use a2a_protocol_types::artifact::Artifact;
use a2a_protocol_types::error::ErrorCode;
use a2a_protocol_types::events::{StreamError, StreamResponse, TaskMessageUpdateEvent};
use a2a_protocol_types::message::MessageRole;
use a2a_protocol_types::params::{MessageSendParams, StreamRequest, StreamRequestPayload};
use a2a_protocol_types::responses::SendMessageResponse;
use a2a_protocol_types::task::{Task, TaskId};

use super::super::helpers::build_call_context;
use super::super::{RequestHandler, SendMessageResult};
use super::steer::running_state;
use super::user_artifacts::{effective_context_id, effective_task_id, reference_id_of};
use crate::call_context::CallContext;
use crate::error::{ServerError, ServerResult};
use crate::steering::{Refused, Steered};
use crate::store::tenant::TenantContext;
use crate::streaming::InMemoryQueueReader;

/// Default per-turn live-input inbox capacity when the legacy steering
/// extension is not configured.
pub(super) const DEFAULT_LIVE_INBOX_CAPACITY: usize = 64;

/// Result of opening a duplex live exchange with the first [`StreamRequest`].
#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
pub enum LiveOpenResult {
    /// Downlink stream opened and bound to `task_id`.
    Stream {
        /// The task this exchange is bound to (`None` only if the opening
        /// request produced a direct message with no task).
        task_id: Option<TaskId>,
        /// Downlink event reader for the exchange.
        reader: InMemoryQueueReader,
    },
    /// Opening request carried an unrecognized/empty payload or was declined
    /// with a caller-only non-fatal [`StreamError`].
    Error(StreamError),
}

/// Result of a single HTTP `SendLiveMessage` call (JSON-RPC, HTTP+JSON REST,
/// or Axum).
#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
pub enum LiveHttpResult {
    /// Downlink SSE stream for a subscription, a new task or a continuation.
    Stream(InMemoryQueueReader),
    /// Single `StreamResponse` (`task` acknowledgement or caller-only `error`
    /// for an uplink or unrecognized payload).
    Response(StreamResponse),
}

/// Outcome of attempting to deliver live input into a running turn.
pub(super) enum LiveDeliveryError {
    /// Caller-only non-fatal `StreamError` (never mutates task state/timeline/generation).
    Stream(StreamError),
    /// Fatal/RPC-level error.
    Rpc(ServerError),
}

impl From<ServerError> for LiveDeliveryError {
    fn from(err: ServerError) -> Self {
        Self::Rpc(err)
    }
}

/// Converts a [`ServerError`] into a caller-only [`StreamError`] with an
/// optional `reference_id`.
pub(crate) fn server_error_to_stream_error(
    err: &ServerError,
    reference_id: Option<String>,
) -> StreamError {
    let a2a = err.to_a2a_error();
    let code = error_code_str(a2a.code);
    let mut se = StreamError::new(code).with_message(a2a.message);
    if let Some(ref_id) = reference_id {
        se = se.with_reference_id(ref_id);
    }
    se
}

const fn error_code_str(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::InvalidParams => "INVALID_PARAMS",
        ErrorCode::InvalidRequest => "INVALID_REQUEST",
        ErrorCode::TaskNotFound => "TASK_NOT_FOUND",
        ErrorCode::TaskNotCancelable => "TASK_NOT_CANCELABLE",
        ErrorCode::UnsupportedOperation => "UNSUPPORTED_OPERATION",
        ErrorCode::ContentTypeNotSupported => "CONTENT_TYPE_NOT_SUPPORTED",
        ErrorCode::PushNotificationNotSupported => "PUSH_NOTIFICATION_NOT_SUPPORTED",
        ErrorCode::InvalidAgentResponse => "INVALID_AGENT_RESPONSE",
        ErrorCode::ExtendedAgentCardNotConfigured => "EXTENDED_AGENT_CARD_NOT_CONFIGURED",
        ErrorCode::ExtensionSupportRequired => "EXTENSION_SUPPORT_REQUIRED",
        ErrorCode::VersionNotSupported => "VERSION_NOT_SUPPORTED",
        ErrorCode::TaskGenerationMismatch => "TASK_GENERATION_MISMATCH",
        ErrorCode::ParseError => "PARSE_ERROR",
        ErrorCode::MethodNotFound => "METHOD_NOT_FOUND",
        ErrorCode::InternalError => "INTERNAL_ERROR",
        _ => "STREAM_ERROR",
    }
}

/// Whether `err` is a call-level failure that must fail an HTTP `SendLiveMessage`
/// call with the binding's ordinary error response rather than a `StreamError`.
fn is_call_level_error(err: &ServerError) -> bool {
    if err.auth_rejection().is_some() {
        return true;
    }
    match err {
        ServerError::TaskNotFound(_)
        | ServerError::UnsupportedOperation(_)
        | ServerError::PayloadTooLarge(_)
        | ServerError::Overloaded(_)
        | ServerError::Halted(_) => true,
        ServerError::Protocol(a2a) => matches!(
            a2a.code,
            ErrorCode::TaskNotFound
                | ErrorCode::UnsupportedOperation
                | ErrorCode::VersionNotSupported
                | ErrorCode::ExtensionSupportRequired
                | ErrorCode::PushNotificationNotSupported
        ),
        _ => false,
    }
}

/// Returns the effective tenant declared anywhere on `req` (outer `tenant`
/// first, falling back to inner `request.tenant` or `subscribe.tenant`).
#[cfg(any(feature = "grpc", feature = "websocket"))]
pub(crate) fn stream_request_tenant(req: &StreamRequest) -> Option<String> {
    if let Some(t) = req.tenant.as_deref().filter(|s| !s.is_empty()) {
        return Some(t.to_owned());
    }
    match req.payload.as_ref() {
        Some(StreamRequestPayload::Request(p)) => p
            .tenant
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        Some(StreamRequestPayload::Subscribe(s)) => s
            .tenant
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        _ => None,
    }
}

/// Validates that a subsequent duplex uplink's tenant matches `bound_tenant`,
/// inheriting `bound_tenant` when the uplink omitted `tenant`.
#[cfg(any(feature = "grpc", feature = "websocket"))]
#[allow(clippy::result_large_err)]
pub(crate) fn bind_duplex_uplink_tenant(
    req: &mut StreamRequest,
    bound_tenant: Option<&str>,
) -> Result<(), StreamError> {
    let incoming = stream_request_tenant(req);
    match (bound_tenant, incoming.as_deref()) {
        (Some(expected), Some(got)) if expected != got => {
            return Err(StreamError::new("INVALID_PARAMS").with_message(format!(
                "request targets tenant '{got}', but this live exchange is bound to tenant '{expected}'"
            )));
        }
        (None, Some(got)) => {
            return Err(StreamError::new("INVALID_PARAMS").with_message(format!(
                "request targets tenant '{got}', but this live exchange is bound to the default tenant"
            )));
        }
        (Some(expected), None) => {
            req.tenant = Some(expected.to_owned());
            if let Some(StreamRequestPayload::Request(params)) = req.payload.as_mut() {
                params.tenant = Some(expected.to_owned());
            }
        }
        (Some(_), Some(_)) | (None, None) => {}
    }
    Ok(())
}

/// Returns `true` when `params` names an existing task (either via
/// `message.task_id`, or because `message` is absent so `artifact_updates`
/// targets an existing task).
pub(crate) fn request_names_task(params: &MessageSendParams) -> bool {
    params.message.is_none() || effective_task_id(params).is_some()
}

impl RequestHandler {
    /// Unified mid-task live-input delivery into an actively running turn.
    ///
    /// Used by both A2A v1.1 `SendMessage` targeting a `WORKING`/`SUBMITTED`
    /// task and `SendLiveMessage` uplink frames. Writes `MessageUpdate` and
    /// `ArtifactUpdate` events through the running queue writer so single-writer
    /// persistence, contiguous generation, event logging, live fan-out, and
    /// push filtering are guaranteed with zero store races.
    #[allow(clippy::too_many_lines, clippy::result_large_err)]
    pub(super) async fn deliver_to_running_task(
        &self,
        task_id: &TaskId,
        params: &MessageSendParams,
        call: &CallContext,
        is_live_exchange: bool,
    ) -> Result<Option<Task>, LiveDeliveryError> {
        let Some(task) = self
            .task_store
            .get(task_id)
            .await
            .map_err(ServerError::from)?
        else {
            return Ok(None);
        };
        if !running_state(task.status.state) {
            return Ok(None);
        }
        if effective_context_id(params).is_some_and(|cid| *cid != task.context_id) {
            if is_live_exchange {
                let mut se = StreamError::new("INVALID_PARAMS")
                    .with_message("contextId does not match the target task's contextId");
                if let Some(rid) = reference_id_of(params) {
                    se = se.with_reference_id(rid);
                }
                return Err(LiveDeliveryError::Stream(se));
            }
            return Ok(None);
        }

        let partition = TenantContext::partition();
        let Some(turn) = self.running_turn(task_id, &partition).await else {
            return Ok(None);
        };
        let Some(writer) = self.event_queue_manager.writer(task_id).await else {
            return Ok(None);
        };

        // Optimistic concurrency check against the freshest known generation.
        if let Some(expected) = params
            .configuration
            .as_ref()
            .and_then(|c| c.if_generation_match)
        {
            let actual = writer.current_generation().max(task.generation_value());
            if actual != expected {
                let err = ServerError::Protocol(
                    a2a_protocol_types::error::A2aError::task_generation_mismatch(
                        task_id, expected, actual,
                    ),
                );
                return if is_live_exchange {
                    Err(LiveDeliveryError::Stream(server_error_to_stream_error(
                        &err,
                        reference_id_of(params),
                    )))
                } else {
                    Err(LiveDeliveryError::Rpc(err))
                };
            }
        }

        // Lineage and halt checks (same checks as steering).
        let (lineage, _) = super::super::lineage::of_turn_opt(
            params.message.as_ref(),
            Some(&task),
            task.context_id.0.as_str(),
        )?;
        self.refuse_if_halted_for(&lineage.root, call.caller_identity())
            .await?;

        // Pre-validate every client artifact update sequentially against live
        // artifact ownership policy AND artifact/part caps BEFORE any side
        // effects (push config registration, event writes, or inbox push), so
        // any refusal leaves state/timeline/generation/subscribers untouched.
        let mut live_artifacts = writer.artifact_states();
        for art in task.artifacts.iter().flatten() {
            live_artifacts.entry(art.id.clone()).or_insert_with(|| {
                let role = art
                    .role
                    .filter(|r| *r != MessageRole::Unspecified)
                    .unwrap_or(MessageRole::Agent);
                (role, art.parts.len())
            });
        }
        for update in params.artifact_updates_slice() {
            if let Some(&(role, prev_parts)) = live_artifacts.get(&update.artifact.id) {
                let mut existing_art = task
                    .artifacts
                    .iter()
                    .flatten()
                    .find(|a| a.id == update.artifact.id)
                    .cloned()
                    .unwrap_or_else(|| {
                        Artifact::unchecked(
                            update.artifact.id.clone(),
                            update.artifact.parts.clone(),
                        )
                    });
                existing_art.role = Some(role);
                if let Err(a2a_err) =
                    self.executor
                        .allow_user_artifact_update(&task, &existing_art, update)
                {
                    return if is_live_exchange {
                        Err(LiveDeliveryError::Stream(
                            StreamError::new(error_code_str(a2a_err.code))
                                .with_message(a2a_err.message)
                                .with_reference_id(update.artifact.id.0.clone()),
                        ))
                    } else {
                        Err(LiveDeliveryError::Rpc(ServerError::Protocol(a2a_err)))
                    };
                }
                let next_parts = if update.append == Some(true) {
                    let combined = prev_parts.saturating_add(update.artifact.parts.len());
                    if combined > self.limits.max_parts_per_artifact {
                        let msg = format!(
                            "appending to artifact '{}' exceeds max_parts_per_artifact ({})",
                            update.artifact.id, self.limits.max_parts_per_artifact
                        );
                        return if is_live_exchange {
                            Err(LiveDeliveryError::Stream(
                                StreamError::new("INVALID_PARAMS")
                                    .with_message(msg)
                                    .with_reference_id(update.artifact.id.0.clone()),
                            ))
                        } else {
                            Err(LiveDeliveryError::Rpc(ServerError::InvalidParams(msg)))
                        };
                    }
                    combined
                } else {
                    update.artifact.parts.len()
                };
                live_artifacts.insert(update.artifact.id.clone(), (role, next_parts));
            } else {
                if live_artifacts.len() >= self.limits.max_artifacts_per_task {
                    let msg = format!(
                        "task '{}' already holds the maximum of {} artifacts",
                        task.id, self.limits.max_artifacts_per_task
                    );
                    return if is_live_exchange {
                        Err(LiveDeliveryError::Stream(
                            StreamError::new("INVALID_PARAMS")
                                .with_message(msg)
                                .with_reference_id(update.artifact.id.0.clone()),
                        ))
                    } else {
                        Err(LiveDeliveryError::Rpc(ServerError::InvalidParams(msg)))
                    };
                }
                live_artifacts.insert(
                    update.artifact.id.clone(),
                    (MessageRole::User, update.artifact.parts.len()),
                );
            }
        }

        // Executor-level live admission check BEFORE any mutation.
        if let Err(mut stream_err) = self.executor.admit_live_input(&task, params) {
            if stream_err.reference_id.is_none()
                && let Some(rid) = reference_id_of(params)
            {
                stream_err = stream_err.with_reference_id(rid);
            }
            return Err(LiveDeliveryError::Stream(stream_err));
        }

        // Atomically reserve an inbox slot BEFORE registering inline push
        // configs or emitting any events, so a full inbox refuses cleanly
        // with zero state/generation/subscriber mutation (spec §3.1.12).
        let reservation = match turn.inbox() {
            Some(inbox) => match inbox.try_reserve() {
                Ok(res) => Some(res),
                Err(Refused::Closed) => return Ok(None),
                Err(Refused::Full) => {
                    let err = ServerError::Overloaded(format!(
                        "the live inbox of task {task_id} is full; retry later"
                    ));
                    return if is_live_exchange {
                        Err(LiveDeliveryError::Stream(server_error_to_stream_error(
                            &err,
                            reference_id_of(params),
                        )))
                    } else {
                        Err(LiveDeliveryError::Rpc(err))
                    };
                }
            },
            None => None,
        };

        // Register inline push config only after every refusal check and inbox
        // reservation has succeeded (spec §3.1.12).
        if let Some(cfg) = params.configuration.as_ref()
            && cfg.task_push_notification_config.is_some()
        {
            let _ = self
                .register_inline_push_config(Some(cfg), task_id, false, call.protocol_version())
                .await?;
        }

        // Emit events through the running queue writer (single writer ->
        // contiguous generation, event log, live fan-out, push filtering).
        let mut last_seq: Option<u64> = None;
        if let Some(ref msg) = params.message {
            let msg_update = StreamResponse::MessageUpdate(TaskMessageUpdateEvent::new(
                task.id.clone(),
                task.context_id.clone(),
                msg.clone(),
            ));
            let seq = writer.write_returning_seq(msg_update).await.map_err(|e| {
                if is_live_exchange {
                    LiveDeliveryError::Stream(server_error_to_stream_error(
                        &ServerError::Protocol(e),
                        reference_id_of(params),
                    ))
                } else {
                    LiveDeliveryError::Rpc(ServerError::Protocol(e))
                }
            })?;
            last_seq = Some(seq);
        }

        let mut prepared_updates = Vec::with_capacity(params.artifact_updates_slice().len());
        for update in params.artifact_updates_slice() {
            let mut ev = update.clone();
            ev.task_id = task.id.clone();
            ev.context_id = task.context_id.clone();
            ev.generation = None;
            ev.artifact.start_generation = None;
            ev.artifact.end_generation = None;
            ev.artifact.updated_at = None;
            // New client-created artifacts get ROLE_USER; existing artifacts
            // keep their original role in `preview_v11_stamp`.
            ev.artifact.role = Some(MessageRole::User);
            let seq = writer
                .write_returning_seq(StreamResponse::ArtifactUpdate(ev.clone()))
                .await
                .map_err(|e| {
                    if is_live_exchange {
                        LiveDeliveryError::Stream(server_error_to_stream_error(
                            &ServerError::Protocol(e),
                            Some(update.artifact.id.0.clone()),
                        ))
                    } else {
                        LiveDeliveryError::Rpc(ServerError::Protocol(e))
                    }
                })?;
            last_seq = Some(seq);
            prepared_updates.push(ev);
        }

        // Commit into the reserved inbox slot (guaranteed not to fail Full).
        if let Some(res) = reservation {
            let from = call.caller_identity().map(str::to_owned);
            let steered = if let Some(ref msg) = params.message {
                Steered::new(msg.clone(), from).with_artifact_updates(prepared_updates)
            } else {
                Steered::artifact_only(prepared_updates, from)
            };
            res.commit(steered);
        }

        // Wait briefly for the background processor to persist our writes so
        // the returned Task snapshot reflects the updated generation/state.
        let updated = if let Some(seq) = last_seq {
            let deadline = crate::deadline::tokio_from_now(self.limits.subscribe_replay_catchup);
            let read = writer
                .applied_mark()
                .read_through(seq, deadline, || self.task_store.get(task_id))
                .await;
            match read.value {
                Ok(Some(fresh)) => fresh,
                _ => self
                    .task_store
                    .get(task_id)
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or(task),
            }
        } else {
            task
        };

        Ok(Some(updated))
    }

    /// Opens a native duplex `SendLiveMessage` exchange (gRPC / WebSocket)
    /// from the client's first [`StreamRequest`].
    ///
    /// # Errors
    ///
    /// Returns call-level [`ServerError`]s (e.g. `UnsupportedOperation` when
    /// streaming is not supported, `TaskNotFound` when subscribing to a
    /// nonexistent task, or auth/extension failures).
    pub async fn on_send_live_open(
        &self,
        req: StreamRequest,
        headers: Option<&HashMap<String, String>>,
    ) -> ServerResult<LiveOpenResult> {
        self.metrics.on_request("SendLiveMessage");
        let start = std::time::Instant::now();
        let res = self.send_live_open_inner(req, headers).await;
        let elapsed = start.elapsed();
        match &res {
            Ok(_) => {
                self.metrics.on_response("SendLiveMessage");
                self.metrics.on_latency("SendLiveMessage", elapsed);
            }
            Err(e) => {
                self.metrics.on_error("SendLiveMessage", e.metric_label());
                self.metrics.on_latency("SendLiveMessage", elapsed);
            }
        }
        res
    }

    async fn send_live_open_inner(
        &self,
        req: StreamRequest,
        headers: Option<&HashMap<String, String>>,
    ) -> ServerResult<LiveOpenResult> {
        self.ensure_streaming_supported()?;
        let StreamRequest {
            tenant, payload, ..
        } = req;
        match payload {
            Some(StreamRequestPayload::Subscribe(mut sub)) => {
                if sub.tenant.is_none() {
                    sub.tenant = tenant;
                }
                let task_id = TaskId::new(sub.id.clone());
                let reader = self.on_subscribe_to_task(sub, headers).await?;
                Ok(LiveOpenResult::Stream {
                    task_id: Some(task_id),
                    reader,
                })
            }
            Some(StreamRequestPayload::Request(mut params)) => {
                if params.tenant.is_none() {
                    params.tenant = tenant;
                }
                let (task_id, reader) = self.send_message_for_live(*params, headers).await?;
                Ok(LiveOpenResult::Stream { task_id, reader })
            }
            None => {
                // Still run auth/tenant/extension admission on unknown opening payload.
                let call_ctx =
                    build_call_context("SendLiveMessage", headers, self.inbound_trace_policy);
                let mut call = self.interceptors.begin(&call_ctx);
                let resolved = match self
                    .admit_auth_and_resolve(&mut call, &call_ctx, tenant.as_deref())
                    .await
                {
                    Ok(t) => t,
                    Err(e) => return call.finish(Err(e)).await,
                };
                TenantContext::scope_request(resolved, async {
                    let check = async {
                        self.admit_post_tenant(&mut call, &call_ctx).await?;
                        self.ensure_required_extensions(&call_ctx)?;
                        Ok(LiveOpenResult::Error(
                            StreamError::new("UNSUPPORTED_REQUEST")
                                .with_message("unrecognized or empty StreamRequest payload"),
                        ))
                    }
                    .await;
                    call.finish(check).await
                })
                .await
            }
            Some(_) => Ok(LiveOpenResult::Error(
                StreamError::new("UNSUPPORTED_REQUEST")
                    .with_message("unrecognized StreamRequest payload variant"),
            )),
        }
    }

    /// Processes a subsequent uplink [`StreamRequest`] on an open duplex live
    /// exchange bound to `bound_task_id`.
    ///
    /// Always returns `Err(StreamError)` on per-request rejections so the
    /// caller receives a caller-only `StreamError` and the exchange stays open.
    ///
    /// # Errors
    ///
    /// Returns [`StreamError`] when the uplink frame is rejected.
    #[allow(clippy::result_large_err)]
    pub async fn on_send_live_uplink(
        &self,
        bound_task_id: &TaskId,
        req: StreamRequest,
        headers: Option<&HashMap<String, String>>,
    ) -> Result<Option<Task>, StreamError> {
        let StreamRequest {
            tenant, payload, ..
        } = req;
        match payload {
            None => Err(StreamError::new("UNSUPPORTED_REQUEST")
                .with_message("unrecognized or empty StreamRequest payload")),
            Some(StreamRequestPayload::Subscribe(_)) => Err(StreamError::new("INVALID_REQUEST")
                .with_message(
                    "subscribe is only permitted as the opening request of a live exchange",
                )),
            Some(StreamRequestPayload::Request(mut params)) => {
                if params.tenant.is_none() {
                    params.tenant = tenant;
                }
                let ref_id = reference_id_of(&params);
                if let Some(named) = effective_task_id(&params) {
                    if named != bound_task_id {
                        let mut se = StreamError::new("INVALID_PARAMS").with_message(format!(
                            "request targets task '{named}', but this live exchange is bound to '{bound_task_id}'"
                        ));
                        if let Some(rid) = ref_id {
                            se = se.with_reference_id(rid);
                        }
                        return Err(se);
                    }
                } else {
                    // Bind an uplink frame that omitted taskId to the exchange's task.
                    if let Some(msg) = params.message.as_mut() {
                        msg.task_id = Some(bound_task_id.clone());
                    }
                    for u in params.artifact_updates.iter_mut().flatten() {
                        if u.task_id.0.is_empty() {
                            u.task_id = bound_task_id.clone();
                        }
                    }
                }
                self.deliver_live_uplink(bound_task_id, *params, headers)
                    .await
                    .map(Some)
            }
            Some(_) => Err(StreamError::new("UNSUPPORTED_REQUEST")
                .with_message("unrecognized StreamRequest payload variant")),
        }
    }

    /// Handles a single HTTP `SendLiveMessage` call (JSON-RPC, HTTP+JSON REST,
    /// or Axum) per the HTTP live-exchange payload-routing rules:
    ///
    /// - `subscribe` -> SSE downlink
    /// - `request` naming no task -> SSE downlink
    /// - `request` naming a task and accepting SSE -> continuation downlink
    /// - other `request` naming a task -> uplink returning one acknowledgement
    ///   (`task` or `error`)
    /// - empty/unrecognized payload -> single `StreamResponse::Error`
    ///
    /// # Errors
    ///
    /// Returns call-level [`ServerError`]s (auth, unsupported operation,
    /// `TaskNotFoundError`, required extensions). Per-request rejections on
    /// uplinks are returned inside `Ok(LiveHttpResult::Response(StreamResponse::Error(..)))`.
    pub async fn on_send_live_http(
        &self,
        req: StreamRequest,
        headers: Option<&HashMap<String, String>>,
    ) -> ServerResult<LiveHttpResult> {
        self.metrics.on_request("SendLiveMessage");
        let start = std::time::Instant::now();
        let res = self.send_live_http_inner(req, headers).await;
        let elapsed = start.elapsed();
        match &res {
            Ok(_) => {
                self.metrics.on_response("SendLiveMessage");
                self.metrics.on_latency("SendLiveMessage", elapsed);
            }
            Err(e) => {
                self.metrics.on_error("SendLiveMessage", e.metric_label());
                self.metrics.on_latency("SendLiveMessage", elapsed);
            }
        }
        res
    }

    async fn send_live_http_inner(
        &self,
        req: StreamRequest,
        headers: Option<&HashMap<String, String>>,
    ) -> ServerResult<LiveHttpResult> {
        self.ensure_streaming_supported()?;
        let StreamRequest {
            tenant, payload, ..
        } = req;
        match payload {
            Some(StreamRequestPayload::Subscribe(mut sub)) => {
                if sub.tenant.is_none() {
                    sub.tenant = tenant;
                }
                let reader = self.on_subscribe_to_task(sub, headers).await?;
                Ok(LiveHttpResult::Stream(reader))
            }
            Some(StreamRequestPayload::Request(mut params)) => {
                if params.tenant.is_none() {
                    params.tenant = tenant;
                }
                // §3.1.12 permits opening a stream on an existing task.
                // A task ID alone cannot distinguish that from a later
                // short-lived input. Only an explicit, positive SSE range
                // requests the downlink, even if JSON errors are accepted.
                let wants_stream = headers.and_then(|h| h.get("accept")).is_some_and(|accept| {
                    crate::dispatch::rest::media_type::asks_for_event_stream(accept)
                });
                if request_names_task(&params) && !wants_stream {
                    self.handle_http_live_uplink(*params, headers).await
                } else {
                    let (_task_id, reader) = self.send_message_for_live(*params, headers).await?;
                    Ok(LiveHttpResult::Stream(reader))
                }
            }
            None => {
                let call_ctx =
                    build_call_context("SendLiveMessage", headers, self.inbound_trace_policy);
                let mut call = self.interceptors.begin(&call_ctx);
                let resolved = match self
                    .admit_auth_and_resolve(&mut call, &call_ctx, tenant.as_deref())
                    .await
                {
                    Ok(t) => t,
                    Err(e) => return call.finish(Err(e)).await,
                };
                TenantContext::scope_request(resolved, async {
                    let out = async {
                        self.admit_post_tenant(&mut call, &call_ctx).await?;
                        self.ensure_required_extensions(&call_ctx)?;
                        Ok(LiveHttpResult::Response(StreamResponse::Error(
                            StreamError::new("UNSUPPORTED_REQUEST")
                                .with_message("unrecognized or empty StreamRequest payload"),
                        )))
                    }
                    .await;
                    call.finish(out).await
                })
                .await
            }
            Some(_) => Ok(LiveHttpResult::Response(StreamResponse::Error(
                StreamError::new("UNSUPPORTED_REQUEST")
                    .with_message("unrecognized StreamRequest payload variant"),
            ))),
        }
    }

    /// Executes an HTTP live uplink call naming a task, distinguishing
    /// call-level errors (`Err(ServerError)`) from per-request `StreamError`s
    /// (`Ok(LiveHttpResult::Response(StreamResponse::Error(..)))`).
    async fn handle_http_live_uplink(
        &self,
        mut params: MessageSendParams,
        headers: Option<&HashMap<String, String>>,
    ) -> ServerResult<LiveHttpResult> {
        let ref_id = reference_id_of(&params);
        let mut call_ctx =
            build_call_context("SendLiveMessage", headers, self.inbound_trace_policy);
        if let Some(tid) = effective_task_id(&params) {
            call_ctx = call_ctx.with_task_id(tid.as_ref());
        }
        let mut call = self.interceptors.begin(&call_ctx);
        let tenant = match self
            .admit_auth_and_resolve(&mut call, &call_ctx, params.tenant.as_deref())
            .await
        {
            Ok(t) => t,
            Err(e) => return call.finish(Err(e)).await,
        };
        TenantContext::scope_request(tenant, async {
            let inner = async {
                self.admit_post_tenant(&mut call, &call_ctx).await?;
                self.ensure_required_extensions(&call_ctx)?;
                if let Some(msg) = params.message.as_ref() {
                    self.ensure_review_answers_an_approval(&call_ctx, msg)?;
                }
                if self.plugins.has_content_hooks()
                    && let Some(msg) = params.message.as_mut()
                {
                    Box::pin(self.plugins.inspect_inbound_message(&call_ctx, msg)).await?;
                }
                if let Err(err) = self.validate_send_params(&mut params) {
                    if is_call_level_error(&err) {
                        return Err(err);
                    }
                    return Ok(LiveHttpResult::Response(StreamResponse::Error(
                        server_error_to_stream_error(&err, ref_id),
                    )));
                }
                let Some(task_id) = effective_task_id(&params).cloned() else {
                    return Ok(LiveHttpResult::Response(StreamResponse::Error(
                        StreamError::new("INVALID_PARAMS")
                            .with_message("uplink request must name a taskId"),
                    )));
                };
                // Check task existence up front so missing tasks fail the call
                // with `TaskNotFoundError`.
                let Some(existing) = self.task_store.get(&task_id).await? else {
                    return Err(ServerError::TaskNotFound(task_id));
                };
                if existing.status.state.is_terminal() {
                    let mut se = StreamError::new("UNSUPPORTED_OPERATION").with_message(format!(
                        "task {task_id} is in terminal state '{}' and cannot accept live input",
                        existing.status.state
                    ));
                    if let Some(rid) = ref_id {
                        se = se.with_reference_id(rid);
                    }
                    return Ok(LiveHttpResult::Response(StreamResponse::Error(se)));
                }
                match self
                    .deliver_to_running_task(&task_id, &params, &call_ctx, true)
                    .await
                {
                    Ok(Some(task)) => {
                        return Ok(LiveHttpResult::Response(StreamResponse::Task(task)));
                    }
                    Ok(None) => {}
                    Err(LiveDeliveryError::Stream(se)) => {
                        return Ok(LiveHttpResult::Response(StreamResponse::Error(se)));
                    }
                    Err(LiveDeliveryError::Rpc(err)) => {
                        if is_call_level_error(&err) {
                            return Err(err);
                        }
                        return Ok(LiveHttpResult::Response(StreamResponse::Error(
                            server_error_to_stream_error(&err, ref_id),
                        )));
                    }
                }
                // Task is parked (e.g. INPUT_REQUIRED / AUTH_REQUIRED): run
                // executor live-admission check before committing continuation.
                if let Err(mut stream_err) = self.executor.admit_live_input(&existing, &params) {
                    if stream_err.reference_id.is_none()
                        && let Some(rid) = ref_id
                    {
                        stream_err = stream_err.with_reference_id(rid);
                    }
                    return Ok(LiveHttpResult::Response(StreamResponse::Error(stream_err)));
                }
                let mut cfg = params.configuration.take().unwrap_or_default();
                cfg.return_immediately = Some(true);
                params.configuration = Some(cfg);
                match Box::pin(self.commit_live_continuation(params, &call_ctx)).await {
                    Ok(task) => Ok(LiveHttpResult::Response(StreamResponse::Task(task))),
                    Err(err) => {
                        if is_call_level_error(&err) {
                            Err(err)
                        } else {
                            Ok(LiveHttpResult::Response(StreamResponse::Error(
                                server_error_to_stream_error(&err, ref_id),
                            )))
                        }
                    }
                }
            }
            .await;
            call.finish(inner).await
        })
        .await
    }

    /// Delivers a duplex uplink `MessageSendParams` to `task_id` (either into
    /// a running turn or as a continuation of a parked turn), converting any
    /// rejection into a caller-only [`StreamError`].
    #[allow(clippy::result_large_err)]
    async fn deliver_live_uplink(
        &self,
        task_id: &TaskId,
        mut params: MessageSendParams,
        headers: Option<&HashMap<String, String>>,
    ) -> Result<Task, StreamError> {
        let ref_id = reference_id_of(&params);
        let call_ctx = build_call_context("SendLiveMessage", headers, self.inbound_trace_policy)
            .with_task_id(task_id.as_ref());
        let mut call = self.interceptors.begin(&call_ctx);
        let tenant = match self
            .admit_auth_and_resolve(&mut call, &call_ctx, params.tenant.as_deref())
            .await
        {
            Ok(t) => t,
            Err(e) => {
                let err = match call.finish::<()>(Err(e)).await {
                    Err(err) => err,
                    Ok(()) => ServerError::Internal("admission rejected without error".into()),
                };
                return Err(server_error_to_stream_error(&err, ref_id));
            }
        };
        TenantContext::scope_request(tenant, async {
            let inner: Result<Task, StreamError> = async {
                self.admit_post_tenant(&mut call, &call_ctx)
                    .await
                    .map_err(|e| server_error_to_stream_error(&e, ref_id.clone()))?;
                self.ensure_required_extensions(&call_ctx)
                    .map_err(|e| server_error_to_stream_error(&e, ref_id.clone()))?;
                if let Some(msg) = params.message.as_ref() {
                    self.ensure_review_answers_an_approval(&call_ctx, msg)
                        .map_err(|e| server_error_to_stream_error(&e, ref_id.clone()))?;
                }
                if self.plugins.has_content_hooks()
                    && let Some(msg) = params.message.as_mut()
                {
                    Box::pin(self.plugins.inspect_inbound_message(&call_ctx, msg))
                        .await
                        .map_err(|e| server_error_to_stream_error(&e, ref_id.clone()))?;
                }
                self.validate_send_params(&mut params)
                    .map_err(|e| server_error_to_stream_error(&e, ref_id.clone()))?;

                match self
                    .deliver_to_running_task(task_id, &params, &call_ctx, true)
                    .await
                {
                    Ok(Some(task)) => return Ok(task),
                    Ok(None) => {}
                    Err(LiveDeliveryError::Stream(se)) => return Err(se),
                    Err(LiveDeliveryError::Rpc(e)) => {
                        return Err(server_error_to_stream_error(&e, ref_id.clone()));
                    }
                }

                // Not running (e.g. parked at INPUT_REQUIRED): check executor
                // live-admission policy before continuing asynchronously inside
                // the already-admitted scope so the open downlink receives the
                // turn's events via its reattach hook.
                if let Ok(Some(existing)) = self.task_store.get(task_id).await
                    && let Err(mut stream_err) = self.executor.admit_live_input(&existing, &params)
                {
                    if stream_err.reference_id.is_none()
                        && let Some(rid) = ref_id
                    {
                        stream_err = stream_err.with_reference_id(rid);
                    }
                    return Err(stream_err);
                }
                let mut cfg = params.configuration.take().unwrap_or_default();
                cfg.return_immediately = Some(true);
                params.configuration = Some(cfg);
                Box::pin(self.commit_live_continuation(params, &call_ctx))
                    .await
                    .map_err(|e| server_error_to_stream_error(&e, ref_id.clone()))
            }
            .await;
            let _ = call.finish(Ok(())).await;
            inner
        })
        .await
    }

    /// Commits a non-blocking continuation turn for a parked task inside an
    /// already-authenticated and tenant-scoped live uplink call.
    async fn commit_live_continuation(
        &self,
        params: MessageSendParams,
        call_ctx: &CallContext,
    ) -> ServerResult<Task> {
        let (mode, committed) = self
            .validate_and_commit(params, false, true, call_ctx)
            .await?;
        let response = match committed {
            super::Committed::Replay(task) => {
                Box::pin(self.respond_replay(*task, false, mode)).await
            }
            super::Committed::Waiting(task) => {
                Box::pin(self.respond_waiting(*task, false, mode)).await
            }
            super::Committed::Steered(task) | super::Committed::LiveDelivered(task) => {
                Box::pin(self.respond_steered(*task, false, true, mode)).await
            }
            super::Committed::Started(started) => Ok(self
                .respond_in_background(*started, false, true, mode)
                .await),
        }?;
        match response {
            SendMessageResult::Response(SendMessageResponse::Task(task)) => Ok(task),
            _ => Err(ServerError::Internal(
                "unexpected non-task response from live continuation".into(),
            )),
        }
    }

    /// Runs the opening `SendMessageRequest` of a live exchange, returning the
    /// bound task ID (when a task was created/continued) and its downlink
    /// reader with reattach enabled.
    async fn send_message_for_live(
        &self,
        mut params: MessageSendParams,
        headers: Option<&HashMap<String, String>>,
    ) -> ServerResult<(Option<TaskId>, InMemoryQueueReader)> {
        // Spec §3.1.12: `returnImmediately` is ignored on SendLiveMessage since
        // the exchange is already streaming.
        if let Some(cfg) = params.configuration.as_mut() {
            cfg.return_immediately = None;
        }
        let result =
            Box::pin(self.send_message_inner(params, true, true, "SendLiveMessage", headers))
                .await
                .map_err(ServerError::not_retry_safe)?;
        let result = super::signed(&self.outbound, result).await?;
        match result {
            SendMessageResult::Stream(reader) => {
                let bound = reader.live_bound_task_id().cloned();
                Ok((bound, reader))
            }
            SendMessageResult::Response(SendMessageResponse::Task(task)) => {
                let id = task.id.clone();
                Ok((
                    Some(id),
                    InMemoryQueueReader::snapshot_then_end(StreamResponse::Task(task)),
                ))
            }
            SendMessageResult::Response(SendMessageResponse::Message(msg)) => Ok((
                None,
                InMemoryQueueReader::snapshot_then_end(StreamResponse::Message(msg)),
            )),
            SendMessageResult::Response(_) => Err(ServerError::Internal(
                "unexpected SendMessageResponse variant for SendLiveMessage".into(),
            )),
        }
    }
}
