// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Pluggable audit-sink seam for [`RequestHandler`](crate::RequestHandler).
//!
//! Core `a2a-protocol-server` defines only the object-safe [`AuditSink`] trait
//! and [`AuditProfileMeta`] descriptor. Full tamper-evident hash chains,
//! encrypted disk WAL spooling, signed checkpoints, and GDPR subject
//! controllers live in the sibling `a2a-audit` crate.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

#[allow(deprecated)]
use a2a_protocol_extensions::steering::Delivery;
use a2a_protocol_types::message::Message;
use a2a_protocol_types::task::{ContextId, Task, TaskId};

use crate::approval::VerifiedApproval;
use crate::call_context::CallContext;
use crate::handler::HaltScope;
use crate::interceptor::ServerInterceptor;
use crate::metrics::Metrics;
use crate::request_context::RequestContext;
use crate::store::{Durability, TaskStore};

/// Minimum six-month retention floor (184 days) required under
/// [`Profile::Auditable`](crate::profile::Profile::Auditable).
pub const AUDIT_SIX_MONTHS: Duration = Duration::from_hours(4416);

/// Boxed future returned by [`AuditSink`] lifecycle hooks.
pub type AuditFuture<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

/// Capability and posture metadata exposed by an [`AuditSink`] for deployment
/// profile validation (`Profile::Auditable`, `Profile::Production`,
/// `Profile::DurableProduction`, `Profile::RegulatedData`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AuditProfileMeta {
    /// Durability of the backing audit store.
    pub durability: Durability,
    /// Configured minimum retention duration.
    pub retention_keep_for: Duration,
    /// Whether calls that cannot be recorded are refused (`require_record`).
    pub is_required: bool,
    /// Whether a checkpoint signer or rotating key provider is installed.
    pub has_signer: bool,
    /// Whether subject-identifying fields are sealed for privacy / crypto-shredding.
    pub is_private: bool,
    /// Whether a disk WAL is configured and encrypted (`None` when no WAL is attached).
    pub wal_is_encrypted: Option<bool>,
    /// Whether an attached disk WAL fails closed on corruption (`None` when no WAL is attached).
    pub wal_fails_on_corruption: Option<bool>,
}

impl Default for AuditProfileMeta {
    fn default() -> Self {
        Self {
            durability: Durability::Unknown,
            retention_keep_for: Duration::ZERO,
            is_required: false,
            has_signer: false,
            is_private: false,
            wal_is_encrypted: None,
            wal_fails_on_corruption: None,
        }
    }
}

/// Object-safe audit hook installed via
/// [`RequestHandlerBuilder::with_audit`](crate::RequestHandlerBuilder::with_audit)
/// or [`PluginRegistry::set_audit_sink`](crate::plugin::PluginRegistry::set_audit_sink).
///
/// The sibling `a2a-audit` crate implements this trait for `AuditLog`.
pub trait AuditSink: fmt::Debug + Send + Sync + 'static {
    /// Returns durability, retention, signing, and privacy posture for build-time
    /// profile checks.
    fn profile_meta(&self) -> AuditProfileMeta;

    /// Optionally starts background retry/drain workers when wired inside a Tokio
    /// runtime.
    fn ensure_background_workers(self: Arc<Self>) {}

    /// Builds the pre-authentication interceptor that records unauthenticated
    /// denials within bounded budgets.
    fn pre_auth_interceptor(
        self: Arc<Self>,
        metrics: Arc<dyn Metrics>,
    ) -> Arc<dyn ServerInterceptor>;

    /// Builds the post-authentication interceptor that records admitted RPC calls
    /// with verified caller identity.
    fn post_auth_interceptor(
        self: Arc<Self>,
        metrics: Arc<dyn Metrics>,
    ) -> Arc<dyn ServerInterceptor>;

    /// Wraps `inner` so task event-log appends are recorded into the audit trail.
    fn wrap_task_store(
        self: Arc<Self>,
        inner: Arc<dyn TaskStore>,
        metrics: Arc<dyn Metrics>,
    ) -> Arc<dyn TaskStore>;

    /// Records that an executor run is starting for `ctx`.
    fn record_run_started<'a>(
        self: Arc<Self>,
        ctx: &'a RequestContext,
        metrics: &'a dyn Metrics,
    ) -> AuditFuture<'a>;

    /// Records a `CancelTask` request for `(task_id, context_id)`.
    fn record_cancel_requested<'a>(
        self: Arc<Self>,
        metrics: &'a dyn Metrics,
        call_ctx: &'a CallContext,
        task_id: &'a TaskId,
        context_id: &'a ContextId,
    ) -> AuditFuture<'a>;

    /// Records an administrative halt or resume action.
    #[allow(clippy::too_many_arguments)]
    fn record_halt<'a>(
        self: Arc<Self>,
        metrics: &'a dyn Metrics,
        chain: &'a str,
        by: &'a str,
        action: &'a str,
        scope: &'a HaltScope,
        reason: Option<&'a str>,
        stopped: Option<&'a [String]>,
    ) -> AuditFuture<'a>;

    /// Records an admitted approval decision for a continuation send.
    fn record_approval<'a>(
        self: Arc<Self>,
        metrics: &'a dyn Metrics,
        call_ctx: &'a CallContext,
        task_id: &'a TaskId,
        approval: &'a VerifiedApproval,
        review_for: Option<&'a str>,
    ) -> AuditFuture<'a>;

    /// Records an accepted mid-turn steering message.
    #[allow(deprecated)]
    fn record_steered<'a>(
        self: Arc<Self>,
        metrics: &'a dyn Metrics,
        call_ctx: &'a CallContext,
        task: &'a Task,
        message: &'a Message,
        delivery: Delivery,
    ) -> AuditFuture<'a>;
}
