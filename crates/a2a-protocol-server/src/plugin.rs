// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Unified plugin, content-guardrail, and stream-filtering seams.
//!
//! - [`Plugin`] bundles RPC [`ServerInterceptor`]s, [`ContentInterceptor`]s,
//!   [`StreamFilter`]s, an optional [`AuditSink`], and start/shutdown lifecycle
//!   callbacks into one composable unit registered via
//!   [`RequestHandlerBuilder::with_plugin`](crate::RequestHandlerBuilder::with_plugin).
//! - [`ContentInterceptor`] inspects or transforms inbound [`Message`]s before
//!   persistence/execution and outbound [`Task`]s, [`Message`]s, and
//!   [`Artifact`]s across every binding (JSON-RPC, REST, gRPC, WebSocket, Axum,
//!   and direct `RequestHandler` calls).
//! - [`StreamFilter`] inspects, mutates, suppresses, or aborts individual
//!   outbound [`StreamResponse`] chunks on `SendStreamingMessage` and
//!   `SubscribeToTask`.
//!
//! When no content interceptors or stream filters are registered, the request
//! and streaming paths bypass filtering with zero extra heap allocation.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use a2a_protocol_types::artifact::Artifact;
use a2a_protocol_types::error::A2aError;
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::message::{Message, MessageRole};
use a2a_protocol_types::task::{ContextId, Task, TaskId};

use crate::audit_hook::AuditSink;
use crate::call_context::CallContext;
use crate::error::{ServerError, ServerResult};
use crate::interceptor::ServerInterceptor;

/// Boxed future returned by [`Plugin`], [`ContentInterceptor`], and
/// [`StreamFilter`] methods.
pub type PluginFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Per-call context supplied to [`ContentInterceptor`] and [`StreamFilter`] hooks.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ContentContext {
    /// Authenticated RPC call context (method, caller identity, claims, headers).
    pub call: CallContext,
    /// Resolved storage partition (`""` in single-tenant mode).
    pub partition: String,
    /// Task identifier when known.
    pub task_id: Option<TaskId>,
    /// Context identifier when known.
    pub context_id: Option<ContextId>,
}

impl ContentContext {
    /// Creates a [`ContentContext`] from the current call context and partition.
    #[must_use]
    pub fn new(call: CallContext, partition: impl Into<String>) -> Self {
        let task_id = call.task_id().map(TaskId::new);
        Self {
            call,
            partition: partition.into(),
            task_id,
            context_id: None,
        }
    }

    /// Attaches a known task identifier.
    #[must_use]
    pub fn with_task_id(mut self, task_id: TaskId) -> Self {
        self.task_id = Some(task_id);
        self
    }

    /// Attaches a known context identifier.
    #[must_use]
    pub fn with_context_id(mut self, context_id: ContextId) -> Self {
        self.context_id = Some(context_id);
        self
    }
}

/// Decision returned by a [`ContentInterceptor`] hook.
#[derive(Debug)]
#[non_exhaustive]
pub enum ContentDecision {
    /// Allow the payload (including any in-place redactions or enrichments) to proceed.
    Allow,
    /// Reject the payload and fail the call with the given [`ServerError`].
    Reject(ServerError),
}

