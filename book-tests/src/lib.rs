// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Compiles the book's Rust code blocks as workspace doctests.
//!
//! Including every book page as doc attributes delegates dependency resolution
//! to Cargo so every ```rust example in `README.md` and `book/src/` compiles
//! alongside `cargo test --workspace`.

#![allow(rustdoc::broken_intra_doc_links)]
#![allow(rustdoc::bare_urls)]
#![allow(rustdoc::invalid_html_tags)]
#![allow(rustdoc::invalid_rust_codeblocks)]
#![allow(clippy::doc_lazy_continuation)]

use a2a_audit as _;
use a2a_protocol_discovery as _;
use a2a_protocol_sdk as _;
use a2a_skills as _;
use a2a_swarm as _;
use a2a_tool_loop as _;

#[doc = include_str!("../../README.md")]
pub mod page_readme {}

#[doc = include_str!("../../book/src/introduction.md")]
pub mod page_introduction {}

#[doc = include_str!("../../book/src/getting-started/first-agent.md")]
#[doc = include_str!("../../book/src/getting-started/installation.md")]
#[doc = include_str!("../../book/src/getting-started/project-structure.md")]
#[doc = include_str!("../../book/src/getting-started/quick-start.md")]
pub mod pages_getting_started {}

#[doc = include_str!("../../book/src/bindings/slimrpc.md")]
#[doc = include_str!("../../book/src/bindings/websocket.md")]
pub mod pages_bindings {}

#[doc = include_str!("../../book/src/concepts/protocol-overview.md")]
#[doc = include_str!("../../book/src/concepts/tasks-and-messages.md")]
#[doc = include_str!("../../book/src/concepts/transport-layers.md")]
#[doc = include_str!("../../book/src/concepts/transport-layers/jsonrpc.md")]
#[doc = include_str!("../../book/src/concepts/transport-layers/rest.md")]
#[doc = include_str!("../../book/src/concepts/transport-layers/websocket.md")]
#[doc = include_str!("../../book/src/concepts/transport-layers/grpc.md")]
pub mod pages_concepts_transport_layers {}

#[doc = include_str!("../../book/src/concepts/agent-cards.md")]
#[doc = include_str!("../../book/src/concepts/agent-cards/fields.md")]
#[doc = include_str!("../../book/src/concepts/agent-cards/extended.md")]
#[doc = include_str!("../../book/src/concepts/agent-cards/serving.md")]
#[doc = include_str!("../../book/src/concepts/agent-cards/caching.md")]
#[doc = include_str!("../../book/src/concepts/agent-cards/security.md")]
#[doc = include_str!("../../book/src/concepts/agent-cards/local-discovery.md")]
pub mod pages_concepts_agent_cards {}

#[doc = include_str!("../../book/src/concepts/streaming.md")]
#[doc = include_str!("../../book/src/concepts/streaming/events.md")]
#[doc = include_str!("../../book/src/concepts/streaming/server.md")]
#[doc = include_str!("../../book/src/concepts/streaming/client.md")]
#[doc = include_str!("../../book/src/concepts/streaming/resubscribe.md")]
pub mod pages_concepts_streaming {}

#[doc = include_str!("../../book/src/building-agents/executor.md")]
#[doc = include_str!("../../book/src/building-agents/executor/context-and-events.md")]
#[doc = include_str!("../../book/src/building-agents/executor/patterns.md")]
pub mod pages_building_agents_executor {}

#[doc = include_str!("../../book/src/building-agents/tool-loop.md")]
#[doc = include_str!("../../book/src/building-agents/tool-loop/tools.md")]
#[doc = include_str!("../../book/src/building-agents/tool-loop/models.md")]
#[doc = include_str!("../../book/src/building-agents/tool-loop/running.md")]
#[doc = include_str!("../../book/src/building-agents/tool-loop/skills.md")]
#[doc = include_str!("../../book/src/building-agents/steering.md")]
pub mod pages_building_agents_tool_loop {}

