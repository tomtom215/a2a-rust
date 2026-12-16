// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Core builder setters for storage backends, push delivery, agent cards,
//! streaming, handler limits, metrics, observability, and auth waivers.

use std::sync::Arc;
use std::time::Duration;

use a2a_protocol_types::agent_card::AgentCard;

use super::{CardSetting, RequestHandlerBuilder};
#[cfg(doc)]
use super::{DEFAULT_EXECUTOR_TIMEOUT, DEFAULT_MAX_CONCURRENT_STREAMS};
use crate::handler::HandlerLimits;
use crate::interceptor::ServerInterceptor;
use crate::metrics::Metrics;
use crate::push::{PushConfigStore, PushSender};
use crate::store::{TaskStore, TaskStoreConfig};

impl RequestHandlerBuilder {
    /// Sets a custom task store.
    #[must_use]
    pub fn with_task_store(mut self, store: impl TaskStore + 'static) -> Self {
        self.task_store = Some(Arc::new(store));
        self
    }

    /// Sets a custom task store from an existing `Arc`.
    ///
    /// Use this when you want to share a store instance across multiple
    /// handlers or access it from background tasks.
    #[must_use]
    pub fn with_task_store_arc(mut self, store: Arc<dyn TaskStore>) -> Self {
        self.task_store = Some(store);
        self
    }

    /// Sets a decomposed [`TaskRepository`](crate::store::TaskRepository)
    /// backend, composed with any [`with_event_log`](Self::with_event_log),
    /// [`with_idempotency_store`](Self::with_idempotency_store), and
    /// [`with_event_bus`](Self::with_event_bus) components into a
    /// [`CompositeTaskStore`](crate::store::CompositeTaskStore) at build time.
    #[must_use]
    pub fn with_task_repository(
        mut self,
        repository: impl crate::store::TaskRepository + 'static,
    ) -> Self {
        self.task_repository = Some(Arc::new(repository));
        self
    }

    /// Sets a decomposed [`TaskRepository`](crate::store::TaskRepository) from
    /// an existing `Arc`.
    #[must_use]
    pub fn with_task_repository_arc(
        mut self,
        repository: Arc<dyn crate::store::TaskRepository>,
    ) -> Self {
        self.task_repository = Some(repository);
        self
    }

    /// Attaches an explicit [`EventLog`](crate::store::EventLog) backend when
    /// composing storage via [`with_task_repository`](Self::with_task_repository).
    #[must_use]
    pub fn with_event_log(mut self, log: impl crate::store::EventLog + 'static) -> Self {
        self.event_log = Some(Arc::new(log));
        self
    }

    /// Attaches an explicit [`EventLog`](crate::store::EventLog) from an
    /// existing `Arc`.
    #[must_use]
    pub fn with_event_log_arc(mut self, log: Arc<dyn crate::store::EventLog>) -> Self {
        self.event_log = Some(log);
        self
    }

    /// Attaches an explicit [`IdempotencyStore`](crate::store::IdempotencyStore)
    /// backend when composing storage via
    /// [`with_task_repository`](Self::with_task_repository).
    #[must_use]
    pub fn with_idempotency_store(
        mut self,
        store: impl crate::store::IdempotencyStore + 'static,
    ) -> Self {
        self.idempotency_store = Some(Arc::new(store));
        self
    }

    /// Attaches an explicit [`IdempotencyStore`](crate::store::IdempotencyStore)
    /// from an existing `Arc`.
    #[must_use]
    pub fn with_idempotency_store_arc(
        mut self,
        store: Arc<dyn crate::store::IdempotencyStore>,
    ) -> Self {
        self.idempotency_store = Some(store);
        self
    }

    /// Attaches a pluggable [`EventBus`](crate::store::EventBus) for
    /// cross-replica `SubscribeToTask` wakeups (decoupling live delivery
    /// wakeups from database-specific `LISTEN/NOTIFY`).
    #[must_use]
    pub fn with_event_bus(mut self, bus: impl crate::store::EventBus + 'static) -> Self {
        self.event_bus = Some(Arc::new(bus));
        self
    }

    /// Attaches a pluggable [`EventBus`](crate::store::EventBus) from an
    /// existing `Arc`.
    #[must_use]
    pub fn with_event_bus_arc(mut self, bus: Arc<dyn crate::store::EventBus>) -> Self {
        self.event_bus = Some(bus);
        self
    }

