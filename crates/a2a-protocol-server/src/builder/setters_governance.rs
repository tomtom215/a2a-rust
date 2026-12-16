// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Governance, multi-tenancy, provenance, audit, plugin, profile, halt, lease,
//! and turn-claim setters for [`RequestHandlerBuilder`](super::RequestHandlerBuilder).

use std::sync::Arc;

use super::{CallerIsolation, RequestHandlerBuilder, TenantIsolation, TurnClaimsChoice};
use crate::tenant_config::PerTenantConfig;
use crate::tenant_resolver::TenantResolver;

impl RequestHandlerBuilder {
    /// Applies grouped multi-tenancy and caller-isolation settings from
    /// [`MultiTenantConfig`](super::MultiTenantConfig).
    #[must_use]
    pub fn with_multi_tenant(mut self, config: super::MultiTenantConfig) -> Self {
        if let Some(resolver) = config.resolver {
            self.tenant_resolver = Some(resolver);
            self.tenant_resolver_authorized = config.resolver_authorized;
        }
        if let Some(per_tenant) = config.per_tenant_config {
            self.tenant_config = Some(per_tenant);
        }
        if config.require_resolved_tenant {
            self.require_resolved_tenant = true;
        }
        if config.accept_unisolated_tenants {
            self.tenant_isolation = TenantIsolation::SharedAccepted;
        }
        if let Some(isolation) = config.caller_isolation {
            self.caller_isolation = Some(isolation);
        }
        self
    }

    /// Applies grouped governance, safety, audit, and plugin settings from
    /// [`GovernanceConfig`](super::GovernanceConfig).
    #[must_use]
    pub fn with_governance(mut self, config: super::GovernanceConfig) -> Self {
        if let Some(gate) = config.approval_gate {
            self.approval_gate = Some(gate);
        }
        if let Some(store) = config.halt_store {
            self.halt_store = Some(store);
        }
        if let Some(interval) = config.halt_poll_interval {
            self.halt_poll_interval = interval;
        }
        if let Some(store) = config.lease_store {
            self.lease_store = Some(store);
        }
        if let Some(ttl) = config.max_lease_ttl {
            self.max_lease_ttl = ttl;
        }
        if let Some(sink) = config.audit {
            self = self.with_audit_arc(sink);
        }
        if config.allow_ephemeral_audit_store {
            self.allow_ephemeral_audit_store = true;
        }
        if config.allow_short_audit_retention {
            self.allow_short_audit_retention = true;
        }
        if let Some(admission) = config.admission {
            self.admission = Some(admission);
        }
        self.plugins.extend(config.plugins);
        self.content_interceptors
            .extend(config.content_interceptors);
        self.stream_filters.extend(config.stream_filters);
        for (control, how) in config.external_controls {
            self = self.declare_external_control(control, how);
        }
        for profile in config.profiles {
            self = self.with_profile(profile);
        }
        self
    }

    /// Signs every artifact, status message and direct reply the server
    /// sends with `signer` (ADR 0027): stream events, pushes, and the tasks
    /// and messages `SendMessage`, `GetTask`, `ListTasks`, `CancelTask` and
    /// `SubscribeToTask` return. Each is signed over exactly what is sent, so
    /// an artifact streamed in chunks verifies chunk by chunk on the stream
    /// and whole from `GetTask`. A task's history is not signed: it holds the
    /// caller's messages as they arrived. Content already signed, such as
    /// another agent's artifact forwarded unchanged, is left as it is.
    ///
    /// Accepts local signers
    /// ([`ContentSigner`](a2a_protocol_extensions::provenance::ContentSigner),
    /// [`LocalJwsSigner`](a2a_protocol_types::signing::LocalJwsSigner)) as well
    /// as asynchronous KMS/HSM [`JwsSigner`](a2a_protocol_types::signing::JwsSigner)
    /// implementations (classical or RFC 9964 ML-DSA). Satisfies
    /// [`Profile::Production`](crate::profile::Profile::Production).
    #[cfg(feature = "signing")]
    #[must_use]
    pub fn with_content_signer(
        mut self,
        signer: impl a2a_protocol_types::signing::JwsSigner + 'static,
    ) -> Self {
        self.outbound = crate::provenance::Outbound::signing(signer);
        self
    }

