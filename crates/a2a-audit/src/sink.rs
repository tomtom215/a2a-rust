// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! [`AuditSink`](a2a_protocol_server::AuditSink) implementation for [`AuditLog`]
//! and composable [`AuditPlugin`] implementing
//! [`Plugin`](a2a_protocol_server::Plugin).

#![allow(deprecated)]

use std::sync::Arc;

use a2a_protocol_extensions::steering::Delivery;
use a2a_protocol_server::approval::VerifiedApproval;
use a2a_protocol_server::audit_hook::{AuditFuture, AuditProfileMeta, AuditSink};
use a2a_protocol_server::call_context::CallContext;
use a2a_protocol_server::error::ServerResult;
use a2a_protocol_server::handler::HaltScope;
use a2a_protocol_server::interceptor::ServerInterceptor;
use a2a_protocol_server::metrics::Metrics;
use a2a_protocol_server::plugin::{Plugin, PluginRegistry};
use a2a_protocol_server::request_context::RequestContext;
use a2a_protocol_server::store::TaskStore;
use a2a_protocol_types::message::Message;
use a2a_protocol_types::task::{ContextId, Task, TaskId};

use crate::audit::{
    AuditInterceptor, AuditLog, AuditedTaskStore, PreAuthAuditInterceptor, record_approval,
    record_cancel_requested, record_halt, record_run_started, record_steered,
};

impl AuditSink for AuditLog {
    fn profile_meta(&self) -> AuditProfileMeta {
        let mut meta = AuditProfileMeta::default();
        meta.durability = self.store().durability();
        meta.retention_keep_for = self.retention().keep_for;
        meta.is_required = self.is_required();
        meta.has_signer = self.has_signer();
        meta.is_private = self.is_private();
        meta.wal_is_encrypted = self.wal_is_encrypted();
        meta.wal_fails_on_corruption = self.wal_fails_on_corruption();
        meta
    }

    fn ensure_background_workers(self: Arc<Self>) {
        self.ensure_retrying_if_pending();
    }

    fn pre_auth_interceptor(
        self: Arc<Self>,
        metrics: Arc<dyn Metrics>,
    ) -> Arc<dyn ServerInterceptor> {
        Arc::new(PreAuthAuditInterceptor { log: self, metrics })
    }

    fn post_auth_interceptor(
        self: Arc<Self>,
        metrics: Arc<dyn Metrics>,
    ) -> Arc<dyn ServerInterceptor> {
        Arc::new(AuditInterceptor { log: self, metrics })
    }

    fn wrap_task_store(
        self: Arc<Self>,
        inner: Arc<dyn TaskStore>,
        metrics: Arc<dyn Metrics>,
    ) -> Arc<dyn TaskStore> {
        Arc::new(AuditedTaskStore {
            inner,
            log: self,
            metrics,
        })
    }

    fn record_run_started<'a>(
        self: Arc<Self>,
        ctx: &'a RequestContext,
        metrics: &'a dyn Metrics,
    ) -> AuditFuture<'a> {
        Box::pin(async move {
            record_run_started(&self, metrics, ctx).await;
        })
    }

    fn record_cancel_requested<'a>(
        self: Arc<Self>,
        metrics: &'a dyn Metrics,
        call_ctx: &'a CallContext,
        task_id: &'a TaskId,
        context_id: &'a ContextId,
    ) -> AuditFuture<'a> {
        Box::pin(async move {
            record_cancel_requested(&self, metrics, call_ctx, task_id, context_id).await;
        })
    }

    fn record_halt<'a>(
        self: Arc<Self>,
        metrics: &'a dyn Metrics,
        chain: &'a str,
        by: &'a str,
        action: &'a str,
        scope: &'a HaltScope,
        reason: Option<&'a str>,
        stopped: Option<&'a [String]>,
    ) -> AuditFuture<'a> {
        Box::pin(async move {
            record_halt(&self, metrics, chain, by, action, scope, reason, stopped).await;
        })
    }

    fn record_approval<'a>(
        self: Arc<Self>,
        metrics: &'a dyn Metrics,
        call_ctx: &'a CallContext,
        task_id: &'a TaskId,
        approval: &'a VerifiedApproval,
        review_for: Option<&'a str>,
    ) -> AuditFuture<'a> {
        Box::pin(async move {
            record_approval(&self, metrics, call_ctx, task_id, approval, review_for).await;
        })
    }

    fn record_steered<'a>(
        self: Arc<Self>,
        metrics: &'a dyn Metrics,
        call_ctx: &'a CallContext,
        task: &'a Task,
        message: &'a Message,
        delivery: Delivery,
    ) -> AuditFuture<'a> {
        Box::pin(async move {
            record_steered(&self, metrics, call_ctx, task, message, delivery).await;
        })
    }
}

/// Composable [`Plugin`] wiring an [`AuditLog`] into a
/// [`RequestHandlerBuilder`](a2a_protocol_server::RequestHandlerBuilder).
#[derive(Debug, Clone)]
pub struct AuditPlugin {
    log: Arc<AuditLog>,
}

impl AuditPlugin {
    /// Wraps `log` as a [`Plugin`] for `RequestHandlerBuilder::with_plugin`.
    #[must_use]
    pub const fn new(log: Arc<AuditLog>) -> Self {
        Self { log }
    }

    /// Returns the underlying [`AuditLog`].
    #[must_use]
    pub const fn log(&self) -> &Arc<AuditLog> {
        &self.log
    }
}

impl Plugin for AuditPlugin {
    #[allow(clippy::unnecessary_literal_bound)]
    fn name(&self) -> &str {
        "a2a-audit"
    }

    fn register(&self, registry: &mut PluginRegistry) -> ServerResult<()> {
        registry.set_audit_sink(Arc::clone(&self.log) as Arc<dyn AuditSink>)
    }
}