/// Inspects or transforms inbound user messages and outbound agent payloads
/// across every transport binding.
///
/// Typical applications include prompt-injection guardrails, DLP / PII
/// redaction, output watermarking, token/billing metering, and trajectory
/// capture for evaluation or reinforcement learning.
///
/// Inbound hooks run after authentication and tenant resolution but **before**
/// task persistence, steering delivery, and executor admission so rejected or
/// redacted content never reaches storage or the agent executor. Outbound hooks
/// run **before** outbound content signing so signatures cover the delivered
/// payload.
pub trait ContentInterceptor: Send + Sync + 'static {
    /// Human-readable name for diagnostics and error reporting.
    fn name(&self) -> &str;

    /// Inspects or mutates an inbound [`Message`] on `SendMessage` or
    /// `SendStreamingMessage` before persistence and execution.
    fn on_inbound_message<'a>(
        &'a self,
        _ctx: &'a ContentContext,
        _message: &'a mut Message,
    ) -> PluginFuture<'a, ContentDecision> {
        Box::pin(async { ContentDecision::Allow })
    }

    /// Inspects or mutates an outbound [`Task`] returned from `SendMessage`,
    /// `GetTask`, `ListTasks`, `CancelTask`, or a streamed `Task` snapshot.
    fn on_outbound_task<'a>(
        &'a self,
        _ctx: &'a ContentContext,
        _task: &'a mut Task,
    ) -> PluginFuture<'a, ContentDecision> {
        Box::pin(async { ContentDecision::Allow })
    }

    /// Inspects or mutates an outbound [`Message`]: direct replies returned
    /// from `SendMessage` or emitted on a message-only stream, status messages
    /// inside [`Task::status`](Task) or `TaskStatusUpdateEvent`, and agent
    /// messages in [`Task::history`](Task).
    fn on_outbound_message<'a>(
        &'a self,
        _ctx: &'a ContentContext,
        _message: &'a mut Message,
    ) -> PluginFuture<'a, ContentDecision> {
        Box::pin(async { ContentDecision::Allow })
    }

    /// Inspects or mutates an outbound [`Artifact`] inside a [`Task`] or a
    /// streamed [`StreamResponse::ArtifactUpdate`] chunk.
    fn on_outbound_artifact<'a>(
        &'a self,
        _ctx: &'a ContentContext,
        _artifact: &'a mut Artifact,
    ) -> PluginFuture<'a, ContentDecision> {
        Box::pin(async { ContentDecision::Allow })
    }
}

/// Action returned by [`StreamFilter::filter_event`] for one outbound chunk.
#[derive(Debug)]
#[non_exhaustive]
#[allow(clippy::large_enum_variant)]
pub enum StreamAction {
    /// Deliver the (possibly transformed) event downstream.
    Emit(StreamResponse),
    /// Suppress this chunk without terminating the stream.
    Drop,
    /// Terminate the stream immediately and yield a structured [`A2aError`].
    Abort(A2aError),
}

/// Per-chunk filter applied to every outbound [`StreamResponse`] emitted by
/// `SendStreamingMessage` and `SubscribeToTask` across every binding.
pub trait StreamFilter: Send + Sync + 'static {
    /// Human-readable name for diagnostics and error reporting.
    fn name(&self) -> &str;

    /// Inspects, transforms, drops, or aborts a single outbound stream chunk.
    fn filter_event<'a>(
        &'a self,
        ctx: &'a ContentContext,
        event: StreamResponse,
    ) -> PluginFuture<'a, StreamAction>;
}

/// Mutable registration handle passed to [`Plugin::register`] during
/// [`RequestHandlerBuilder::build`](crate::RequestHandlerBuilder::build).
#[derive(Default)]
pub struct PluginRegistry {
    pub(crate) interceptors: Vec<Arc<dyn ServerInterceptor>>,
    pub(crate) content_interceptors: Vec<Arc<dyn ContentInterceptor>>,
    pub(crate) stream_filters: Vec<Arc<dyn StreamFilter>>,
    pub(crate) audit_sink: Option<Arc<dyn AuditSink>>,
}

impl fmt::Debug for PluginRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginRegistry")
            .field("interceptors", &self.interceptors.len())
            .field("content_interceptors", &self.content_interceptors.len())
            .field("stream_filters", &self.stream_filters.len())
            .field("audit_sink", &self.audit_sink.is_some())
            .finish()
    }
}

impl PluginRegistry {
    /// Appends a [`ServerInterceptor`] to the handler's RPC interceptor chain.
    pub fn add_interceptor(&mut self, interceptor: Arc<dyn ServerInterceptor>) {
        self.interceptors.push(interceptor);
    }

    /// Appends a [`ContentInterceptor`] for inbound and outbound payload hooks.
    pub fn add_content_interceptor(&mut self, interceptor: Arc<dyn ContentInterceptor>) {
        self.content_interceptors.push(interceptor);
    }