    /// Signs every outbound artifact, status message, and direct reply using
    /// the active signer returned by `provider`, supporting live KMS/HSM key
    /// rotation without private keys in process memory. Satisfies
    /// [`Profile::Production`](crate::profile::Profile::Production).
    #[cfg(feature = "signing")]
    #[must_use]
    pub fn with_content_key_provider(
        mut self,
        provider: Arc<dyn a2a_protocol_types::signing::KeyProvider>,
    ) -> Self {
        self.outbound = crate::provenance::Outbound::signing_with_provider(provider);
        self
    }

    /// Verifies the provenance signature of every message sent to this
    /// agent against `keys` (ADR 0027): a message whose signature does not
    /// verify, because it was altered or signed by a key not in the set, is
    /// refused with `InvalidParams` before the executor runs. An unsigned
    /// message is accepted, and the executor reads
    /// [`ContentCheck::Unsigned`](crate::request_context::ContentCheck::Unsigned)
    /// from [`RequestContext::content_check`](crate::RequestContext::content_check);
    /// [`require_signed_content`](Self::require_signed_content) refuses it
    /// too.
    #[cfg(feature = "signing")]
    #[must_use]
    pub fn with_content_keys(mut self, keys: a2a_protocol_types::signing::Jwks) -> Self {
        self.inbound = self.inbound.with_keys(keys);
        self
    }

    /// Refuses unsigned messages as well as altered ones. Anyone able to
    /// alter a message can also remove its signature, so a deployment that
    /// acts only on content from known agents requires one. Pairs with
    /// [`with_content_keys`](Self::with_content_keys).
    #[cfg(feature = "signing")]
    #[must_use]
    pub fn require_signed_content(mut self) -> Self {
        self.inbound = self.inbound.requiring_signatures();
        self
    }

    /// Sets the [`SignaturePolicy`](a2a_protocol_types::SignaturePolicy)
    /// enforced on inbound message provenance signatures verified against
    /// [`with_content_keys`](Self::with_content_keys).
    ///
    /// Default: [`SignaturePolicy::HybridOrClassical`](a2a_protocol_types::SignaturePolicy::HybridOrClassical).
    #[cfg(feature = "signing")]
    #[must_use]
    pub fn with_content_signature_policy(
        mut self,
        policy: a2a_protocol_types::SignaturePolicy,
    ) -> Self {
        self.inbound = self.inbound.with_signature_policy(policy);
        self
    }