    /// Configures external blob offload for large `PartContent::Raw` artifact
    /// payloads before persistence to the task store.
    #[must_use]
    pub fn with_artifact_blob_store(
        mut self,
        store: Arc<dyn crate::store::ArtifactBlobStore>,
        policy: crate::store::ArtifactOffloadPolicy,
    ) -> Self {
        self.artifact_blob_store = Some((store, policy));
        self
    }

    /// Attaches a durable-execution [`TurnCheckpointStore`](crate::store::TurnCheckpointStore)
    /// exposed to executors via [`RequestContext::turn_checkpoints`](crate::RequestContext::turn_checkpoints).
    #[must_use]
    pub fn with_turn_checkpoint_store(
        mut self,
        store: impl crate::store::TurnCheckpointStore + 'static,
    ) -> Self {
        self.turn_checkpoints = Some(Arc::new(store));
        self
    }

    /// Attaches a durable-execution [`TurnCheckpointStore`](crate::store::TurnCheckpointStore)
    /// from an existing `Arc`.
    #[must_use]
    pub fn with_turn_checkpoint_store_arc(
        mut self,
        store: Arc<dyn crate::store::TurnCheckpointStore>,
    ) -> Self {
        self.turn_checkpoints = Some(store);
        self
    }

    /// Configures the default [`InMemoryTaskStore`](crate::store::InMemoryTaskStore) with custom TTL and capacity settings.
    ///
    /// These settings apply to the default partition and every tenant/caller
    /// partition, so the store holds up to
    /// [`max_tenants`](crate::store::TenantStoreConfig::max_tenants) (1,000)
    /// times the capacity. To bound total tasks or tenant count explicitly,
    /// pass an [`InMemoryTaskStore::with_tenant_config`](crate::store::InMemoryTaskStore::with_tenant_config) via
    /// [`with_task_store`](Self::with_task_store).
    ///
    /// # Panics
    ///
    /// Panics in debug builds if a custom task store has already been set via
    /// [`with_task_store`](Self::with_task_store), since the config would be
    /// silently ignored.
    #[must_use]
    pub fn with_task_store_config(mut self, config: TaskStoreConfig) -> Self {
        debug_assert!(
            self.task_store.is_none(),
            "with_task_store_config() called after with_task_store(); \
             the config will be ignored because a custom store was already set"
        );
        self.task_store_config = config;
        self
    }

    /// Sets a custom push configuration store.
    #[must_use]
    pub fn with_push_config_store(mut self, store: impl PushConfigStore + 'static) -> Self {
        self.push_config_store = Some(Arc::new(store));
        self
    }

    /// Sets a push-config store from an existing `Arc`, to keep a handle for
    /// work outside requests, such as a tenant-aware store's
    /// `erase_caller`.
    #[must_use]
    pub fn with_push_config_store_arc(mut self, store: Arc<dyn PushConfigStore>) -> Self {
        self.push_config_store = Some(store);
        self
    }

    /// Sets a push notification sender.
    #[must_use]
    pub fn with_push_sender(mut self, sender: impl PushSender + 'static) -> Self {
        self.push_sender = Some(Arc::new(sender));
        self
    }

    /// Keeps webhook deliveries in `outbox` until they are delivered, instead
    /// of in memory (ADR 0037): a delivery waiting or being retried when the
    /// process stops is delivered after it, by this replica or any other that
    /// shares the outbox, with the same `A2A-Delivery-Id`, and a webhook that
    /// is down is retried with backoff for up to
    /// [`push_outbox_max_age`](crate::limits::HandlerLimits::push_outbox_max_age).
    /// Delivery is then at least once. Needs a push sender; without one there
    /// is nothing to deliver with and the outbox is not used.
    ///
    /// The handler's worker claims rows from the moment the handler is built
    /// inside a Tokio runtime (or, built outside one, from its first event),
    /// so a replica that restarts delivers what an earlier process left.
    #[must_use]
    pub fn with_push_outbox(mut self, outbox: Arc<dyn crate::push::outbox::PushOutbox>) -> Self {
        self.push_outbox = Some(outbox);
        self
    }

    /// Adds a server interceptor to the chain.
    #[must_use]
    pub fn with_interceptor(mut self, interceptor: impl ServerInterceptor + 'static) -> Self {
        self.interceptors.push(Arc::new(interceptor));
        self
    }