    /// Appends a [`StreamFilter`] for per-chunk outbound stream filtering.
    pub fn add_stream_filter(&mut self, filter: Arc<dyn StreamFilter>) {
        self.stream_filters.push(filter);
    }

    /// Installs an [`AuditSink`].
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::Config`] if another plugin already registered an
    /// audit sink, failing closed rather than silently dropping one sink.
    pub fn set_audit_sink(&mut self, sink: Arc<dyn AuditSink>) -> ServerResult<()> {
        if self.audit_sink.is_some() {
            return Err(ServerError::Config(
                "multiple plugins attempted to register an AuditSink; configure at most one"
                    .to_owned(),
            ));
        }
        self.audit_sink = Some(sink);
        Ok(())
    }
}

/// Composable extensibility unit registered on
/// [`RequestHandlerBuilder::with_plugin`](crate::RequestHandlerBuilder::with_plugin).
///
/// A plugin can contribute RPC interceptors, content guardrails/redactors,
/// stream filters, an audit sink, and start/shutdown lifecycle hooks in one
/// self-contained registration.
pub trait Plugin: Send + Sync + 'static {
    /// Stable human-readable plugin name.
    fn name(&self) -> &str;

    /// Contributes interceptors, content hooks, stream filters, or an audit sink
    /// to `registry` when the handler is built.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError`] to abort handler construction when plugin
    /// configuration is invalid.
    fn register(&self, registry: &mut PluginRegistry) -> ServerResult<()>;

    /// Optional startup callback invoked by
    /// [`RequestHandler::start_plugins`](crate::RequestHandler::start_plugins).
    fn on_start(&self) -> PluginFuture<'_, ServerResult<()>> {
        Box::pin(async { Ok(()) })
    }

    /// Optional shutdown callback invoked by
    /// [`RequestHandler::shutdown_plugins`](crate::RequestHandler::shutdown_plugins)
    /// and automatically during
    /// [`RequestHandler::shutdown`](crate::RequestHandler::shutdown) and
    /// [`RequestHandler::shutdown_with_timeout`](crate::RequestHandler::shutdown_with_timeout).
    fn on_shutdown(&self) -> PluginFuture<'_, ()> {
        Box::pin(async {})
    }
}

/// Runtime plugin/content/stream hook bundle stored on [`RequestHandler`](crate::RequestHandler).
#[derive(Clone, Default)]
pub(crate) struct PluginRuntime {
    plugins: Arc<[Arc<dyn Plugin>]>,
    content_interceptors: Arc<[Arc<dyn ContentInterceptor>]>,
    stream_filters: Arc<[Arc<dyn StreamFilter>]>,
}

impl fmt::Debug for PluginRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let plugin_names: Vec<&str> = self.plugins.iter().map(|p| p.name()).collect();
        let content_names: Vec<&str> = self.content_interceptors.iter().map(|c| c.name()).collect();
        let stream_names: Vec<&str> = self.stream_filters.iter().map(|s| s.name()).collect();
        f.debug_struct("PluginRuntime")
            .field("plugins", &plugin_names)
            .field("content_interceptors", &content_names)
            .field("stream_filters", &stream_names)
            .finish()
    }
}

impl PluginRuntime {
    pub(crate) fn new(
        plugins: Vec<Arc<dyn Plugin>>,
        content_interceptors: Vec<Arc<dyn ContentInterceptor>>,
        stream_filters: Vec<Arc<dyn StreamFilter>>,
    ) -> Self {
        Self {
            plugins: Arc::from(plugins),
            content_interceptors: Arc::from(content_interceptors),
            stream_filters: Arc::from(stream_filters),
        }
    }

    pub(crate) fn has_content_hooks(&self) -> bool {
        !self.content_interceptors.is_empty()
    }

    pub(crate) fn has_stream_hooks(&self) -> bool {
        !self.content_interceptors.is_empty() || !self.stream_filters.is_empty()
    }

    pub(crate) fn plugin_names(&self) -> Vec<&str> {
        self.plugins.iter().map(|p| p.name()).collect()
    }

