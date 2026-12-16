// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Grouped configuration sub-structs for [`RequestHandlerBuilder`](super::RequestHandlerBuilder).
//!
//! - [`MultiTenantConfig`]: tenant resolution, per-tenant resource limits,
//!   unisolated-tenant opt-in, and caller-isolation policy.
//! - [`GovernanceConfig`]: approval gates, halt & lease stores, audit sink and
//!   retention waivers, admission control, deployment profiles, external
//!   controls, plugins, content interceptors, and stream filters.

use std::sync::Arc;
use std::time::Duration;

use super::CallerIsolation;
use crate::admission::Admission;
use crate::approval::ApprovalGate;
use crate::audit_hook::AuditSink;
use crate::plugin::{ContentInterceptor, Plugin, StreamFilter};
use crate::profile::{ExternalControl, Profile};
use crate::store::{HaltStore, LeaseStore};
use crate::tenant_config::PerTenantConfig;
use crate::tenant_resolver::TenantResolver;

// ── MultiTenantConfig ─────────────────────────────────────────────────────────

/// Grouped multi-tenancy and caller-isolation settings for
/// [`RequestHandlerBuilder::with_multi_tenant`](super::RequestHandlerBuilder::with_multi_tenant).
///
/// # Example
///
/// ```rust
/// use a2a_protocol_server::{
///     HeaderTenantResolver, MultiTenantConfig, PerTenantConfig, TenantLimits,
/// };
///
/// let mt = MultiTenantConfig::new()
///     .with_resolver(HeaderTenantResolver::new("x-tenant-id"))
///     .with_per_tenant_config(
///         PerTenantConfig::default().with_default(
///             TenantLimits::default().with_max_concurrent_tasks(Some(32)),
///         ),
///     )
///     .require_resolved_tenant();
/// assert!(format!("{mt:?}").contains("MultiTenantConfig"));
/// ```
#[derive(Default)]
#[non_exhaustive]
pub struct MultiTenantConfig {
    pub(super) resolver: Option<Arc<dyn TenantResolver>>,
    pub(super) resolver_authorized: bool,
    pub(super) per_tenant_config: Option<PerTenantConfig>,
    pub(super) require_resolved_tenant: bool,
    pub(super) accept_unisolated_tenants: bool,
    pub(super) caller_isolation: Option<CallerIsolation>,
}

impl std::fmt::Debug for MultiTenantConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MultiTenantConfig")
            .field("has_resolver", &self.resolver.is_some())
            .field("resolver_authorized", &self.resolver_authorized)
            .field("per_tenant_config", &self.per_tenant_config)
            .field("require_resolved_tenant", &self.require_resolved_tenant)
            .field("accept_unisolated_tenants", &self.accept_unisolated_tenants)
            .field("caller_isolation", &self.caller_isolation)
            .finish()
    }
}

impl MultiTenantConfig {
    /// Creates an empty [`MultiTenantConfig`] (single-tenant defaults).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the [`TenantResolver`] that maps each request to a tenant identifier.
    #[must_use]
    pub fn with_resolver(mut self, resolver: impl TenantResolver) -> Self {
        self.resolver = Some(Arc::new(resolver));
        self.resolver_authorized = false;
        self
    }

    /// Sets the [`TenantResolver`] from an existing `Arc`.
    #[must_use]
    pub fn with_resolver_arc(mut self, resolver: Arc<dyn TenantResolver>) -> Self {
        self.resolver = Some(resolver);
        self.resolver_authorized = false;
        self
    }

    /// Sets the [`TenantResolver`] and asserts that it is authorized (required
    /// by [`Profile::MultiTenant`]).
    #[must_use]
    pub fn with_authorized_resolver(mut self, resolver: impl TenantResolver) -> Self {
        self.resolver = Some(Arc::new(resolver));
        self.resolver_authorized = true;
        self
    }

    /// Sets an authorized [`TenantResolver`] from an existing `Arc`.
    #[must_use]
    pub fn with_authorized_resolver_arc(mut self, resolver: Arc<dyn TenantResolver>) -> Self {
        self.resolver = Some(resolver);
        self.resolver_authorized = true;
        self
    }

