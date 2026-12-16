// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! [`RetryTransport`] wrapper and per-call attempt history.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use tokio::time::Instant;

use super::budget;
use super::classify::{
    carries_idempotency_key, is_idempotent_method, safe_to_retry_non_idempotent,
    warn_if_unhonoured_idempotency_key, warn_if_unhonoured_idempotency_key_typed,
};
use super::policy::{RetryPolicy, cap_backoff, retry_delay};
use crate::error::{ClientError, ClientResult};
use crate::streaming::EventStream;
use crate::transport::Transport;

// ── RetryTransport ───────────────────────────────────────────────────────────

/// A [`Transport`] wrapper that retries transient failures with exponential
/// backoff.
pub(crate) struct RetryTransport {
    inner: Box<dyn Transport>,
    policy: RetryPolicy,
    /// Whether this peer is known to honour an idempotency key.
    ///
    /// Set from the agent card when the client was built from one, or by the
    /// caller asserting it. Never assumed: an unkeyed peer is the default,
    /// because the cost of being wrong is a duplicated task.
    peer_honours_idempotency: bool,
    /// Which refusals let a non-idempotent call be sent again (R-012).
    refusal_trust: crate::RefusalTrust,
    /// The policy's budget with its balance.
    pub(super) ledger: Option<budget::Ledger>,
    /// The pool's budget for this client's origin, shared by every client of
    /// the pool (ADR 0050 decision 6); a retry needs both.
    shared: Option<std::sync::Arc<crate::origin::OriginState>>,
    /// One-shot warning latch when a keyed send hits `peer_honours_idempotency == false`.
    pub(super) warned_unhonoured_key: std::sync::atomic::AtomicBool,
}

impl RetryTransport {
    /// Creates a new retry transport wrapping the given inner transport.
    pub(crate) fn new(inner: Box<dyn Transport>, policy: RetryPolicy) -> Self {
        let ledger = policy.budget.map(budget::Ledger::new);
        Self {
            inner,
            policy,
            peer_honours_idempotency: false,
            refusal_trust: crate::RefusalTrust::PeerMarked,
            ledger,
            shared: None,
            warned_unhonoured_key: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Also pays for each retry from `origin`'s retry ledger, which every
    /// client of a pool shares.
    #[must_use]
    pub(crate) fn with_shared_budget(
        mut self,
        origin: std::sync::Arc<crate::origin::OriginState>,
    ) -> Self {
        self.shared = Some(origin);
        self
    }

    /// The pool's ledger, when there is one.
    fn shared_ledger(&self) -> Option<&budget::Ledger> {
        self.shared
            .as_deref()
            .and_then(crate::origin::OriginState::budget)
    }

    /// A call was made: it earns its fraction of a retry.
    fn call_made(&self) {
        if let Some(ledger) = &self.ledger {
            ledger.deposit();
        }
        if let Some(ledger) = self.shared_ledger() {
            ledger.deposit();
        }
    }

    /// How long to wait before the next attempt, or `None` when the call
    /// gives up with the error it has.
    ///
    /// It gives up, without waiting, when the server directed a delay longer
    /// than `max_backoff` (the error carries it, for the caller to act on: to
    /// retry sooner is to retry inside a penalty window; audit D-10), when
    /// the attempt would start after `max_elapsed`, and when the budget
    /// cannot pay for it. The budget is asked last, so that a retry that was
    /// not going to be made costs nothing.
    fn retry_in(
        &self,
        started: Instant,
        backoff: Duration,
        last_err: Option<&ClientError>,
    ) -> Option<Duration> {
        let policy = &self.policy;
        if last_err
            .and_then(ClientError::retry_after)
            .is_some_and(|after| after > policy.max_backoff)
        {
            trace_warn!("not retrying: the server asked for a delay longer than max_backoff");
            return None;
        }
        let delay = retry_delay(last_err, backoff, policy.max_backoff);
        if policy
            .max_elapsed
            .is_some_and(|max| started.elapsed().saturating_add(delay) > max)
        {
            trace_warn!("not retrying: the next attempt would start after max_elapsed");
            return None;
        }
        if self.ledger.as_ref().is_some_and(|l| !l.withdraw()) {
            trace_warn!("not retrying: the retry budget is spent");
            return None;
        }
        if self.shared_ledger().is_some_and(|l| !l.withdraw()) {
            // The client's own retry was paid for and is not made.
            if let Some(own) = &self.ledger {
                own.refund();
            }
            trace_warn!("not retrying: the pool's retry budget for this origin is spent");
            return None;
        }
        Some(delay)
    }

    /// Records that the peer advertises the idempotency extension.
    #[must_use]
    pub(crate) const fn with_peer_honouring_idempotency(mut self, honours: bool) -> Self {
        self.peer_honours_idempotency = honours;
        self
    }

    /// Which refusals let a non-idempotent call be sent again.
    pub(crate) const fn with_refusal_trust(mut self, trust: crate::RefusalTrust) -> Self {
        self.refusal_trust = trust;
        self
    }
}

impl Transport for RetryTransport {
    fn send_request<'a>(
        &'a self,
        method: &'a str,
        params: serde_json::Value,
        extra_headers: &'a HashMap<String, String>,
    ) -> Pin<Box<dyn Future<Output = ClientResult<serde_json::Value>> + Send + 'a>> {
        self.send_request_with_query(method, params, extra_headers, &[])
    }

