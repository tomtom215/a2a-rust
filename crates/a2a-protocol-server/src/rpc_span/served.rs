// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What this module reads of the handler serving a call, declared here so
//! that it names nothing of the handler's (ENG-07 step 6).

use std::sync::Arc;

use crate::metrics::Metrics;

#[cfg(feature = "tracing")]
use super::InboundTracePolicy;

/// What a call's span and metrics read of the handler serving it. The handler
/// implements it, so this module names nothing of the handler's.
pub trait Served {
    /// What the handler does with a peer's trace context.
    #[cfg(feature = "tracing")]
    fn inbound_trace_policy(&self) -> InboundTracePolicy;
    /// The card the handler serves, whose agent a span names.
    #[cfg(feature = "tracing")]
    fn agent_card(&self) -> Option<&a2a_protocol_types::agent_card::AgentCard>;
    /// Which inbound baggage entries a span's parent context keeps.
    #[cfg(feature = "otel")]
    fn baggage(&self) -> &a2a_protocol_types::trace_context::baggage::BaggagePolicy;
    /// Where a call's measurements go.
    fn metrics(&self) -> &Arc<dyn Metrics>;
}