#[doc = include_str!("../../book/src/building-agents/handler.md")]
#[doc = include_str!("../../book/src/building-agents/handler/configuration.md")]
pub mod pages_building_agents_handler {}

#[doc = include_str!("../../book/src/building-agents/dispatchers.md")]
#[doc = include_str!("../../book/src/building-agents/dispatchers/http.md")]
#[doc = include_str!("../../book/src/building-agents/dispatchers/serving.md")]
#[doc = include_str!("../../book/src/building-agents/dispatchers/websocket.md")]
#[doc = include_str!("../../book/src/building-agents/dispatchers/grpc.md")]
#[doc = include_str!("../../book/src/building-agents/dispatchers/admin.md")]
pub mod pages_building_agents_dispatchers {}

#[doc = include_str!("../../book/src/building-agents/push-notifications.md")]
#[doc = include_str!("../../book/src/building-agents/push-notifications/setup.md")]
#[doc = include_str!("../../book/src/building-agents/push-notifications/delivery.md")]
#[doc = include_str!("../../book/src/building-agents/push-notifications/receiving.md")]
pub mod pages_building_agents_push_notifications {}

#[doc = include_str!("../../book/src/building-agents/interceptors.md")]
#[doc = include_str!("../../book/src/building-agents/interceptors/patterns.md")]
pub mod pages_building_agents_interceptors {}

#[doc = include_str!("../../book/src/building-agents/authentication.md")]
#[doc = include_str!("../../book/src/building-agents/authentication/server.md")]
#[doc = include_str!("../../book/src/building-agents/authentication/authorization.md")]
#[doc = include_str!("../../book/src/building-agents/authentication/client.md")]
pub mod pages_building_agents_authentication {}

#[doc = include_str!("../../book/src/building-agents/stores.md")]
#[doc = include_str!("../../book/src/building-agents/stores/backends.md")]
#[doc = include_str!("../../book/src/building-agents/stores/multi-tenant.md")]
#[doc = include_str!("../../book/src/building-agents/stores/custom.md")]
pub mod pages_building_agents_stores {}

#[doc = include_str!("../../book/src/client/builder.md")]
#[doc = include_str!("../../book/src/client/builder/options.md")]
#[doc = include_str!("../../book/src/client/builder/interceptors.md")]
#[doc = include_str!("../../book/src/client/builder/reference.md")]
#[doc = include_str!("../../book/src/client/builder/grpc.md")]
#[doc = include_str!("../../book/src/client/builder/reuse.md")]
#[doc = include_str!("../../book/src/client/builder/pool.md")]
pub mod pages_client_builder {}

#[doc = include_str!("../../book/src/client/sending-messages.md")]
#[doc = include_str!("../../book/src/client/idempotency.md")]
#[doc = include_str!("../../book/src/client/failure-classes.md")]
#[doc = include_str!("../../book/src/client/delegation.md")]
#[doc = include_str!("../../book/src/client/streaming.md")]
#[doc = include_str!("../../book/src/client/load-balancers.md")]
#[doc = include_str!("../../book/src/client/task-management.md")]
#[doc = include_str!("../../book/src/client/error-handling.md")]
pub mod pages_client {}

#[doc = include_str!("../../book/src/examples/overview.md")]
#[doc = include_str!("../../book/src/examples/hello-agent.md")]
#[doc = include_str!("../../book/src/examples/deploy-agent.md")]
#[doc = include_str!("../../book/src/examples/incident-response.md")]
#[doc = include_str!("../../book/src/examples/incident-response/hardening.md")]
#[doc = include_str!("../../book/src/examples/echo-agent.md")]
#[doc = include_str!("../../book/src/examples/agent-team.md")]
#[doc = include_str!("../../book/src/examples/resilient-agent.md")]
#[doc = include_str!("../../book/src/examples/resilient-agent/acts.md")]
#[doc = include_str!("../../book/src/examples/genai-agent.md")]
#[doc = include_str!("../../book/src/examples/rig-agent.md")]
#[doc = include_str!("../../book/src/examples/tool-loop-agent.md")]
#[doc = include_str!("../../book/src/examples/live-model.md")]
#[doc = include_str!("../../book/src/examples/mcp-agent.md")]
#[doc = include_str!("../../book/src/examples/mcp-bridge.md")]
#[doc = include_str!("../../book/src/examples/langfuse-agent.md")]
#[doc = include_str!("../../book/src/examples/multi-lang-team.md")]
#[doc = include_str!("../../book/src/examples/swarm.md")]
#[doc = include_str!("../../book/src/examples/harness.md")]
pub mod pages_examples {}