    /// Sets a timeout for executor execution.
    ///
    /// If the executor does not complete within this duration, the task is
    /// marked as failed with a timeout error — which the client sees, so this
    /// is not a silent outcome.
    ///
    /// Defaults to [`DEFAULT_EXECUTOR_TIMEOUT`] (1 hour). Match it to the
    /// slowest work your agent legitimately does; too short a value fails real
    /// tasks, which is why the default is generous rather than tight.
    #[must_use]
    pub const fn with_executor_timeout(mut self, timeout: Duration) -> Self {
        self.executor_timeout = Some(timeout);
        self
    }

    /// Removes the executor timeout entirely.
    ///
    /// An executor that never returns then pins its task, its event queue and
    /// its cancellation token for the life of the process. With
    /// `max_cancellation_tokens` at its default of 10,000, enough of them stop
    /// the handler accepting work — and nothing reclaims them in between.
    ///
    /// Deliberately a named method rather than `with_executor_timeout(None)`:
    /// unbounded execution is a position worth stating out loud, and it should
    /// be greppable in a deployment's source.
    #[must_use]
    pub const fn without_executor_timeout(mut self) -> Self {
        self.executor_timeout = None;
        self
    }

    /// Sets the agent card for discovery responses.
    ///
    /// The JSON-RPC and HTTP+JSON dispatchers serve it at
    /// `/.well-known/agent-card.json`, and the handler checks requests
    /// against what it declares: streaming, push notifications, input modes,
    /// required extensions, the extended card. `build()` requires a card
    /// unless told [`without_agent_card`](Self::without_agent_card).
    #[must_use]
    pub fn with_agent_card(mut self, card: AgentCard) -> Self {
        self.agent_card = CardSetting::Card(Box::new(card));
        self
    }

    /// Sets the card `GetExtendedAgentCard` serves to an authenticated caller
    /// (spec §3.1.11, §13.3): the public card plus whatever the agent offers
    /// only to clients it knows, such as more skills or a security scheme.
    ///
    /// Without it, a handler whose card declares
    /// `capabilities.extendedAgentCard` answers `GetExtendedAgentCard` with
    /// `ExtendedAgentCardNotConfiguredError`, as §3.1.11 and §13.3 require.
    /// Until 0.15 it served the public card in its place; to keep serving
    /// the same content, pass the public card here.
    ///
    /// `build()` checks it as it checks the public card: it must be valid, a
    /// push-notification capability needs a sender, and the extensions this
    /// server can honour are advertised on it too, since a client that
    /// fetches it uses its capabilities from then on. `build()` refuses it
    /// when the public card does not declare `extendedAgentCard`, since it
    /// would never be served. Without a public card
    /// ([`without_agent_card`](Self::without_agent_card)) it is served, the
    /// card published elsewhere being the one that declares it.
    #[must_use]
    pub fn with_extended_agent_card(mut self, card: AgentCard) -> Self {
        self.extended_agent_card = Some(Box::new(card));
        self
    }

    /// Sets an explicit [`AiCatalog`](a2a_protocol_types::ai_catalog::AiCatalog)
    /// served at `/.well-known/ai-catalog.json`.
    ///
    /// When omitted, HTTP dispatchers automatically synthesize a single-entry
    /// catalog from the configured public [`AgentCard`].
    #[must_use]
    pub fn with_ai_catalog(mut self, catalog: a2a_protocol_types::ai_catalog::AiCatalog) -> Self {
        self.ai_catalog = Some(catalog);
        self
    }

    /// Chooses, per caller, the extended card `GetExtendedAgentCard` serves
    /// (spec §13.3: "Agents MAY return different extended card content based
    /// on the authenticated client's identity or authorization level").
    ///
    /// The provider is given the request's [`CallContext`](crate::CallContext),
    /// after the interceptor chain has authenticated it, and the card set with
    /// [`with_extended_agent_card`](Self::with_extended_agent_card), which
    /// `build()` therefore requires. The card it returns is checked as that
    /// one is; see [`ExtendedCardProvider`](crate::agent_card::ExtendedCardProvider).
    #[must_use]
    pub fn with_extended_card_provider(
        mut self,
        provider: impl crate::agent_card::ExtendedCardProvider,
    ) -> Self {
        self.extended_card_provider = Some(Arc::new(provider));
        self
    }