    pub(crate) async fn start_all(&self) -> ServerResult<()> {
        for (idx, plugin) in self.plugins.iter().enumerate() {
            if let Err(err) = plugin.on_start().await {
                for started in self.plugins[..idx].iter().rev() {
                    started.on_shutdown().await;
                }
                return Err(err);
            }
        }
        Ok(())
    }

    pub(crate) async fn shutdown_all(&self) {
        // Shut down in reverse registration order so dependent plugins tear down first.
        for plugin in self.plugins.iter().rev() {
            plugin.on_shutdown().await;
        }
    }

    pub(crate) async fn inspect_inbound_message(
        &self,
        call: &CallContext,
        message: &mut Message,
    ) -> ServerResult<()> {
        if self.content_interceptors.is_empty() {
            return Ok(());
        }
        let mut ctx = ContentContext::new(
            call.clone(),
            crate::store::tenant::TenantContext::partition(),
        );
        if let Some(tid) = &message.task_id {
            ctx = ctx.with_task_id(tid.clone());
        }
        if let Some(cid) = &message.context_id {
            ctx = ctx.with_context_id(cid.clone());
        }
        for interceptor in self.content_interceptors.iter() {
            if let ContentDecision::Reject(err) =
                interceptor.on_inbound_message(&ctx, message).await
            {
                return Err(err);
            }
        }
        Ok(())
    }

    pub(crate) async fn inspect_outbound_task(
        &self,
        call: &CallContext,
        task: &mut Task,
    ) -> ServerResult<()> {
        if self.content_interceptors.is_empty() {
            return Ok(());
        }
        let ctx = ContentContext::new(
            call.clone(),
            crate::store::tenant::TenantContext::partition(),
        )
        .with_task_id(task.id.clone())
        .with_context_id(task.context_id.clone());
        inspect_task_with(&self.content_interceptors, &ctx, task).await
    }

    pub(crate) async fn inspect_outbound_message(
        &self,
        call: &CallContext,
        message: &mut Message,
    ) -> ServerResult<()> {
        if self.content_interceptors.is_empty() {
            return Ok(());
        }
        let mut ctx = ContentContext::new(
            call.clone(),
            crate::store::tenant::TenantContext::partition(),
        );
        if let Some(tid) = &message.task_id {
            ctx = ctx.with_task_id(tid.clone());
        }
        if let Some(cid) = &message.context_id {
            ctx = ctx.with_context_id(cid.clone());
        }
        for interceptor in self.content_interceptors.iter() {
            if let ContentDecision::Reject(err) =
                interceptor.on_outbound_message(&ctx, message).await
            {
                return Err(err);
            }
        }
        Ok(())
    }

    /// Builds a stream-chunk filter bound to `call` and the current partition,
    /// returning `None` when no content interceptors or stream filters exist.
    pub(crate) fn stream_filter_for(
        &self,
        call: &CallContext,
        task_id: Option<TaskId>,
        expose_internal_errors: bool,
    ) -> Option<Box<BoundStreamFilter>> {
        if !self.has_stream_hooks() {
            return None;
        }
        let mut ctx = ContentContext::new(
            call.clone(),
            crate::store::tenant::TenantContext::partition(),
        );
        if let Some(tid) = task_id {
            ctx = ctx.with_task_id(tid);
        }
        Some(Box::new(BoundStreamFilter {
            ctx,
            content_interceptors: Arc::clone(&self.content_interceptors),
            stream_filters: Arc::clone(&self.stream_filters),
            expose_internal_errors,
        }))
    }
}

/// Per-stream filter state attached to [`InMemoryQueueReader`](crate::streaming::InMemoryQueueReader).
#[derive(Clone)]
pub(crate) struct BoundStreamFilter {
    ctx: ContentContext,
    content_interceptors: Arc<[Arc<dyn ContentInterceptor>]>,
    stream_filters: Arc<[Arc<dyn StreamFilter>]>,
    expose_internal_errors: bool,
}

impl fmt::Debug for BoundStreamFilter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BoundStreamFilter")
            .field("content_interceptors", &self.content_interceptors.len())
            .field("stream_filters", &self.stream_filters.len())
            .finish_non_exhaustive()
    }
}