#[doc = include_str!("../../book/src/deployment/testing.md")]
#[doc = include_str!("../../book/src/deployment/testing/conformance.md")]
#[doc = include_str!("../../book/src/deployment/testing/unit-and-integration.md")]
#[doc = include_str!("../../book/src/deployment/testing/wire-and-fuzz.md")]
pub mod pages_deployment_testing {}

#[doc = include_str!("../../book/src/deployment/production.md")]
#[doc = include_str!("../../book/src/deployment/production/limits.md")]
#[doc = include_str!("../../book/src/deployment/production/graceful-shutdown.md")]
#[doc = include_str!("../../book/src/deployment/production/browsers-and-webhooks.md")]
#[doc = include_str!("../../book/src/deployment/production/proxies-and-tls.md")]
#[doc = include_str!("../../book/src/deployment/production/performance.md")]
#[doc = include_str!("../../book/src/deployment/health-checks.md")]
#[doc = include_str!("../../book/src/deployment/containers.md")]
pub mod pages_deployment_production {}

#[doc = include_str!("../../book/src/deployment/security.md")]
#[doc = include_str!("../../book/src/deployment/security-testing.md")]
#[doc = include_str!("../../book/src/deployment/multi-tenancy.md")]
#[doc = include_str!("../../book/src/deployment/operations.md")]
#[doc = include_str!("../../book/src/deployment/troubleshooting.md")]
pub mod pages_deployment_ops {}

#[doc = include_str!("../../book/src/deployment/observability.md")]
#[doc = include_str!("../../book/src/deployment/observability/quick-start.md")]
#[doc = include_str!("../../book/src/deployment/observability/telemetry.md")]
#[doc = include_str!("../../book/src/deployment/observability/metrics.md")]
#[doc = include_str!("../../book/src/deployment/observability/spans.md")]
#[doc = include_str!("../../book/src/deployment/observability/dashboards.md")]
#[doc = include_str!("../../book/src/deployment/observability/alerts.md")]
pub mod pages_deployment_observability {}

#[doc = include_str!("../../book/src/deployment/horizontal-scaling.md")]
#[doc = include_str!("../../book/src/deployment/horizontal-scaling/shared-stores.md")]
#[doc = include_str!("../../book/src/deployment/horizontal-scaling/rate-limiting.md")]
#[doc = include_str!("../../book/src/deployment/horizontal-scaling/streaming.md")]
#[doc = include_str!("../../book/src/deployment/horizontal-scaling/turn-claims.md")]
#[doc = include_str!("../../book/src/deployment/horizontal-scaling/sustained-load.md")]
pub mod pages_deployment_horizontal_scaling {}

#[doc = include_str!("../../book/src/compliance/overview.md")]
#[doc = include_str!("../../book/src/compliance/ai-act-classification.md")]
#[doc = include_str!("../../book/src/compliance/gdpr.md")]
#[doc = include_str!("../../book/src/compliance/cyber-resilience-act.md")]
#[doc = include_str!("../../book/src/compliance/audit.md")]
#[doc = include_str!("../../book/src/compliance/oversight.md")]
#[doc = include_str!("../../book/src/compliance/provenance.md")]
pub mod pages_compliance {}

/// The pages under `book/src/reference/`.
pub mod reference_pages;