    fn send_streaming_request<'a>(
        &'a self,
        method: &'a str,
        params: serde_json::Value,
        extra_headers: &'a HashMap<String, String>,
    ) -> Pin<Box<dyn Future<Output = ClientResult<EventStream>> + Send + 'a>> {
        self.send_streaming_request_with_query(method, params, extra_headers, &[])
    }

    fn supports_borrowed_params(&self) -> bool {
        self.inner.supports_borrowed_params()
    }

    fn supports_typed(&self) -> bool {
        self.inner.supports_typed()
    }

    fn send_typed_request_with_query<'a>(
        &'a self,
        request: &'a crate::transport::TypedRequest,
        extra_headers: &'a HashMap<String, String>,
        query: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = ClientResult<crate::transport::TypedResponse>> + Send + 'a>>
    {
        Box::pin(async move {
            warn_if_unhonoured_idempotency_key_typed(
                request,
                self.peer_honours_idempotency,
                &self.warned_unhonoured_key,
            );
            if self.policy.max_retries == 0 {
                self.call_made();
                return self
                    .inner
                    .send_typed_request_with_query(request, extra_headers, query)
                    .await;
            }
            self.run_typed_unary(request, extra_headers, query).await
        })
    }

    fn send_typed_streaming_request_with_query<'a>(
        &'a self,
        request: &'a crate::transport::TypedRequest,
        extra_headers: &'a HashMap<String, String>,
        query: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = ClientResult<EventStream>> + Send + 'a>> {
        Box::pin(async move {
            warn_if_unhonoured_idempotency_key_typed(
                request,
                self.peer_honours_idempotency,
                &self.warned_unhonoured_key,
            );
            if self.policy.max_retries == 0 {
                self.call_made();
                return self
                    .inner
                    .send_typed_streaming_request_with_query(request, extra_headers, query)
                    .await;
            }
            self.run_typed_streaming(request, extra_headers, query)
                .await
        })
    }

    fn send_borrowed_request_with_query<'a>(
        &'a self,
        method: &'a str,
        params: &'a serde_json::Value,
        extra_headers: &'a HashMap<String, String>,
        query: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = ClientResult<serde_json::Value>> + Send + 'a>> {
        Box::pin(async move {
            warn_if_unhonoured_idempotency_key(
                method,
                params,
                self.peer_honours_idempotency,
                &self.warned_unhonoured_key,
            );
            if self.policy.max_retries == 0 {
                self.call_made();
                return self
                    .inner
                    .send_borrowed_request_with_query(method, params, extra_headers, query)
                    .await;
            }
            self.run_borrowed_unary(method, params, extra_headers, query)
                .await
        })
    }

    fn send_borrowed_streaming_request_with_query<'a>(
        &'a self,
        method: &'a str,
        params: &'a serde_json::Value,
        extra_headers: &'a HashMap<String, String>,
        query: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = ClientResult<EventStream>> + Send + 'a>> {
        Box::pin(async move {
            warn_if_unhonoured_idempotency_key(
                method,
                params,
                self.peer_honours_idempotency,
                &self.warned_unhonoured_key,
            );
            if self.policy.max_retries == 0 {
                self.call_made();
                return self
                    .inner
                    .send_borrowed_streaming_request_with_query(
                        method,
                        params,
                        extra_headers,
                        query,
                    )
                    .await;
            }
            self.run_borrowed_streaming(method, params, extra_headers, query)
                .await
        })
    }

    // The retry loops live here, so the query reaches the wrapped transport
    // on every attempt (audit register R67); the trait's default would have
    // refused a query before the inner transport saw it.
    fn send_request_with_query<'a>(
        &'a self,
        method: &'a str,
        params: serde_json::Value,
        extra_headers: &'a HashMap<String, String>,
        query: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = ClientResult<serde_json::Value>> + Send + 'a>> {
        Box::pin(async move {
            warn_if_unhonoured_idempotency_key(
                method,
                &params,
                self.peer_honours_idempotency,
                &self.warned_unhonoured_key,
            );
            if self.policy.max_retries == 0 {
                self.call_made();
                return self
                    .inner
                    .send_request_with_query(method, params, extra_headers, query)
                    .await;
            }
            if self.inner.supports_borrowed_params() {
                return self
                    .run_borrowed_unary(method, &params, extra_headers, query)
                    .await;
            }
            self.run_owned_unary(method, params, extra_headers, query)
                .await
        })
    }

    fn send_streaming_request_with_query<'a>(
        &'a self,
        method: &'a str,
        params: serde_json::Value,
        extra_headers: &'a HashMap<String, String>,
        query: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = ClientResult<EventStream>> + Send + 'a>> {
        Box::pin(async move {
            warn_if_unhonoured_idempotency_key(
                method,
                &params,
                self.peer_honours_idempotency,
                &self.warned_unhonoured_key,
            );
            if self.policy.max_retries == 0 {
                self.call_made();
                return self
                    .inner
                    .send_streaming_request_with_query(method, params, extra_headers, query)
                    .await;
            }
            if self.inner.supports_borrowed_params() {
                return self
                    .run_borrowed_streaming(method, &params, extra_headers, query)
                    .await;
            }
            self.run_owned_streaming(method, params, extra_headers, query)
                .await
        })
    }

    fn open_live_stream<'a>(
        &'a self,
        opening: a2a_protocol_types::params::StreamRequest,
        extra_headers: &'a HashMap<String, String>,
        query: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = ClientResult<crate::streaming::LiveSession>> + Send + 'a>>
    {
        Box::pin(async move {
            self.call_made();
            self.inner
                .open_live_stream(opening, extra_headers, query)
                .await
        })
    }
}