    /// Builds a handler with no agent card.
    ///
    /// Spec §8.1: an A2A server MUST make an agent card available, so
    /// `build()` refuses a handler without one unless this is called. Call it
    /// when the card is published by something other than this handler (a
    /// gateway, or your own route serving a
    /// [`DynamicAgentCardHandler`](crate::agent_card::DynamicAgentCardHandler)),
    /// or when the handler is not a public A2A server at all, as in a test.
    ///
    /// Without a card the dispatchers answer `/.well-known/agent-card.json`
    /// with 404, `GetExtendedAgentCard` answers `UnsupportedOperationError`
    /// (SPEC §13.3: nothing here declares the capability) unless [`with_extended_agent_card`](Self::with_extended_agent_card) set
    /// one, and nothing a card would declare is checked: streaming and push
    /// notifications are served, any input mode is accepted, no extension is
    /// required, and none is advertised.
    #[must_use]
    pub fn without_agent_card(mut self) -> Self {
        self.agent_card = CardSetting::Without;
        self
    }

    /// Sets the event queue channel capacity for streaming.
    ///
    /// Defaults to [`DEFAULT_QUEUE_CAPACITY`] (256 items). Higher values allow
    /// more events to be buffered before backpressure is applied. Lower values
    /// reduce memory footprint at the cost of earlier slow-consumer stalls.
    ///
    /// [`DEFAULT_QUEUE_CAPACITY`]: crate::streaming::event_queue::DEFAULT_QUEUE_CAPACITY
    #[must_use]
    pub const fn with_event_queue_capacity(mut self, capacity: usize) -> Self {
        self.event_queue_capacity = Some(capacity);
        self
    }

    /// Sets the maximum serialized event size in bytes.
    ///
    /// Events exceeding this size are rejected to prevent OOM conditions.
    /// Defaults to 16 MiB.
    #[must_use]
    pub const fn with_max_event_size(mut self, max_event_size: usize) -> Self {
        self.max_event_size = Some(max_event_size);
        self
    }

    /// Sets the maximum number of concurrent event queues: one per task being
    /// run, whether its send blocks or streams.
    ///
    /// Limits memory usage from concurrent tasks. When the limit is
    /// reached, a send that would open one more is refused as overloaded.
    /// Defaults to
    /// [`DEFAULT_MAX_CONCURRENT_STREAMS`] (1024); pass `usize::MAX` to
    /// effectively disable the ceiling.
    #[must_use]
    pub const fn with_max_concurrent_streams(mut self, max: usize) -> Self {
        self.max_concurrent_streams = Some(max);
        self
    }

    /// Concise alias for [`with_handler_limits`](Self::with_handler_limits).
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use a2a_protocol_server::{HandlerLimits, RequestHandlerBuilder, agent_executor};
    ///
    /// struct Echo;
    /// agent_executor!(Echo, |_ctx, _queue| async { Ok(()) });
    ///
    /// # fn example() -> Result<(), a2a_protocol_server::ServerError> {
    /// let handler = RequestHandlerBuilder::new(Echo)
    ///     .without_agent_card()
    ///     .with_limits(HandlerLimits::default())
    ///     .build_arc()?;
    /// # let _ = handler;
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub const fn with_limits(mut self, limits: HandlerLimits) -> Self {
        self.handler_limits = limits;
        self
    }

    /// Sets configurable limits for the handler (ID lengths, metadata size, etc.).
    ///
    /// Defaults to [`HandlerLimits::default()`].
    #[must_use]
    pub const fn with_handler_limits(mut self, limits: HandlerLimits) -> Self {
        self.handler_limits = limits;
        self
    }

    /// Sets a metrics observer for handler activity.
    ///
    /// Defaults to `OtelMetrics` instruments on the global meter provider as
    /// it stands at each measurement (`otel`), else `NoopMetrics`.
    ///
    /// This *replaces* the default, so a handler given a counter of its own
    /// no longer exports `rpc.server.call.duration` or the `a2a.server.*`
    /// instruments. To keep the default and also observe, use
    /// [`with_additional_metrics`](Self::with_additional_metrics).
    #[must_use]
    pub fn with_metrics(mut self, metrics: impl Metrics + 'static) -> Self {
        self.metrics = Arc::new(metrics);
        self
    }

    /// Also reports to `metrics`, keeping what the handler reports to now:
    /// the default (`OtelMetrics` instruments on the global meter provider,
    /// else `NoopMetrics`), or whatever
    /// [`with_metrics`](Self::with_metrics) or an earlier call set.
    ///
    /// Each callback goes to the existing metrics first, then to `metrics`.
    /// Use it to count something of your own beside the OpenTelemetry
    /// export; `with_metrics` is for replacing the export.
    #[must_use]
    pub fn with_additional_metrics(mut self, metrics: impl Metrics + 'static) -> Self {
        self.metrics = Arc::new(crate::metrics::Tee {
            first: self.metrics,
            second: metrics,
        });
        self
    }

