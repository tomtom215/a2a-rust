// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What a call's span reads of the handler ([`crate::rpc_span::Served`]), and
//! the public constructor of a binding's span from a handler. They are here so
//! that the spans depend on what they read, not on the handler (ENG-07 step 6).

use std::collections::HashMap;
use std::sync::Arc;

use super::RequestHandler;
use crate::metrics::Metrics;
use crate::rpc_span::{BindingSpan, CustomBinding, Served};

impl Served for RequestHandler {
    #[cfg(feature = "tracing")]
    fn inbound_trace_policy(&self) -> crate::rpc_span::InboundTracePolicy {
        self.inbound_trace_policy
    }
    #[cfg(feature = "tracing")]
    fn agent_card(&self) -> Option<&a2a_protocol_types::agent_card::AgentCard> {
        self.agent_card.as_ref()
    }
    #[cfg(feature = "otel")]
    fn baggage(&self) -> &a2a_protocol_types::trace_context::baggage::BaggagePolicy {
        &self.baggage
    }
    fn metrics(&self) -> &Arc<dyn Metrics> {
        &self.metrics
    }
}

impl BindingSpan {
    /// Opens the span for one call of `method` — the A2A method as the gRPC
    /// service spells it (`"GetTask"`); one this crate does not know is
    /// recorded as `_OTHER`, so a peer's string never becomes a span name or
    /// a metric attribute.
    #[must_use]
    pub fn open(
        handler: &RequestHandler,
        binding: CustomBinding,
        method: &str,
        headers: Option<&HashMap<String, String>>,
    ) -> Self {
        Self::served(handler, binding, method, headers)
    }
}