impl RetryTransport {
    async fn run_typed_unary(
        &self,
        request: &crate::transport::TypedRequest,
        extra_headers: &HashMap<String, String>,
        query: &[(String, String)],
    ) -> ClientResult<crate::transport::TypedResponse> {
        let method = request.method_name();
        let mut backoff = self.policy.initial_backoff;
        let idempotent = is_idempotent_method(method)
            || (self.peer_honours_idempotency && request.has_valid_idempotency_key());
        let started = Instant::now();
        let mut history = History::new(method, self.refusal_trust);
        self.call_made();

        let mut attempt = 0u32;
        loop {
            match self
                .inner
                .send_typed_request_with_query(request, extra_headers, query)
                .await
            {
                Ok(result) => return Ok(result),
                Err(e)
                    if attempt < self.policy.max_retries
                        && e.is_retryable()
                        && (idempotent || safe_to_retry_non_idempotent(&e, self.refusal_trust)) =>
                {
                    let Some(delay) = self.retry_in(started, backoff, Some(&e)) else {
                        return Err(history.ended(e));
                    };
                    trace_warn!(method, attempt, error = %e, "transient error, will retry");
                    history.retrying_after(&e);
                    attempt += 1;
                    trace_info!(method, attempt, ?delay, "retrying after backoff");
                    tokio::time::sleep(delay).await;
                    backoff = cap_backoff(
                        backoff,
                        self.policy.backoff_multiplier,
                        self.policy.max_backoff,
                    );
                }
                Err(e) => return Err(history.ended(e)),
            }
        }
    }

    async fn run_typed_streaming(
        &self,
        request: &crate::transport::TypedRequest,
        extra_headers: &HashMap<String, String>,
        query: &[(String, String)],
    ) -> ClientResult<EventStream> {
        let method = request.method_name();
        let mut backoff = self.policy.initial_backoff;
        let idempotent = is_idempotent_method(method)
            || (self.peer_honours_idempotency && request.has_valid_idempotency_key());
        let started = Instant::now();
        let mut history = History::new(method, self.refusal_trust);
        self.call_made();

        let mut attempt = 0u32;
        loop {
            match self
                .inner
                .send_typed_streaming_request_with_query(request, extra_headers, query)
                .await
            {
                Ok(stream) => return Ok(stream),
                Err(e)
                    if attempt < self.policy.max_retries
                        && e.is_retryable()
                        && (idempotent || safe_to_retry_non_idempotent(&e, self.refusal_trust)) =>
                {
                    let Some(delay) = self.retry_in(started, backoff, Some(&e)) else {
                        return Err(history.ended(e));
                    };
                    trace_warn!(method, attempt, error = %e, "transient error, will retry");
                    history.retrying_after(&e);
                    attempt += 1;
                    trace_info!(
                        method,
                        attempt,
                        ?delay,
                        "retrying stream connect after backoff"
                    );
                    tokio::time::sleep(delay).await;
                    backoff = cap_backoff(
                        backoff,
                        self.policy.backoff_multiplier,
                        self.policy.max_backoff,
                    );
                }
                Err(e) => return Err(history.ended(e)),
            }
        }
    }