    /// Decides what this handler does with a `traceparent` an as-yet
    /// unauthenticated peer sent it.
    ///
    /// The inbound trace is joined while the `CallContext` is built, which is
    /// before the interceptor chain runs — and the interceptor chain is where
    /// authentication happens. So on a public endpoint the peer choosing the
    /// `trace-id` and the sampling bit is, at that moment, anonymous. W3C
    /// Trace Context §7.2 names the consequences and §3.4 names the remedy;
    /// [`InboundTracePolicy`](crate::handler::InboundTracePolicy) quotes both.
    ///
    /// Defaults to [`InboundTracePolicy::Continue`](crate::handler::InboundTracePolicy::Continue),
    /// because A2A's premise is a mesh of agents delegating to one another and
    /// one trace id surviving every hop is what makes such a chain readable.
    /// A front gate opts in to
    /// [`Restart`](crate::handler::InboundTracePolicy::Restart) or
    /// [`Drop`](crate::handler::InboundTracePolicy::Drop).
    ///
    /// Per handler, so one process serving both a public front gate and an
    /// internal endpoint can hold a different policy on each.
    #[must_use]
    pub const fn with_inbound_trace_policy(
        mut self,
        policy: crate::handler::InboundTracePolicy,
    ) -> Self {
        self.inbound_trace_policy = policy;
        self
    }

    /// Which entries of a caller's W3C `baggage` header the call's
    /// OpenTelemetry context takes, and so the executor and the calls it
    /// makes: none by default (audit C-10). Baggage can carry user data
    /// across a trust boundary, so a receiving agent names the keys it
    /// accepts ([`BaggagePolicy::keys`](a2a_protocol_types::trace_context::baggage::BaggagePolicy::keys)).
    /// Read only under [`InboundTracePolicy::Continue`](crate::handler::InboundTracePolicy::Continue),
    /// within the W3C limits (64 members, 8192 bytes); never a metric label.
    #[must_use]
    pub fn with_baggage_propagation(
        mut self,
        policy: a2a_protocol_types::trace_context::baggage::BaggagePolicy,
    ) -> Self {
        self.baggage = policy;
        self
    }

    /// Which propagators inbound calls are read with, instead of
    /// `OTEL_PROPAGATORS` (read when the handler is built; default
    /// `tracecontext,baggage`). Without `tracecontext` a caller's
    /// `traceparent` is not continued (a `Continue` policy acts as
    /// `Restart`); without `baggage` no baggage is read.
    #[must_use]
    pub fn with_propagators(
        mut self,
        propagators: a2a_protocol_types::trace_context::baggage::Propagators,
    ) -> Self {
        self.propagators = Some(propagators);
        self
    }

    /// Whether the executor's span follows the OpenTelemetry `GenAI` agent
    /// conventions (default: yes).
    ///
    /// On, each run of the executor is an `invoke_agent {name}` span with
    /// `gen_ai.operation.name`, the agent's name, description and version
    /// from its card, and the A2A context as `gen_ai.conversation.id` — which
    /// is what observability backends key on: Langfuse shows the run as an
    /// agent and groups a context's runs into one session. Off, the span is
    /// `a2a.execute` with the task and context ids only, as in 0.14.
    ///
    /// Turn it off when an agent framework running inside the executor
    /// reports its own `invoke_agent` span, so the two do not nest. The
    /// conventions are `development` upstream and may change; see
    /// `book/src/deployment/observability.md`.
    #[must_use]
    pub const fn with_agent_span_conventions(mut self, on: bool) -> Self {
        self.span_settings.agent = on;
        self
    }

    /// Whether the executor's span records the request's message and the
    /// agent's replies and artifacts, as `gen_ai.input.messages` and
    /// `gen_ai.output.messages` (default: no).
    ///
    /// **This copies what users and agents say into your traces**, and from
    /// there to wherever they are exported — which is why the conventions
    /// make these attributes opt-in and why this is off unless you turn it
    /// on. Each attribute holds at most 64 KiB of text and data, cut with a
    /// marker beyond that; raw file bytes are never recorded, only their
    /// media type and length.
    #[must_use]
    pub const fn with_span_content_capture(mut self, on: bool) -> Self {
        self.span_settings.content = on;
        self
    }

