// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Handler assembly: plugin registration, decomposed store composition,
//! extension advertisement, and [`RequestHandler`] construction.

use std::sync::Arc;

use a2a_protocol_extensions::idempotency;
use a2a_protocol_types::agent_card::AgentCard;
use a2a_protocol_types::extensions::AgentExtension;

use super::{
    CallerIsolation, CardSetting, DEFAULT_MAX_CONCURRENT_STREAMS, RequestHandlerBuilder,
    TenantIsolation, TurnClaimsChoice,
};
use crate::error::ServerResult;
use crate::handler::RequestHandler;
use crate::push::{InMemoryPushConfigStore, PushConfigStore, PushSender};
use crate::store::{InMemoryTaskStore, TaskStore};
use crate::streaming::EventQueueManager;

impl RequestHandlerBuilder {
    /// [`build`](Self::build), in the `Arc` every dispatcher takes (audit
    /// G-17: every snippet wrapped `Arc::new(builder.build()?)`).
    ///
    /// # Errors
    ///
    /// As [`build`](Self::build).
    pub fn build_arc(self) -> ServerResult<Arc<RequestHandler>> {
        self.build().map(Arc::new)
    }

    /// Builds the [`RequestHandler`].
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::Config`](crate::error::ServerError::Config),
    /// naming what to change, if the configuration is one this handler cannot
    /// serve correctly:
    /// - an agent card the spec does not allow (`AgentCard::validate`), or a
    ///   signed card it would have to edit to declare an extension;
    /// - no agent card, unless [`without_agent_card`](Self::without_agent_card)
    ///   (spec §8.1);
    /// - an agent card whose `securityRequirements` ask for a credential when
    ///   no interceptor authenticates, unless
    ///   [`authenticated_upstream`](Self::authenticated_upstream); or an
    ///   authenticating interceptor that checks none of the schemes the card
    ///   declares (spec §3.3.2, §7.4, §13.3);
    /// - an agent card that declares `pushNotifications` with no
    ///   [`push sender`](Self::with_push_sender) (spec §3.3.4);
    /// - a zero executor timeout, `max_id_length`, `max_metadata_size` or
    ///   `push_delivery_timeout`;
    /// - tasks isolated by caller with a store that does not partition by
    ///   tenant, with no authenticating interceptor (when asked for
    ///   explicitly), or with an approval gate that needs a second approver
    ///   (see [`isolate_tasks_by_caller`](Self::isolate_tasks_by_caller));
    /// - an approval gate whose [quorum](crate::approval::ApprovalGate::with_quorum)
    ///   could never be met: `0`, more than its allowed approvers, or more
    ///   than one with tasks isolated by caller;
    /// - a [`Profile`](crate::profile::Profile) whose requirements are not
    ///   met.
    #[allow(clippy::too_many_lines)]
    pub fn build(mut self) -> ServerResult<RequestHandler> {
        // Register plugins before profile and limit checks so interceptors and
        // audit sinks contributed by plugins participate in profile validation.
        if !self.plugins.is_empty() {
            let mut registry = crate::plugin::PluginRegistry::default();
            for plugin in &self.plugins {
                plugin.register(&mut registry)?;
            }
            for interceptor in registry.interceptors {
                self.interceptors.push(interceptor);
            }
            self.content_interceptors
                .extend(registry.content_interceptors);
            self.stream_filters.extend(registry.stream_filters);
            if let Some(sink) = registry.audit_sink {
                if self.audit.is_some() {
                    return Err(crate::error::ServerError::Config(
                        "a plugin registered an AuditSink while with_audit(...) was already configured"
                            .to_owned(),
                    ));
                }
                if tokio::runtime::Handle::try_current().is_ok() {
                    Arc::clone(&sink).ensure_background_workers();
                }
                self.audit = Some(sink);
            }
        }

        // Resolve decomposed storage backends (`TaskRepository` + optional
        // `EventLog` / `IdempotencyStore` / `EventBus`) into a single
        // `CompositeTaskStore` before profile validation so every profile check
        // inspects the actual composed capabilities.
        if self.task_store.is_some()
            && (self.task_repository.is_some()
                || self.event_log.is_some()
                || self.idempotency_store.is_some())
        {
            return Err(crate::error::ServerError::Config(
                "cannot combine with_task_store(...) with with_task_repository(...), \
                 with_event_log(...), or with_idempotency_store(...): pass either a complete \
                 TaskStore or compose decomposed traits with with_task_repository(...)"
                    .to_owned(),
            ));
        }
        if self.task_repository.is_some()
            || self.event_log.is_some()
            || self.idempotency_store.is_some()
        {
            let repo: Arc<dyn crate::store::TaskRepository> =
                self.task_repository.take().unwrap_or_else(|| {
                    Arc::new(InMemoryTaskStore::with_config(
                        self.task_store_config.clone(),
                    ))
                });
            let mut composite = crate::store::CompositeTaskStore::from_arc(repo);
            if let Some(log) = self.event_log.take() {
                composite = composite.with_event_log_arc(log);
            }
            if let Some(idem) = self.idempotency_store.take() {
                composite = composite.with_idempotency_store_arc(idem);
            }
            if let Some(bus) = self.event_bus.clone() {
                composite = composite.with_event_bus_arc(bus);
            }
            self.task_store = Some(Arc::new(composite));
        }

        self.check_steering()?;
        self.check_settings()?;
        self.check_cards()?;
        self.check_profiles()?;
        // Read before any field is moved out below.
        let profile_report = self.profile_report();
        self.check_limits()?;

        // Spec §13.1: with an authenticating interceptor, each caller it
        // identifies gets a partition of its own, unless the builder said
        // otherwise.
        let caller_isolation = self.caller_isolation.unwrap_or_else(|| {
            if self.interceptors.has_authenticator() {
                CallerIsolation::IdentifiedCallers
            } else {
                CallerIsolation::Shared
            }
        });
        let isolate_callers = caller_isolation != CallerIsolation::Shared;

        // Resolve the store before the card is read: whether it can honour an
        // idempotency key is what decides whether the card may advertise one.
        // Isolation needs a store that partitions, so an unset one is the
        // tenant-aware kind then.
        let task_store_config = self.task_store_config;
        // The default store reports what only a store can see (an event that
        // never reached the log, a hold's ceiling dropping one) to the
        // handler's metrics. Left at its default it reported to nothing, and
        // those counts, the only sign an event was lost, never left the
        // process (independent audit, 2026-10-24). A store the caller
        // supplies keeps the metrics the caller gave it, and adopts the
        // handler's when it was given none (plan DVX-10, P2-8; until
        // 2026-11-29 such a store reported to nothing).
        let store_metrics = crate::metrics::MetricsHandle::from_arc(Arc::clone(&self.metrics));
        if let Some(store) = &self.task_store {
            store.adopt_metrics(&store_metrics);
        }
        let task_store: Arc<dyn TaskStore> = self.task_store.unwrap_or_else(|| {
            Arc::new(InMemoryTaskStore::with_config(task_store_config).with_metrics(store_metrics))
        });
        // Innermost, so a span measures the database and nothing wrapped
        // around it; a store that names no database is left as it is.
        #[cfg(feature = "tracing")]
        let task_store = crate::store::traced::TracedTaskStore::wrap(task_store);
        let mut interceptors = self.interceptors;
        let task_store: Arc<dyn TaskStore> = match &self.audit {
            Some(sink) => {
                interceptors.install_audit(
                    Arc::clone(sink).pre_auth_interceptor(Arc::clone(&self.metrics)),
                    Arc::clone(sink).post_auth_interceptor(Arc::clone(&self.metrics)),
                );
                Arc::clone(sink).wrap_task_store(task_store, Arc::clone(&self.metrics))
            }
            None => task_store,
        };

        // A server advertises an extension exactly when it can honour it. The
        // idempotency entry is derived from the store rather than set by hand,
        // so swapping in a store without the index removes the advertisement
        // in the same change, and a client can read the card to learn whether
        // a key will be deduplicated or refused instead of discovering it by
        // having a send run twice. The failure taxonomy needs no such gate:
        // every server classifies, because the classification happens in this
        // crate's own failure path rather than in a store that may or may not
        // support it.
        //
        // An operator who already declared an extension keeps their entry
        // untouched, `required` flag included. Neither entry is ever
        // `required` — a client that does not know the extension sends nothing
        // and is served exactly as before, and making one required would lock
        // those clients out for a feature they do not use.
        let card_unset = matches!(self.agent_card, CardSetting::Unset);
        let mut agent_card = match self.agent_card {
            CardSetting::Card(card) => Some(*card),
            CardSetting::Unset | CardSetting::Without => None,
        };
        let mut extended_agent_card = self.extended_agent_card.map(|card| *card);
        let mut wanted: Vec<AgentExtension> = Vec::new();
        if agent_card.is_some() || extended_agent_card.is_some() {
            if task_store.supports_idempotency() {
                wanted.push(
                    AgentExtension::new(idempotency::IDEMPOTENCY_EXTENSION_URI.to_owned())
                        .with_description(
                            "Client-supplied idempotency keys on message/send: a \
                         retried send returns the task the first one created \
                         instead of starting a second."
                                .to_owned(),
                        )
                        .with_required(false),
                );
            }
            if let Some(lease_store) = &self.lease_store {
                wanted.push(
                    AgentExtension::new(
                        a2a_protocol_extensions::lease::LEASE_EXTENSION_URI.to_owned(),
                    )
                    .with_description(
                        "A delegated task is stopped when its parent stops renewing \
                         its lease; a GetTask activating this extension renews it."
                            .to_owned(),
                    )
                    .with_required(false),
                );
                if lease_store.supports_lease_groups() {
                    wanted.push(
                        AgentExtension::new(
                            a2a_protocol_extensions::lease::LEASE_GROUP_EXTENSION_URI.to_owned(),
                        )
                        .with_description(
                            "Hierarchical lease groups: one GetTask heartbeat renews every \
                             child task bound to the group in O(1) RPCs."
                                .to_owned(),
                        )
                        .with_required(false),
                    );
                }
            }
            if self.approval_gate.is_some() {
                wanted.push(
                    AgentExtension::new(
                        a2a_protocol_extensions::approval::APPROVAL_EXTENSION_URI.to_owned(),
                    )
                    .with_description(
                        "An agent asks before it acts; the answer is bound to the \
                         digest of the action and checked against who may approve."
                            .to_owned(),
                    )
                    .with_required(false),
                );
            }
            if self.steering.is_some() {
                #[allow(deprecated)]
                let uri = a2a_protocol_extensions::steering::STEERING_EXTENSION_URI.to_owned();
                wanted.push(
                    AgentExtension::new(uri)
                        .with_description(
                            "A message to a running task, naming it and this extension, is \
                         put in the inbox of the turn that runs it instead of being \
                         refused; the response says where it went."
                                .to_owned(),
                        )
                        .with_required(false),
                );
            }
            wanted.extend(crate::handler::budget::always_declared());

            if let Some(card) = agent_card.as_mut() {
                advertise("agent card", card, &wanted)?;
            }
            if let Some(card) = extended_agent_card.as_mut() {
                advertise("extended agent card", card, &wanted)?;
            }
        }

        // §3.3.4: precompute the extension sets from the agent card so each
        // request checks required-extension support in O(request extensions).
        let (required_extensions, declared_extensions) = agent_card
            .as_ref()
            .and_then(|c| c.capabilities.extensions.as_ref())
            .map(|exts| {
                let declared: Vec<String> = exts.iter().map(|e| e.uri.clone()).collect();
                let required: Vec<String> = exts
                    .iter()
                    .filter(|e| e.required == Some(true))
                    .map(|e| e.uri.clone())
                    .collect();
                (required, declared)
            })
            .unwrap_or_default();

        let accepted_input_modes = crate::handler::input_modes::accepted_input_modes(
            agent_card.as_ref(),
            self.allow_undeclared_input_modes,
        );

        // An unset push-config store follows the task store: a deployment
        // that configured tenant-aware tasks gets tenant-aware push configs
        // too, rather than having every tenant refused because of a store it
        // never chose.
        // A task store shared by several processes (one that hands out turn
        // claims: the SQL stores) with push configs kept in this process's
        // memory: a config registered on one replica is never seen by the
        // replica running the task, so its webhook is never called, and
        // every config is lost on restart (audit E-F4, 2026-10-29). Refused
        // when the card promises push notifications.
        if self.push_config_store.is_none()
            && task_store.turn_claims().is_some()
            && agent_card
                .as_ref()
                .is_some_and(|c| c.capabilities.push_notifications == Some(true))
        {
            return Err(crate::error::ServerError::Config(
                "the agent card declares pushNotifications and the task store is shared \
                 between processes, but push configs would be kept in this process's memory: \
                 a config registered through one replica is not seen by another, and none \
                 survives a restart. Call with_push_config_store with the store matching the \
                 task store (PostgresPushConfigStore or SqlitePushConfigStore), or \
                 with_push_config_store(InMemoryPushConfigStore::new()) \
                 to keep them in memory on purpose"
                    .to_owned(),
            ));
        }
        let push_config_store: Arc<dyn PushConfigStore> = self
            .push_config_store
            .unwrap_or_else(|| Arc::new(InMemoryPushConfigStore::new()));
        let stores_isolate = task_store.isolates_tenants() && push_config_store.isolates_tenants();
        let propagators = self
            .propagators
            .clone()
            .unwrap_or_else(a2a_protocol_types::trace_context::baggage::Propagators::from_env);
        for _name in &propagators.unknown {
            trace_warn!(
                propagator = %_name,
                "OTEL_PROPAGATORS names a propagator this server does not read; ignored \
                 (it reads tracecontext and baggage)"
            );
        }
        let refuse_unisolated_tenants =
            !stores_isolate && self.tenant_isolation == TenantIsolation::Required;
        if isolate_callers && !stores_isolate {
            let why = if self.caller_isolation.is_none() {
                "an authenticating interceptor makes this handler isolate tasks by caller \
                 (spec §13.1), which needs a task store and a push-config store that \
                 partition by tenant (isolates_tenants() == true); these do not, so every \
                 caller would share one set of records. Use a tenant-isolating store, or call \
                 share_tasks_across_callers() to keep one set of records per tenant"
            } else {
                "isolate_tasks_by_caller needs a task store and a push-config store that \
                 partition by tenant (isolates_tenants() == true); these do not, so every \
                 caller would share one set of records"
            };
            return Err(crate::error::ServerError::Config(why.to_owned()));
        }
        if isolate_callers && !interceptors.has_authenticator() {
            return Err(crate::error::ServerError::Config(
                "isolate_tasks_by_caller needs an authenticating interceptor to identify \
                 callers; without one every request would be refused"
                    .to_owned(),
            ));
        }
        if let Some(why) = self
            .approval_gate
            .as_ref()
            .and_then(|gate| gate.unsatisfiable(isolate_callers))
        {
            return Err(crate::error::ServerError::Config(why));
        }
        if isolate_callers
            && self
                .approval_gate
                .as_ref()
                .is_some_and(crate::approval::ApprovalGate::needs_another_caller)
        {
            let why = if self.caller_isolation.is_none() {
                "an authenticating interceptor makes this handler isolate tasks by caller \
                 (spec §13.1), and the approval gate needs a caller other than the \
                 requester to answer, who could then never reach the requester's task. \
                 Call share_tasks_across_callers(), give the approvers a narrow grant with \
                 ApprovalGate::with_review_grants(), or let requesters answer their own \
                 runs with ApprovalGate::allowing_self_approval()"
            } else {
                "isolate_tasks_by_caller keeps every caller from another's tasks, and the \
                 approval gate needs a caller other than the requester to answer, so no \
                 decision could ever be admitted. Call share_tasks_across_callers() \
                 instead, give the approvers a narrow grant with \
                 ApprovalGate::with_review_grants(), or let requesters answer their own \
                 runs with ApprovalGate::allowing_self_approval()"
            };
            return Err(crate::error::ServerError::Config(why.to_owned()));
        }
        if card_unset {
            return Err(crate::error::ServerError::Config(
                "an A2A server must make an agent card available (spec §8.1): call \
                 with_agent_card(card), or without_agent_card() if the card is \
                 published elsewhere or this handler is not a public A2A server"
                    .to_owned(),
            ));
        }

        // Read before `task_store` moves into the handler.
        let turn_claims = match self.turn_claims {
            TurnClaimsChoice::Off => {
                // Nothing then ends a task whose replica dies mid-turn: it
                // stays `working` until a send for it arrives (audit H3).
                if task_store.database().is_some() {
                    trace_warn!(
                        "turn claims are off over a store that names a database: a task whose \
                         replica dies mid-turn will stay `working`, and nothing reaps it; \
                         without_turn_claims is for a store only one replica uses, and even \
                         then a restart leaves its running tasks unfinished"
                    );
                }
                None
            }
            // A store with claims of its own fences each write against them,
            // in its own database: claims kept anywhere else never satisfy
            // that fence, and every turn's first write would be refused.
            TurnClaimsChoice::Given(_) if task_store.turn_claims().is_some() => {
                return Err(crate::error::ServerError::Config(
                    "with_turn_claims: this task store provides its own turn claims and \
                     fences its writes against them, so claims kept elsewhere would refuse \
                     every write; drop with_turn_claims to use the store's own"
                        .to_owned(),
                ));
            }
            TurnClaimsChoice::Given(store) => Some(store),
            TurnClaimsChoice::FromStore => task_store.turn_claims(),
        }
        .map(|store| {
            let claims = crate::handler::claims::TurnClaims::new(
                store,
                self.replica_name,
                self.turn_claim_ttl,
                self.turn_claim_renewal,
            );
            Arc::new(match self.steering {
                Some(config) => claims.with_steering(crate::handler::claims::SteeringSync {
                    listen: config.notifications(),
                    metrics: Arc::clone(&self.metrics),
                    #[cfg(feature = "encryption")]
                    cipher: self.steering_cipher.clone(),
                }),
                None => claims,
            })
        });

        let push_sender = signing_push(self.push_sender, &self.outbound);
        // Outermost, so the signing wrapper and a custom sender are both bounded.
        let push_sender = push_sender
            .map(|sender| crate::push::gate::gated(sender, &self.handler_limits, &self.metrics));
        // Outside the gate: a suspended webhook is skipped before it takes a
        // slot, and a `410` is read off the answer the gate let through (D-05).
        let push_sender = push_sender.map(|sender| {
            crate::push::health::watched(
                sender,
                Arc::clone(&push_config_store),
                &self.handler_limits,
            )
        });
        let in_flight = crate::handler::InFlight::default();
        let push_lanes = crate::handler::PushLanes::with_reservations(
            Arc::clone(&push_config_store),
            push_sender.clone(),
            self.handler_limits.clone(),
            Arc::clone(&self.metrics),
            in_flight.background().clone(),
            self.push_outbox
                .map(|outbox| (outbox, in_flight.shutdown_token())),
            // Settles the reservations a replica that stopped leaves (H14).
            Some(Arc::clone(&task_store)),
        );
        // The deliveries owed are kept, not left to one attempt from memory
        // when the outbox refuses them (X3-9).
        if self
            .profiles
            .contains(&crate::profile::ProfileKind::DurableProduction)
        {
            push_lanes.keep_unrecorded();
        }
        if let Some((unready_at, ready_at)) = self.handler_limits.saturation_readiness
            && ready_at >= unready_at
        {
            return Err(crate::error::ServerError::Config(format!(
                "saturation readiness ({unready_at}, {ready_at}): the ready threshold must be \
                 below the unready one, or readiness has no band to keep it from flapping"
            )));
        }
        let admission = match self.admission {
            None => None,
            Some(admission) => {
                let cap = self
                    .max_concurrent_streams
                    .unwrap_or(DEFAULT_MAX_CONCURRENT_STREAMS);
                if let Some(why) = admission.invalid(cap) {
                    return Err(crate::error::ServerError::Config(why));
                }
                Some(crate::admission::gate::AdmissionGate::new(admission))
            }
        };
        let max_context_locks = self.handler_limits.max_context_locks;
        let handler = RequestHandler {
            profile_report,
            executor: self.executor,
            task_store,
            event_bus: self.event_bus,
            artifact_blob_store: self.artifact_blob_store,
            turn_checkpoints: self.turn_checkpoints,
            push_config_store,
            push_sender,
            push_lanes,
            event_queue_manager: {
                let mut mgr = self
                    .event_queue_capacity
                    .map_or_else(EventQueueManager::new, EventQueueManager::with_capacity);
                if let Some(max_size) = self.max_event_size {
                    mgr = mgr.with_max_event_size(max_size);
                }
                mgr = mgr.with_max_concurrent_queues(
                    self.max_concurrent_streams
                        .unwrap_or(DEFAULT_MAX_CONCURRENT_STREAMS),
                );
                mgr = mgr.with_metrics(Arc::clone(&self.metrics));
                mgr = mgr.with_terminal_confirmation(self.handler_limits.terminal_confirmation);
                if let Some(max) = self.handler_limits.max_buffered_event_bytes {
                    mgr = mgr.with_max_buffered_bytes(max);
                }
                // An executor that fills the queue while the consumer retries
                // a write waits as long as that retry may last, rather than
                // failing a turn the store was about to take again.
                mgr.with_write_timeout(
                    crate::streaming::event_queue::DEFAULT_WRITE_TIMEOUT
                        .max(self.handler_limits.store_write_retry),
                )
            },
            interceptors,
            agent_card,
            ai_catalog: self.ai_catalog,
            extended_agent_card,
            extended_card_provider: self.extended_card_provider,
            advertised_extensions: wanted,
            executor_timeout: self.executor_timeout,
            metrics: self.metrics,
            limits: self.handler_limits,
            file_urls: if self.refuse_private_file_urls {
                crate::handler::FileUrls::PublicOnly
            } else {
                crate::handler::FileUrls::Any
            },
            tenant_resolver: self.tenant_resolver,
            require_resolved_tenant: self.require_resolved_tenant,
            refuse_unisolated_tenants,
            caller_isolation,
            inbound_trace_policy: if propagators.tracecontext
                || self.inbound_trace_policy != crate::handler::InboundTracePolicy::Continue
            {
                self.inbound_trace_policy
            } else {
                crate::handler::InboundTracePolicy::Restart
            },
            #[cfg(feature = "otel")]
            baggage: if propagators.baggage {
                self.baggage
            } else {
                a2a_protocol_types::trace_context::baggage::BaggagePolicy::Off
            },
            span_settings: self.span_settings,
            outbound: self.outbound,
            inbound: self.inbound,
            allow_unauthenticated_extended_card: self.auth_waivers.extended_card,
            accepted_input_modes,
            required_extensions,
            declared_extensions,
            tenant_config: self.tenant_config,
            cancellation_tokens: Arc::new(tokio::sync::RwLock::new(
                std::collections::HashMap::new(),
            )),
            token_eviction: std::sync::Mutex::default(),
            context_locks: Arc::new(crate::handler::locks::ShardedKeyLocks::new(
                max_context_locks,
            )),
            tenant_slots: Arc::new(tokio::sync::RwLock::new(std::collections::HashMap::new())),
            in_flight,
            halts: Arc::default(),
            subscribers: Arc::default(),
            leases: self.lease_store.map(|store| crate::handler::lease::Leases {
                store,
                max_ttl: self.max_lease_ttl,
                watch: Arc::default(),
                strict: crate::handler::lease::strict_drain(&self.profiles),
                pre_partition_drained: std::sync::atomic::AtomicBool::new(false),
            }),
            halt_sync: self.halt_store.map(|store| {
                Arc::new(crate::handler::halt::sync::HaltSync::new(
                    store,
                    self.halt_poll_interval,
                ))
            }),
            approval_gate: self.approval_gate,
            turn_claims,
            unrecorded_ending: if crate::handler::lease::strict_drain(&self.profiles) {
                crate::handler::claims::UnrecordedEnding::Refuse
            } else {
                crate::handler::claims::UnrecordedEnding::Proceed
            },
            steering: self.steering,
            #[cfg(feature = "encryption")]
            steering_cipher: self.steering_cipher,
            audit: self.audit,
            plugins: crate::plugin::PluginRuntime::new(
                self.plugins,
                self.content_interceptors,
                self.stream_filters,
            ),
            draining: std::sync::atomic::AtomicBool::new(false),
            admission,
            load_reporting: if self.load_reporting {
                crate::handler::LoadReporting::On
            } else {
                crate::handler::LoadReporting::Off
            },
            saturated: std::sync::atomic::AtomicBool::new(false),
            generation_notifier: Arc::new(
                crate::handler::generation_notify::GenerationNotifier::new(),
            ),
        };
        // Started now when a runtime is running, which is the usual case (a
        // handler is built in `#[tokio::main]`): until 2026-11-01 it started
        // at the first request, so a replica that was alive and idle, the
        // survivor of a dead peer, ended nothing until someone called it
        // (audit NEW-h-s0-5). Built outside a runtime it still starts from the
        // first request, where one is certain.
        if tokio::runtime::Handle::try_current().is_ok() {
            handler.start_reaper();
            handler.start_halt_poller();
        }
        Ok(handler)
    }
}