    async fn run_borrowed_unary(
        &self,
        method: &str,
        params: &serde_json::Value,
        extra_headers: &HashMap<String, String>,
        query: &[(String, String)],
    ) -> ClientResult<serde_json::Value> {
        let mut backoff = self.policy.initial_backoff;
        let idempotent = is_idempotent_method(method)
            || carries_idempotency_key(method, params, self.peer_honours_idempotency);
        let started = Instant::now();
        let mut history = History::new(method, self.refusal_trust);
        self.call_made();

        let mut attempt = 0u32;
        loop {
            match self
                .inner
                .send_borrowed_request_with_query(method, params, extra_headers, query)
                .await
            {
                Ok(result) => return Ok(result),
                Err(e)
                    if attempt < self.policy.max_retries
                        && e.is_retryable()
                        && (idempotent || safe_to_retry_non_idempotent(&e, self.refusal_trust)) =>
                {
                    let Some(delay) = self.retry_in(started, backoff, Some(&e)) else {
                        return Err(history.ended(e));
                    };
                    trace_warn!(method, attempt, error = %e, "transient error, will retry");
                    history.retrying_after(&e);
                    attempt += 1;
                    trace_info!(method, attempt, ?delay, "retrying after backoff");
                    tokio::time::sleep(delay).await;
                    backoff = cap_backoff(
                        backoff,
                        self.policy.backoff_multiplier,
                        self.policy.max_backoff,
                    );
                }
                Err(e) => return Err(history.ended(e)),
            }
        }
    }

    async fn run_owned_unary(
        &self,
        method: &str,
        params: serde_json::Value,
        extra_headers: &HashMap<String, String>,
        query: &[(String, String)],
    ) -> ClientResult<serde_json::Value> {
        let mut backoff = self.policy.initial_backoff;
        let idempotent = is_idempotent_method(method)
            || carries_idempotency_key(method, &params, self.peer_honours_idempotency);
        // Serialize once to shared immutable `Arc<Bytes>` before moving `params`
        // into attempt 0: attempt 0 pays zero `from_slice`, and only retries
        // reconstruct a `Value` from the pre-serialized buffer.
        let serialized = std::sync::Arc::new(hyper::body::Bytes::from(
            serde_json::to_vec(&params).map_err(ClientError::Serialization)?,
        ));
        let mut first_params = Some(params);
        let started = Instant::now();
        let mut history = History::new(method, self.refusal_trust);
        self.call_made();

        let mut attempt = 0u32;
        loop {
            let attempt_params = match first_params.take() {
                Some(p) => p,
                None => serde_json::from_slice(&serialized).map_err(ClientError::Serialization)?,
            };
            match self
                .inner
                .send_request_with_query(method, attempt_params, extra_headers, query)
                .await
            {
                Ok(result) => return Ok(result),
                Err(e)
                    if attempt < self.policy.max_retries
                        && e.is_retryable()
                        && (idempotent || safe_to_retry_non_idempotent(&e, self.refusal_trust)) =>
                {
                    let Some(delay) = self.retry_in(started, backoff, Some(&e)) else {
                        return Err(history.ended(e));
                    };
                    trace_warn!(method, attempt, error = %e, "transient error, will retry");
                    history.retrying_after(&e);
                    attempt += 1;
                    trace_info!(method, attempt, ?delay, "retrying after backoff");
                    tokio::time::sleep(delay).await;
                    backoff = cap_backoff(
                        backoff,
                        self.policy.backoff_multiplier,
                        self.policy.max_backoff,
                    );
                }
                Err(e) => return Err(history.ended(e)),
            }
        }
    }