    /// Installs an [`AuditSink`](crate::audit_hook::AuditSink) (such as
    /// `a2a_audit::AuditLog`) to record RPC calls, executor runs, task events,
    /// cancellations, approvals, steering messages, and halts.
    ///
    /// When authenticating interceptors are registered, authenticated admission
    /// and call recording run after pre-audit traffic gates and authentication
    /// interceptors so unauthenticated floods cannot saturate the audit store.
    /// The task store is wrapped so task event-log appends are also recorded.
    #[must_use]
    pub fn with_audit<S: crate::audit_hook::AuditSink + 'static>(self, sink: Arc<S>) -> Self {
        let sink: Arc<dyn crate::audit_hook::AuditSink> = sink;
        self.with_audit_arc(sink)
    }

    /// Installs a type-erased [`AuditSink`](crate::audit_hook::AuditSink).
    #[must_use]
    pub fn with_audit_arc(mut self, sink: Arc<dyn crate::audit_hook::AuditSink>) -> Self {
        if tokio::runtime::Handle::try_current().is_ok() {
            Arc::clone(&sink).ensure_background_workers();
        }
        self.audit = Some(sink);
        self
    }

    /// Registers a composable [`Plugin`](crate::plugin::Plugin) bundle whose
    /// interceptors, content hooks, stream filters, or audit sink are wired
    /// into the handler during [`build`](Self::build).
    #[must_use]
    pub fn with_plugin(mut self, plugin: impl crate::plugin::Plugin) -> Self {
        self.plugins.push(Arc::new(plugin));
        self
    }

    /// Registers an existing `Arc<dyn Plugin>`.
    #[must_use]
    pub fn with_plugin_arc(mut self, plugin: Arc<dyn crate::plugin::Plugin>) -> Self {
        self.plugins.push(plugin);
        self
    }

    /// Registers a [`ContentInterceptor`](crate::plugin::ContentInterceptor)
    /// that inspects or transforms inbound messages and outbound tasks,
    /// messages, and artifacts across every transport binding.
    #[must_use]
    pub fn with_content_interceptor(
        mut self,
        interceptor: impl crate::plugin::ContentInterceptor,
    ) -> Self {
        self.content_interceptors.push(Arc::new(interceptor));
        self
    }

    /// Registers a [`StreamFilter`](crate::plugin::StreamFilter) that inspects,
    /// mutates, suppresses, or aborts outbound stream chunks across every
    /// streaming binding.
    #[must_use]
    pub fn with_stream_filter(mut self, filter: impl crate::plugin::StreamFilter) -> Self {
        self.stream_filters.push(Arc::new(filter));
        self
    }

    /// Applies a deployment [`Profile`](crate::profile::Profile); see each
    /// profile for what it sets and what `build()` then requires.
    /// Profiles combine: each one applied adds its requirements.
    #[must_use]
    pub fn with_profile(mut self, profile: crate::profile::Profile) -> Self {
        match profile {
            crate::profile::Profile::Auditable(log) => {
                self.profiles.push(crate::profile::ProfileKind::Auditable);
                if self.approval_gate.is_none() {
                    self.approval_gate = Some(crate::approval::ApprovalGate::new());
                }
                self = self.with_audit_arc(log);
            }
            crate::profile::Profile::Production => {
                self.profiles.push(crate::profile::ProfileKind::Production);
            }
            crate::profile::Profile::DelegatedFleet => {
                self.profiles
                    .push(crate::profile::ProfileKind::DelegatedFleet);
            }
            crate::profile::Profile::MultiTenant => {
                self.profiles.push(crate::profile::ProfileKind::MultiTenant);
                // Named callers unless sharing was chosen on purpose, and a
                // request no one can place in a tenant is refused.
                if self.caller_isolation.is_none() {
                    self.caller_isolation = Some(CallerIsolation::EveryCaller);
                }
                self.require_resolved_tenant = true;
            }
            crate::profile::Profile::LocalDevelopment => {
                self.profiles
                    .push(crate::profile::ProfileKind::LocalDevelopment);
            }
            crate::profile::Profile::DurableProduction => {
                self.profiles
                    .push(crate::profile::ProfileKind::DurableProduction);
            }
            crate::profile::Profile::RegulatedData => {
                self.profiles
                    .push(crate::profile::ProfileKind::RegulatedData);
            }
        }
        self
    }

    /// Checks approval decisions before the executor sees them: see
    /// [`approval`](crate::approval). The agent card, if one is set, declares
    /// the approval extension.
    #[must_use]
    pub fn with_approval_gate(mut self, gate: crate::approval::ApprovalGate) -> Self {
        self.approval_gate = Some(gate);
        self
    }

    /// Puts an admission gate in front of the send path (audit H9, ADR
    /// 0045): a capacity, slots reserved per tenant, a bounded wait inside
    /// the send's budget, priority classes and weighted fairness, all set by
    /// the server. Without one, which is the default, a send the server has
    /// no room for is refused at once, as before.
    ///
    /// # Errors at build
    ///
    /// [`ServerError::Config`](crate::error::ServerError::Config) when the
    /// gate's capacity is 0 or above the concurrent-stream cap
    /// ([`with_max_concurrent_streams`](Self::with_max_concurrent_streams)),
    /// when its default share reserves slots, or when its reservations sum
    /// past its capacity.
    #[must_use]
    pub fn with_admission(mut self, admission: crate::admission::Admission) -> Self {
        self.admission = Some(admission);
        self
    }

    /// Reports this replica's load for balancers (audit H7, ADR 0046): `GET
    /// /load` answers it as JSON on the HTTP+JSON binding and the axum
    /// router, and every response the crate's server or the axum router
    /// sends carries it in [`LOAD_HEADER`](crate::LOAD_HEADER). Off by
    /// default; readiness does not change with it.
    #[must_use]
    pub const fn with_load_reporting(mut self) -> Self {
        self.load_reporting = true;
        self
    }

    /// Keeps [`halt`](crate::handler::RequestHandler::halt)s in `store` as well as in this
    /// process (ADR 0019): every handler sharing it follows a halt or resume
    /// given to any of them, and a restarted process comes back halted.
    ///
    /// The handler reads the store before it admits its first send, refusing
    /// sends while it cannot, then every
    /// [`with_halt_poll_interval`](Self::with_halt_poll_interval). A halt
    /// given elsewhere therefore stops this process's running tasks and
    /// refuses its sends within one interval; one given here acts at once.
    /// Use `PostgresHaltStore` (the `postgres` feature) across replicas,
    /// `SqliteHaltStore` (the `sqlite` feature) for one process that
    /// restarts.
    #[must_use]
    pub fn with_halt_store(mut self, store: impl crate::store::HaltStore) -> Self {
        self.halt_store = Some(Arc::new(store));
        self
    }

    /// How often a handler with a halt store reads it; default
    /// [`DEFAULT_HALT_POLL_INTERVAL`](crate::handler::DEFAULT_HALT_POLL_INTERVAL)
    /// (one second). It bounds how long a halt given on another replica
    /// takes to stop this one. `build` refuses zero.
    #[must_use]
    pub const fn with_halt_poll_interval(mut self, interval: std::time::Duration) -> Self {
        self.halt_poll_interval = interval;
        self
    }

    /// Grants leases on delegated tasks and stops a task whose lease lapses
    /// (ADR 0020; the lease extension, which the agent card then declares).
    ///
    /// A send whose message carries a grant
    /// ([`Lease::attach`](a2a_protocol_extensions::lease::Lease::attach)) has it
    /// stored here; a `GetTask` that activates the extension renews it, on
    /// any handler sharing the store; a task whose deadline passes is
    /// stopped as a [`halt`](crate::handler::RequestHandler::halt) stops it. Use
    /// [`InMemoryLeaseStore`](crate::store::InMemoryLeaseStore) for one
    /// process, `SqliteLeaseStore` (the `sqlite` feature) for the processes
    /// of one host, and `PostgresLeaseStore` (the `postgres` feature) across
    /// replicas.
    #[must_use]
    pub fn with_lease_store(mut self, store: impl crate::store::LeaseStore) -> Self {
        self.lease_store = Some(Arc::new(store));
        self
    }

    /// Lets [`Profile::Production`](crate::profile::Profile::Production)
    /// accept halt, lease, push-config and audit stores that keep their state
    /// in this process, on a task store that several processes share.
    ///
    /// Without it `build()` refuses that combination (audit E-F13, ADR 0025):
    /// a halt given to one replica would not reach the tasks another runs, a
    /// task delegated to one would be leased only there, a webhook registered
    /// through one would never be sent by the replica that runs the task, and
    /// each replica would keep an audit chain of its own. The task store
    /// being shared is read from it: it hands out turn claims
    /// (`TaskStore::turn_claims`), as the SQL stores do.
    ///
    /// Call this when the process-local store is the right one: a deployment
    /// that runs on one replica at a time over a shared database, or that
    /// routes every request for a task to one replica. It has no effect
    /// without the production profile, and none when the task store is not
    /// shared.
    #[must_use]
    pub const fn allow_process_local_stores(mut self) -> Self {
        self.allow_process_local_stores = true;
        self
    }

    /// Permits an ephemeral / in-memory audit store under
    /// [`Profile::Auditable`](crate::profile::Profile::Auditable) (for tests or
    /// local development).
    #[must_use]
    pub const fn allow_ephemeral_audit_store(mut self) -> Self {
        self.allow_ephemeral_audit_store = true;
        self
    }

    /// Permits an audit retention floor shorter than six months
    /// ([`AUDIT_SIX_MONTHS`](crate::audit_hook::AUDIT_SIX_MONTHS)) under
    /// [`Profile::Auditable`](crate::profile::Profile::Auditable).
    #[must_use]
    pub const fn allow_short_audit_retention(mut self) -> Self {
        self.allow_short_audit_retention = true;
        self
    }

    /// Claims each task for the length of a turn in `claims`, in place of the
    /// task store's own (`TaskStore::turn_claims`): one replica at a time
    /// runs a task, however many share the store (`crate::store::claim`).
    ///
    /// For a custom store several replicas share, whose writes must then
    /// also be fenced with
    /// [`current_fence`](crate::store::claim::current_fence). `build`
    /// refuses it over a store that provides claims of its own (the bundled
    /// PostgreSQL and SQLite stores): their writes are fenced against those,
    /// so claims kept anywhere else would refuse every write.
    #[must_use]
    pub fn with_turn_claims(mut self, claims: impl crate::store::TurnClaimStore) -> Self {
        self.turn_claims = TurnClaimsChoice::Given(Arc::new(claims));
        self
    }

    /// Takes no turn claims, even when the task store provides them.
    ///
    /// For a store only one replica uses: each send then saves the claim's
    /// round trips (two statements per turn, and one renewal per second
    /// while any turn runs). With several replicas sharing the store and no
    /// claims, every turn of a task must be routed to one replica, or two can
    /// run the same task at once and one can overwrite what the other wrote.
    #[must_use]
    pub fn without_turn_claims(mut self) -> Self {
        self.turn_claims = TurnClaimsChoice::Off;
        self
    }

    /// How long a turn claim lives without renewal, and how often the
    /// handler renews the claims it holds; defaults
    /// [`DEFAULT_TURN_CLAIM_TTL`](crate::handler::DEFAULT_TURN_CLAIM_TTL)
    /// (15 s) and
    /// [`DEFAULT_TURN_CLAIM_RENEWAL`](crate::handler::DEFAULT_TURN_CLAIM_RENEWAL)
    /// (1 s).
    ///
    /// The time to live bounds how long a task waits after the replica
    /// running it dies; the renewal interval, how long a cancel given on
    /// another replica takes to reach the executor. `build` refuses a time to
    /// live under [`MIN_TURN_CLAIM_TTL`](crate::handler::MIN_TURN_CLAIM_TTL)
    /// or a renewal interval that is zero or more than a third of it.
    #[must_use]
    pub const fn with_turn_claim_timing(
        mut self,
        ttl: std::time::Duration,
        renewal: std::time::Duration,
    ) -> Self {
        self.turn_claim_ttl = ttl;
        self.turn_claim_renewal = renewal;
        self
    }

    /// Names this replica in the claims it takes, for an operator reading
    /// the claims table; default `HOSTNAME` (a Kubernetes pod's name), else
    /// `replica`. The process id and a random suffix are appended, so two
    /// processes never share an owner.
    #[must_use]
    pub fn with_replica_name(mut self, name: impl Into<String>) -> Self {
        self.replica_name = Some(name.into());
        self
    }

    /// The longest lease a send may ask for; default
    /// [`DEFAULT_MAX_LEASE_TTL`](crate::handler::DEFAULT_MAX_LEASE_TTL)
    /// (an hour). A longer one is refused, as is one shorter than
    /// [`MIN_LEASE_TTL`](crate::handler::MIN_LEASE_TTL); `build` refuses a
    /// bound below that.
    #[must_use]
    pub const fn with_max_lease_ttl(mut self, ttl: std::time::Duration) -> Self {
        self.max_lease_ttl = ttl;
        self
    }

    /// Sets a tenant resolver for multi-tenant deployments.
    ///
    /// The resolver extracts a tenant identifier from each incoming request's
    /// [`CallContext`](crate::CallContext). That identifier is what partitions
    /// the tenant-aware stores, so setting a resolver is what makes data
    /// isolation real.
    ///
    /// It is also what keys per-tenant resource limits: pair it with
    /// [`with_tenant_config`](Self::with_tenant_config) and the limits of the
    /// resolved tenant are applied. Because every limit is keyed on what this
    /// resolver returns, a resolver that trusts client-supplied input lets a
    /// caller choose their own limits — see
    /// [`tenant_config`](crate::tenant_config).
    ///
    /// Defaults to `None` (single-tenant mode).
    #[must_use]
    pub fn with_tenant_resolver(mut self, resolver: impl TenantResolver) -> Self {
        self.tenant_resolver = Some(Arc::new(resolver));
        self
    }

    /// Enables strict multi-tenancy: reject any request for which a configured
    /// [`with_tenant_resolver`](Self::with_tenant_resolver) returns `None`
    /// (no tenant could be determined) instead of falling back to the shared
    /// default (`""`) partition.
    ///
    /// Use this when every request must carry an identifiable tenant — it closes
    /// the gap where header-less or unauthenticated callers would otherwise all
    /// share one default bucket. Has no effect unless a resolver is configured.
    ///
    /// Defaults to `false` (the resolver's documented `None` → default-partition
    /// behavior is preserved).
    #[must_use]
    pub const fn require_resolved_tenant(mut self) -> Self {
        self.require_resolved_tenant = true;
        self
    }

    /// Serves requests that name a tenant even though the stores do not
    /// partition by tenant.
    ///
    /// By default such a request is refused with `UnsupportedOperation`: a
    /// store that ignores the tenant would serve tenant B the records tenant A
    /// wrote. Call this only where tenants key something other than data —
    /// per-tenant limits through [`with_tenant_config`](Self::with_tenant_config)
    /// over a store every caller is meant to share. Every tenant then reads
    /// and writes the same records; that is what this opts in to.
    ///
    /// Has no effect when both stores answer
    /// [`isolates_tenants`](crate::store::TaskRepository::isolates_tenants).
    #[must_use]
    pub const fn accept_unisolated_tenants(mut self) -> Self {
        self.tenant_isolation = TenantIsolation::SharedAccepted;
        self
    }

    /// Gives every authenticated caller a partition of its own within its
    /// tenant (spec §13.1), and refuses a request whose caller no interceptor
    /// identified.
    ///
    /// Partitioning is already **the default whenever an interceptor
    /// [`authenticates`](crate::interceptor::ServerInterceptor::authenticates)**,
    /// with one difference: by default a request no interceptor identified (an
    /// unlabelled bearer token or API key) keeps the tenant's shared records,
    /// as it would with no isolation, so credentials that name nobody behave
    /// as before. A JWT without `sub` is refused under either. Call this when every caller must be
    /// identified: such a request is then refused with `PermissionDenied`, and
    /// `build()` refuses a chain with no authenticating interceptor.
    ///
    /// Without isolation the SDK scopes tasks by tenant only: two callers who
    /// pass the interceptors as different identities in the same tenant (or in
    /// the default single-tenant deployment) can get, list, cancel and
    /// subscribe to each other's tasks, and register webhooks on them. §13.1
    /// requires results scoped to the caller's authorization boundaries; this
    /// is the user-identity model of it. With it, the identity an
    /// authenticating interceptor sets ([`CallContext::set_caller_identity`])
    /// selects the records a request can reach: another caller's task is
    /// `TaskNotFound`, exactly as an unknown id is, so its existence is not
    /// revealed, and `ListTasks` returns only the caller's own.
    ///
    /// Per-tenant policy is unchanged: the halt switch, concurrency quotas,
    /// audit chains and metrics still see one tenant. Each caller's partition
    /// counts against the store's tenant limit
    /// ([`TenantStoreConfig::max_tenants`](crate::store::TenantStoreConfig::max_tenants),
    /// 1,000 by default, for the in-memory store; once reached, new callers
    /// are refused until partitions empty). The SQL tenant stores have no such
    /// limit.
    ///
    /// Models that share tasks between callers (roles, groups, projects) are
    /// not this: map the group to a tenant with a [`TenantResolver`] instead,
    /// or call [`share_tasks_across_callers`](Self::share_tasks_across_callers).
    ///
    /// # Stores and build errors
    ///
    /// Isolation, by default or by this call, needs a task store and a
    /// push-config store that partition by tenant. Left unset, both default to
    /// the tenant-aware in-memory stores. `build()` refuses a store you
    /// supplied that does not partition, since nothing would then keep callers
    /// apart, and refuses this call with no authenticating interceptor, since
    /// every request would then be refused for want of an identity.
    ///
    /// [`CallContext::set_caller_identity`]: crate::CallContext::set_caller_identity
    #[must_use]
    pub const fn isolate_tasks_by_caller(mut self) -> Self {
        self.caller_isolation = Some(CallerIsolation::EveryCaller);
        self
    }

    /// Keeps one set of records per tenant, shared by every caller in it, even
    /// when an interceptor authenticates.
    ///
    /// Spec §13.1 leaves the authorization model to the agent; this is the
    /// model in which every authenticated caller of a tenant may see every
    /// task in it, and it lets `build()` accept stores that do not partition
    /// by tenant. Without this call a handler with an authenticating
    /// interceptor isolates tasks by identified caller (see
    /// [`isolate_tasks_by_caller`](Self::isolate_tasks_by_caller)). Where the
    /// sharing group is known (a team, a project), mapping it to a tenant with
    /// a [`TenantResolver`] keeps other groups out and is usually the better
    /// fit.
    #[must_use]
    pub const fn share_tasks_across_callers(mut self) -> Self {
        self.caller_isolation = Some(CallerIsolation::Shared);
        self
    }

    /// Declares how a control outside this process is met, for the record:
    /// `how` says what the deployment does (`"backups: nightly pg_dump to
    /// another region; restore rehearsed 2026-10-30"`). Nothing checks it. It
    /// is carried into [`RequestHandler::profile_report`](crate::RequestHandler::profile_report)
    /// as declared, not verified, so the record of what the handler was built
    /// to promise says what the deployment said it does, beside what was
    /// checked. Declaring a control again replaces the earlier declaration.
    /// `build()` refuses a declaration whose text is blank, and
    /// [`Profile::RegulatedData`](crate::profile::Profile::RegulatedData)
    /// refuses to build without the declarations it relies on.
    #[must_use]
    pub fn declare_external_control(
        mut self,
        control: crate::profile::ExternalControl,
        how: impl Into<String>,
    ) -> Self {
        self.external_controls.retain(|(c, _)| *c != control);
        self.external_controls.push((control, how.into()));
        self
    }

    /// Applies per-tenant resource limits.
    ///
    /// The handler enforces `max_concurrent_tasks`, `executor_timeout` and
    /// `event_queue_capacity` from this configuration for every request, keyed
    /// on the tenant that [`with_tenant_resolver`](Self::with_tenant_resolver)
    /// resolved. `rate_limit_rps` needs one more step — the same config passed
    /// to [`RateLimitInterceptor::with_tenant_config`](crate::RateLimitInterceptor::with_tenant_config)
    /// — because the request is counted in an interceptor rather than here.
    ///
    /// See [`tenant_config`](crate::tenant_config) for where each limit is
    /// applied and what exceeding it returns.
    ///
    /// Defaults to `None`: uniform limits for all callers.
    #[must_use]
    pub fn with_tenant_config(mut self, config: PerTenantConfig) -> Self {
        self.tenant_config = Some(config);
        self
    }
}
