// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The handler's policy for a peer's trace context. It lives with the
//! spans that apply it; the handler re-exports it and holds one.

/// What this deployment does with a `traceparent` an unauthenticated peer
/// sent it.
///
/// # The threat this exists for
///
/// The inbound trace is joined while the request's `CallContext` is built,
/// which runs *before* the interceptor chain — and the interceptor chain is
/// where authentication happens. So on a public endpoint the peer choosing
/// the `trace-id` and the sampling bit is, at that moment, anonymous.
///
/// [W3C Trace Context §7.2 "Denial of
/// Service"](https://www.w3.org/TR/trace-context/#denial-of-service) names
/// exactly this: *"When distributed tracing is enabled on a service with a
/// public API and naively continues any trace with the sampled flag set, a
/// malicious attacker could overwhelm an application with tracing overhead,
/// forge trace-id collisions that make monitoring data unusable, or run up
/// your tracing bill with your `SaaS` tracing vendor."* Its own suggested
/// remedy is *"different tracing behavior for authenticated and
/// unauthenticated requests"*.
///
/// [§3.4](https://www.w3.org/TR/trace-context/#mutating-the-traceparent-field)
/// names the mutation that implements it: *"Restart trace: All properties
/// (trace-id, parent-id, trace-flags) are regenerated. This mutation is used
/// in services that are defined as a front gate into secure networks and
/// eliminates a potential denial-of-service attack surface. Vendors SHOULD
/// clean up tracestate collection on traceparent restart."*
///
/// Set per handler with
/// [`RequestHandlerBuilder::with_inbound_trace_policy`](crate::builder::RequestHandlerBuilder::with_inbound_trace_policy),
/// so a process serving both a public front gate and an internal endpoint can
/// hold a different policy on each.
///
/// # Why [`Continue`](Self::Continue) is still the default
///
/// A2A's premise is a mesh of agents delegating to one another, and one trace
/// id surviving every hop is the only thing that makes such a chain readable.
/// Restarting by default would sever every chain to protect the deployments
/// that are front gates, which are the minority. A front gate opts in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum InboundTracePolicy {
    /// Join the peer's trace: same `trace-id`, a fresh span. The right answer
    /// inside a trusted mesh, and the historical behaviour.
    #[default]
    Continue,
    /// Restart the trace, per §3.4: mint a new `trace-id` and `parent-id`,
    /// reset `trace-flags`, and drop `tracestate` — the peer controls none of
    /// it. The request still carries a trace, so this hop and everything
    /// below it remain correlated; what is severed is the attacker's ability
    /// to choose the identifier or the sampling decision.
    Restart,
    /// Refuse to trace an untrusted request at all. Cheaper than
    /// [`Restart`](Self::Restart) — nothing is minted and nothing is
    /// recorded — and appropriate where the tracing bill, not the trace tree,
    /// is the thing being protected.
    Drop,
}