    async fn run_borrowed_streaming(
        &self,
        method: &str,
        params: &serde_json::Value,
        extra_headers: &HashMap<String, String>,
        query: &[(String, String)],
    ) -> ClientResult<EventStream> {
        let mut backoff = self.policy.initial_backoff;
        let idempotent = is_idempotent_method(method)
            || carries_idempotency_key(method, params, self.peer_honours_idempotency);
        let started = Instant::now();
        let mut history = History::new(method, self.refusal_trust);
        self.call_made();

        let mut attempt = 0u32;
        loop {
            match self
                .inner
                .send_borrowed_streaming_request_with_query(method, params, extra_headers, query)
                .await
            {
                Ok(stream) => return Ok(stream),
                Err(e)
                    if attempt < self.policy.max_retries
                        && e.is_retryable()
                        && (idempotent || safe_to_retry_non_idempotent(&e, self.refusal_trust)) =>
                {
                    let Some(delay) = self.retry_in(started, backoff, Some(&e)) else {
                        return Err(history.ended(e));
                    };
                    trace_warn!(method, attempt, error = %e, "transient error, will retry");
                    history.retrying_after(&e);
                    attempt += 1;
                    trace_info!(
                        method,
                        attempt,
                        ?delay,
                        "retrying stream connect after backoff"
                    );
                    tokio::time::sleep(delay).await;
                    backoff = cap_backoff(
                        backoff,
                        self.policy.backoff_multiplier,
                        self.policy.max_backoff,
                    );
                }
                Err(e) => return Err(history.ended(e)),
            }
        }
    }

    async fn run_owned_streaming(
        &self,
        method: &str,
        params: serde_json::Value,
        extra_headers: &HashMap<String, String>,
        query: &[(String, String)],
    ) -> ClientResult<EventStream> {
        let mut backoff = self.policy.initial_backoff;
        let idempotent = is_idempotent_method(method)
            || carries_idempotency_key(method, &params, self.peer_honours_idempotency);
        let serialized = std::sync::Arc::new(hyper::body::Bytes::from(
            serde_json::to_vec(&params).map_err(ClientError::Serialization)?,
        ));
        let mut first_params = Some(params);
        let started = Instant::now();
        let mut history = History::new(method, self.refusal_trust);
        self.call_made();

        let mut attempt = 0u32;
        loop {
            let attempt_params = match first_params.take() {
                Some(p) => p,
                None => serde_json::from_slice(&serialized).map_err(ClientError::Serialization)?,
            };
            match self
                .inner
                .send_streaming_request_with_query(method, attempt_params, extra_headers, query)
                .await
            {
                Ok(stream) => return Ok(stream),
                Err(e)
                    if attempt < self.policy.max_retries
                        && e.is_retryable()
                        && (idempotent || safe_to_retry_non_idempotent(&e, self.refusal_trust)) =>
                {
                    let Some(delay) = self.retry_in(started, backoff, Some(&e)) else {
                        return Err(history.ended(e));
                    };
                    trace_warn!(method, attempt, error = %e, "transient error, will retry");
                    history.retrying_after(&e);
                    attempt += 1;
                    trace_info!(
                        method,
                        attempt,
                        ?delay,
                        "retrying stream connect after backoff"
                    );
                    tokio::time::sleep(delay).await;
                    backoff = cap_backoff(
                        backoff,
                        self.policy.backoff_multiplier,
                        self.policy.max_backoff,
                    );
                }
                Err(e) => return Err(history.ended(e)),
            }
        }
    }
}

/// The first attempt of a call whose outcome is unknown, kept for the error
/// the call ends in (R6, 2026-11-27 review). Only a call of a non-idempotent
/// method can be retried after such an attempt, and only because it carries
/// an idempotency key the agent honours; a later refusal, from a gateway or
/// a rate limit, refuses that later attempt alone, so the call's error says
/// so ([`ClientError::AfterAmbiguousAttempt`]). The errors of idempotent
/// methods are returned as they were.
pub(super) struct History {
    tracked: bool,
    trust: crate::RefusalTrust,
    earlier: Option<ClientError>,
}

impl History {
    pub(super) fn new(method: &str, trust: crate::RefusalTrust) -> Self {
        Self {
            tracked: !is_idempotent_method(method),
            trust,
            earlier: None,
        }
    }

    /// Notes an attempt that failed and is to be retried.
    pub(super) fn retrying_after(&mut self, e: &ClientError) {
        if self.tracked && self.earlier.is_none() && !safe_to_retry_non_idempotent(e, self.trust) {
            self.earlier = Some(crate::token_provider::flight::replicate(e));
        }
    }

    /// The call's error, given what its last attempt ended in.
    pub(super) fn ended(self, error: ClientError) -> ClientError {
        match self.earlier {
            Some(earlier) => ClientError::AfterAmbiguousAttempt {
                error: Box::new(error),
                earlier: Box::new(earlier),
            },
            None => error,
        }
    }
}