impl BoundStreamFilter {
    pub(crate) async fn apply(&self, mut event: StreamResponse) -> StreamAction {
        let mut ctx = self.ctx.clone();
        match &event {
            StreamResponse::Task(t) => {
                ctx.task_id = Some(t.id.clone());
                ctx.context_id = Some(t.context_id.clone());
            }
            StreamResponse::StatusUpdate(u) => {
                ctx.task_id = Some(u.task_id.clone());
                ctx.context_id = Some(u.context_id.clone());
            }
            StreamResponse::ArtifactUpdate(u) => {
                ctx.task_id = Some(u.task_id.clone());
                ctx.context_id = Some(u.context_id.clone());
            }
            StreamResponse::Message(m) => {
                if let Some(tid) = &m.task_id {
                    ctx.task_id = Some(tid.clone());
                }
                if let Some(cid) = &m.context_id {
                    ctx.context_id = Some(cid.clone());
                }
            }
            _ => {}
        }

        if !self.content_interceptors.is_empty() {
            let content_res = match &mut event {
                StreamResponse::Task(task) => {
                    inspect_task_with(&self.content_interceptors, &ctx, task).await
                }
                StreamResponse::Message(msg) => {
                    inspect_message_with(&self.content_interceptors, &ctx, msg).await
                }
                StreamResponse::ArtifactUpdate(update) => {
                    inspect_artifact_with(&self.content_interceptors, &ctx, &mut update.artifact)
                        .await
                }
                StreamResponse::StatusUpdate(update) => {
                    if let Some(msg) = &mut update.status.message {
                        inspect_message_with(&self.content_interceptors, &ctx, msg).await
                    } else {
                        Ok(())
                    }
                }
                _ => Ok(()),
            };
            if let Err(err) = content_res {
                let err = err.after_acceptance();
                let err = if self.expose_internal_errors {
                    err
                } else {
                    err.withheld()
                };
                return StreamAction::Abort(err.to_a2a_error());
            }
        }

        for filter in self.stream_filters.iter() {
            match filter.filter_event(&ctx, event).await {
                StreamAction::Emit(next) => event = next,
                StreamAction::Drop => return StreamAction::Drop,
                StreamAction::Abort(err) => return StreamAction::Abort(err),
            }
        }

        StreamAction::Emit(event)
    }
}

async fn inspect_task_with(
    interceptors: &[Arc<dyn ContentInterceptor>],
    ctx: &ContentContext,
    task: &mut Task,
) -> ServerResult<()> {
    if let Some(status_msg) = &mut task.status.message {
        inspect_message_with(interceptors, ctx, status_msg).await?;
    }
    if let Some(history) = &mut task.history {
        for msg in history.iter_mut() {
            if msg.role == MessageRole::Agent {
                inspect_message_with(interceptors, ctx, msg).await?;
            }
        }
    }
    if let Some(artifacts) = &mut task.artifacts {
        for artifact in artifacts.iter_mut() {
            inspect_artifact_with(interceptors, ctx, artifact).await?;
        }
    }
    for interceptor in interceptors {
        if let ContentDecision::Reject(err) = interceptor.on_outbound_task(ctx, task).await {
            return Err(err);
        }
    }
    Ok(())
}

async fn inspect_message_with(
    interceptors: &[Arc<dyn ContentInterceptor>],
    ctx: &ContentContext,
    message: &mut Message,
) -> ServerResult<()> {
    for interceptor in interceptors {
        if let ContentDecision::Reject(err) = interceptor.on_outbound_message(ctx, message).await {
            return Err(err);
        }
    }
    Ok(())
}

async fn inspect_artifact_with(
    interceptors: &[Arc<dyn ContentInterceptor>],
    ctx: &ContentContext,
    artifact: &mut Artifact,
) -> ServerResult<()> {
    for interceptor in interceptors {
        if let ContentDecision::Reject(err) = interceptor.on_outbound_artifact(ctx, artifact).await
        {
            return Err(err);
        }
    }
    Ok(())
}