    /// Applies per-tenant resource limits ([`PerTenantConfig`]).
    #[must_use]
    pub fn with_per_tenant_config(mut self, config: PerTenantConfig) -> Self {
        self.per_tenant_config = Some(config);
        self
    }

    /// Rejects any request for which the configured tenant resolver returns `None`.
    #[must_use]
    pub const fn require_resolved_tenant(mut self) -> Self {
        self.require_resolved_tenant = true;
        self
    }

    /// Serves requests naming a tenant even when the backing stores do not
    /// partition by tenant.
    #[must_use]
    pub const fn accept_unisolated_tenants(mut self) -> Self {
        self.accept_unisolated_tenants = true;
        self
    }

    /// Gives every authenticated caller a partition of its own within its
    /// tenant and refuses unidentified callers.
    #[must_use]
    pub const fn isolate_tasks_by_caller(mut self) -> Self {
        self.caller_isolation = Some(CallerIsolation::EveryCaller);
        self
    }

    /// Shares one set of task records per tenant across all authenticated callers.
    #[must_use]
    pub const fn share_tasks_across_callers(mut self) -> Self {
        self.caller_isolation = Some(CallerIsolation::Shared);
        self
    }
}

// ── GovernanceConfig ──────────────────────────────────────────────────────────

/// Grouped governance, safety, audit, and plugin settings for
/// [`RequestHandlerBuilder::with_governance`](super::RequestHandlerBuilder::with_governance).
///
/// Collects approval gates, halt synchronization, lease bounds, audit sinks
/// and retention waivers, admission control, deployment profiles, external
/// controls, plugins, content interceptors, and stream filters in one
/// discoverable value.
///
/// # Example
///
/// ```rust
/// use std::time::Duration;
/// use a2a_protocol_server::approval::ApprovalGate;
/// use a2a_protocol_server::GovernanceConfig;
///
/// let gov = GovernanceConfig::new()
///     .with_approval_gate(ApprovalGate::new())
///     .with_halt_poll_interval(Duration::from_secs(2))
///     .with_max_lease_ttl(Duration::from_secs(600));
/// assert!(format!("{gov:?}").contains("GovernanceConfig"));
/// ```
#[derive(Default)]
#[non_exhaustive]
pub struct GovernanceConfig {
    pub(super) approval_gate: Option<ApprovalGate>,
    pub(super) halt_store: Option<Arc<dyn HaltStore>>,
    pub(super) halt_poll_interval: Option<Duration>,
    pub(super) lease_store: Option<Arc<dyn LeaseStore>>,
    pub(super) max_lease_ttl: Option<Duration>,
    pub(super) audit: Option<Arc<dyn AuditSink>>,
    pub(super) allow_ephemeral_audit_store: bool,
    pub(super) allow_short_audit_retention: bool,
    pub(super) admission: Option<Admission>,
    pub(super) plugins: Vec<Arc<dyn Plugin>>,
    pub(super) content_interceptors: Vec<Arc<dyn ContentInterceptor>>,
    pub(super) stream_filters: Vec<Arc<dyn StreamFilter>>,
    pub(super) profiles: Vec<Profile>,
    pub(super) external_controls: Vec<(ExternalControl, String)>,
}

impl std::fmt::Debug for GovernanceConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GovernanceConfig")
            .field("approval_gate", &self.approval_gate)
            .field("has_halt_store", &self.halt_store.is_some())
            .field("halt_poll_interval", &self.halt_poll_interval)
            .field("has_lease_store", &self.lease_store.is_some())
            .field("max_lease_ttl", &self.max_lease_ttl)
            .field("has_audit", &self.audit.is_some())
            .field(
                "allow_ephemeral_audit_store",
                &self.allow_ephemeral_audit_store,
            )
            .field(
                "allow_short_audit_retention",
                &self.allow_short_audit_retention,
            )
            .field("admission", &self.admission)
            .field("plugins", &self.plugins.len())
            .field("content_interceptors", &self.content_interceptors.len())
            .field("stream_filters", &self.stream_filters.len())
            .field("profiles", &self.profiles.len())
            .field("external_controls", &self.external_controls.len())
            .finish()
    }
}

impl GovernanceConfig {
    /// Creates an empty [`GovernanceConfig`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Configures an [`ApprovalGate`] checked before the executor sees approval decisions.
    #[must_use]
    pub fn with_approval_gate(mut self, gate: ApprovalGate) -> Self {
        self.approval_gate = Some(gate);
        self
    }