    /// Serves `GetExtendedAgentCard` even when no authenticating interceptor
    /// is registered.
    ///
    /// Spec §13.3 requires the extended card endpoint to be authenticated, so
    /// by default a handler whose card declares
    /// `capabilities.extendedAgentCard: true` refuses to serve the card
    /// unless the interceptor chain contains at least one interceptor whose
    /// [`authenticates()`](crate::interceptor::ServerInterceptor::authenticates)
    /// returns `true`. Call this only when the extended card genuinely
    /// contains nothing sensitive (e.g. it is identical to the public card)
    /// or authentication is enforced upstream of this process (API gateway,
    /// service mesh, mTLS sidecar).
    #[must_use]
    pub const fn allow_unauthenticated_extended_card(mut self) -> Self {
        self.auth_waivers.extended_card = true;
        self
    }

    /// Builds a handler whose agent card requires authentication although no
    /// interceptor here authenticates, because something in front of this
    /// process does (an API gateway, a service mesh, an mTLS sidecar).
    ///
    /// By default [`build`](Self::build) refuses a card whose
    /// `securityRequirements` (or a skill's) ask for a credential when no
    /// registered interceptor
    /// [`authenticates`](crate::interceptor::ServerInterceptor::authenticates):
    /// every request would otherwise be served without the credential the
    /// card demands (spec §3.3.2, §7.4). Call this only when that credential
    /// is checked before a request reaches this handler. Since 2026-10-18.
    #[must_use]
    pub const fn authenticated_upstream(mut self) -> Self {
        self.auth_waivers.upstream = true;
        self
    }

    /// Sends callers the text of internal errors: what an executor, a store
    /// or an outbound call wrote, as written.
    ///
    /// By default a caller is told only that an internal error happened,
    /// with a reference to find its text in the log (feature `tracing`), in
    /// the error it is answered with and in the `Failed` status of a task
    /// whose executor returned one. That text is often not the caller's to
    /// read: a URL with its API key, a database's table and constraint
    /// names, an identity provider's response (audit SEC-07). Errors of any
    /// other code, such as `InvalidParams`, are sent as they are written.
    /// For development, or an agent whose callers are its operators.
    #[must_use]
    pub const fn expose_internal_errors(mut self) -> Self {
        self.interceptors.expose_internal_errors();
        self
    }

    /// Accepts message parts whose `mediaType` the agent card does not
    /// declare.
    ///
    /// By default, when the card declares input modes — `defaultInputModes`
    /// or any skill's `inputModes` — a `SendMessage` part carrying a
    /// `mediaType` outside them is refused with
    /// `ContentTypeNotSupportedError`, as spec §3.1.1 requires. Call this
    /// for an agent whose card under-declares what it accepts, until the
    /// card is corrected. Parts without a `mediaType` are never checked.
    #[must_use]
    pub const fn allow_undeclared_input_modes(mut self) -> Self {
        self.allow_undeclared_input_modes = true;
        self
    }

    /// Refuses a message carrying a file reference (a part whose content is
    /// a `url`) that points into a private, loopback, link-local or internal
    /// network, with `InvalidParams` naming the part. Default: refused
    /// (fail-closed per spec §14).
    ///
    /// Spec §14: "File references within A2A messages MUST be validated to
    /// prevent SSRF". This applies
    /// [`url_guard::check_public_url`](crate::url_guard::check_public_url)
    /// to every file reference on arrival, with no DNS lookup; an executor that
    /// fetches should also connect through
    /// [`url_guard::resolve_public_url`](crate::url_guard::resolve_public_url).
    /// Call [`allow_private_file_urls`](Self::allow_private_file_urls) to opt
    /// in to private/internal file URLs on a trusted private network.
    #[must_use]
    pub const fn refuse_private_file_urls(mut self) -> Self {
        self.refuse_private_file_urls = true;
        self
    }

    /// Opts in to accepting file references (`Part` URLs) pointing to private,
    /// loopback, link-local, or internal hosts.
    ///
    /// By default [`RequestHandlerBuilder`] refuses private file URLs
    /// (fail-closed per spec §14). Use this only when the agent runs on a
    /// trusted private network and is intended to read internal files.
    #[must_use]
    pub const fn allow_private_file_urls(mut self) -> Self {
        self.refuse_private_file_urls = false;
        self
    }
}