/// Adds to `card` each extension in `wanted` it does not declare, keeping an
/// entry the operator wrote as it is. Refused on a signed card that would
/// change, since the card served would no longer verify.
pub(crate) fn advertise(
    which: &str,
    card: &mut AgentCard,
    wanted: &[AgentExtension],
) -> ServerResult<()> {
    let declared = card.capabilities.extensions.as_deref().unwrap_or(&[]);
    let missing: Vec<AgentExtension> = wanted
        .iter()
        .filter(|w| !declared.iter().any(|have| have.uri == w.uri))
        .cloned()
        .collect();
    // `canonicalize_card` strips only `signatures`, so
    // `capabilities.extensions` is inside the bytes a signature covers.
    // Appending an entry to a card that is already signed would leave
    // the served card canonicalizing to bytes the operator never
    // signed, and every client that verifies would fail — silently,
    // because nothing on this side reads the signature again. Refusing
    // is the only honest answer: declare the extensions on the card and
    // sign the card that results, or serve it unsigned.
    if !missing.is_empty()
        && card
            .signatures
            .as_ref()
            .is_some_and(|sigs| !sigs.is_empty())
    {
        let uris: Vec<&str> = missing.iter().map(|e| e.uri.as_str()).collect();
        return Err(crate::error::ServerError::Config(format!(
            "the {which} carries a signature but does not declare {}. \
             Advertising an extension edits `capabilities.extensions`, \
             which is inside the signed bytes, so the card this server \
             would serve no longer verifies against its own signature. \
             Declare the extension on the card before signing it, or \
             supply the card unsigned.",
            uris.join(", ")
        )));
    }

    if !missing.is_empty() {
        card.capabilities
            .extensions
            .get_or_insert_with(Vec::new)
            .extend(missing);
    }
    Ok(())
}

/// `sender`, signing each event first when `outbound` signs (ADR 0027).
#[cfg_attr(not(feature = "signing"), allow(clippy::missing_const_for_fn))]
fn signing_push(
    sender: Option<Arc<dyn PushSender>>,
    outbound: &crate::provenance::Outbound,
) -> Option<Arc<dyn PushSender>> {
    #[cfg(feature = "signing")]
    if outbound.signs() {
        return sender.map(|inner| -> Arc<dyn PushSender> {
            Arc::new(crate::provenance::SigningPushSender {
                inner,
                outbound: outbound.clone(),
            })
        });
    }
    #[cfg(not(feature = "signing"))]
    let _ = outbound;
    sender
}