    /// Configures a shared [`HaltStore`] for cross-replica halt synchronization.
    #[must_use]
    pub fn with_halt_store(mut self, store: impl HaltStore) -> Self {
        self.halt_store = Some(Arc::new(store));
        self
    }

    /// Configures a shared [`HaltStore`] from an existing `Arc`.
    #[must_use]
    pub fn with_halt_store_arc(mut self, store: Arc<dyn HaltStore>) -> Self {
        self.halt_store = Some(store);
        self
    }

    /// Sets how frequently the handler polls its [`HaltStore`].
    #[must_use]
    pub const fn with_halt_poll_interval(mut self, interval: Duration) -> Self {
        self.halt_poll_interval = Some(interval);
        self
    }

    /// Configures a [`LeaseStore`] for delegated-task leases.
    #[must_use]
    pub fn with_lease_store(mut self, store: impl LeaseStore) -> Self {
        self.lease_store = Some(Arc::new(store));
        self
    }

    /// Configures a [`LeaseStore`] from an existing `Arc`.
    #[must_use]
    pub fn with_lease_store_arc(mut self, store: Arc<dyn LeaseStore>) -> Self {
        self.lease_store = Some(store);
        self
    }

    /// Sets the maximum lease TTL a caller may request.
    #[must_use]
    pub const fn with_max_lease_ttl(mut self, ttl: Duration) -> Self {
        self.max_lease_ttl = Some(ttl);
        self
    }

    /// Installs an [`AuditSink`] (such as `a2a_audit::AuditLog`).
    #[must_use]
    pub fn with_audit<S: AuditSink + 'static>(self, sink: Arc<S>) -> Self {
        let sink: Arc<dyn AuditSink> = sink;
        self.with_audit_arc(sink)
    }

    /// Installs a type-erased [`AuditSink`].
    #[must_use]
    pub fn with_audit_arc(mut self, sink: Arc<dyn AuditSink>) -> Self {
        self.audit = Some(sink);
        self
    }

    /// Permits an ephemeral / in-memory audit store under [`Profile::Auditable`].
    #[must_use]
    pub const fn allow_ephemeral_audit_store(mut self) -> Self {
        self.allow_ephemeral_audit_store = true;
        self
    }

    /// Permits an audit retention floor shorter than six months under [`Profile::Auditable`].
    #[must_use]
    pub const fn allow_short_audit_retention(mut self) -> Self {
        self.allow_short_audit_retention = true;
        self
    }

    /// Configures an [`Admission`] gate in front of the send path.
    #[must_use]
    pub fn with_admission(mut self, admission: Admission) -> Self {
        self.admission = Some(admission);
        self
    }

    /// Registers a composable [`Plugin`] bundle.
    #[must_use]
    pub fn with_plugin(mut self, plugin: impl Plugin) -> Self {
        self.plugins.push(Arc::new(plugin));
        self
    }

    /// Registers an existing `Arc<dyn Plugin>`.
    #[must_use]
    pub fn with_plugin_arc(mut self, plugin: Arc<dyn Plugin>) -> Self {
        self.plugins.push(plugin);
        self
    }

    /// Registers a [`ContentInterceptor`].
    #[must_use]
    pub fn with_content_interceptor(mut self, interceptor: impl ContentInterceptor) -> Self {
        self.content_interceptors.push(Arc::new(interceptor));
        self
    }

    /// Registers a [`StreamFilter`].
    #[must_use]
    pub fn with_stream_filter(mut self, filter: impl StreamFilter) -> Self {
        self.stream_filters.push(Arc::new(filter));
        self
    }

    /// Appends a deployment [`Profile`] enforced at build time.
    #[must_use]
    pub fn with_profile(mut self, profile: Profile) -> Self {
        self.profiles.push(profile);
        self
    }

    /// Declares an external control met outside this process.
    #[must_use]
    pub fn declare_external_control(
        mut self,
        control: ExternalControl,
        how: impl Into<String>,
    ) -> Self {
        self.external_controls.retain(|(c, _)| *c != control);
        self.external_controls.push((control, how.into()));
        self
    }
}
