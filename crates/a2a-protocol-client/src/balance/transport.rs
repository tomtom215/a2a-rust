// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! [`BalancedTransport`]: a [`Transport`] over a set of endpoints, with
//! hedging of idempotent unary calls (ADR 0050).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use tokio::time::Instant;

use super::members::{Member, Members, Set, next_pick};
use super::selection::choose_with_seed;
use super::{BalancePolicy, EndpointSource};
use crate::error::ClientResult;
use crate::origin::{CallGuard, transport as origin_calls};
use crate::retry::budget::Ledger;
use crate::streaming::EventStream;
use crate::transport::Transport;

pub use super::members::Factory;

/// Calls spread over the endpoints an [`EndpointSource`] gives.
pub struct BalancedTransport {
    members: Arc<Members>,
    /// The client's own endpoint, which names the set in errors.
    name: String,
    max_ejected_percent: u8,
    hedge: Option<(Duration, Ledger)>,
    peer_honours_idempotency: bool,
    supports_typed: bool,
    picks: AtomicU64,
    p2c_seed: AtomicU64,
    warned_unhonoured_key: AtomicBool,
}

impl BalancedTransport {
    pub fn new(
        name: String,
        source: Arc<dyn EndpointSource>,
        factory: Factory,
        policy: &BalancePolicy,
        peer_honours_idempotency: bool,
    ) -> Self {
        Self {
            members: Arc::new(Members::new(source, factory)),
            name,
            max_ejected_percent: policy.max_ejected_percent,
            hedge: policy.hedge.map(|h| (h.delay, Ledger::new(h.budget))),
            peer_honours_idempotency,
            supports_typed: true,
            picks: AtomicU64::new(0),
            p2c_seed: AtomicU64::new(0),
            warned_unhonoured_key: AtomicBool::new(false),
        }
    }

    /// Configures whether member transports accept the v1.0 typed fast path
    /// (`false` for A2A `0.x` wire translators).
    #[must_use]
    pub const fn with_supports_typed(mut self, supports_typed: bool) -> Self {
        self.supports_typed = supports_typed;
        self
    }

    /// Chooses an endpoint other than `exclude` and starts a call to it.
    fn pick(
        &self,
        set: &Set,
        exclude: Option<&Arc<Member>>,
    ) -> ClientResult<(Arc<Member>, CallGuard)> {
        let seed = self.p2c_seed.fetch_add(1, Ordering::Relaxed);
        let choice = choose_with_seed(
            set,
            exclude,
            self.max_ejected_percent,
            &self.name,
            Instant::now(),
            seed,
        )?;
        let guard = choice.member.state.enter(choice.ticket)?;
        choice
            .member
            .last_pick
            .store(next_pick(&self.picks), Ordering::Relaxed);
        Ok((choice.member, guard))
    }

    /// Whether a call of `method` with `params` may be sent twice.
    fn hedgeable(&self, method: &str, params: &serde_json::Value) -> bool {
        crate::retry::warn_if_unhonoured_idempotency_key(
            method,
            params,
            self.peer_honours_idempotency,
            &self.warned_unhonoured_key,
        );
        crate::retry::is_idempotent_method(method)
            || crate::retry::carries_idempotency_key(method, params, self.peer_honours_idempotency)
    }

    /// Whether a typed call may be sent twice.
    fn hedgeable_typed(&self, request: &crate::transport::TypedRequest) -> bool {
        crate::retry::warn_if_unhonoured_idempotency_key_typed(
            request,
            self.peer_honours_idempotency,
            &self.warned_unhonoured_key,
        );
        crate::retry::is_idempotent_method(request.method_name())
            || (self.peer_honours_idempotency && request.has_valid_idempotency_key())
    }

    #[cfg(test)]
    pub fn members(&self) -> &Members {
        &self.members
    }
}

impl std::fmt::Debug for BalancedTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BalancedTransport")
            .field("name", &crate::redact::without_userinfo(&self.name))
            .field("members", &self.members)
            .field("max_ejected_percent", &self.max_ejected_percent)
            .field("hedge_delay", &self.hedge.as_ref().map(|(d, _)| *d))
            .finish_non_exhaustive()
    }
}

impl Transport for BalancedTransport {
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
        true
    }

    fn supports_typed(&self) -> bool {
        self.supports_typed
    }

    fn send_typed_request_with_query<'a>(
        &'a self,
        request: &'a crate::transport::TypedRequest,
        extra_headers: &'a HashMap<String, String>,
        query: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = ClientResult<crate::transport::TypedResponse>> + Send + 'a>>
    {
        Box::pin(self.execute_typed(request, extra_headers, query))
    }

    fn send_typed_streaming_request_with_query<'a>(
        &'a self,
        request: &'a crate::transport::TypedRequest,
        extra_headers: &'a HashMap<String, String>,
        query: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = ClientResult<EventStream>> + Send + 'a>> {
        Box::pin(async move {
            let set = self.members.get().await?;
            let (member, guard) = self.pick(&set, None)?;
            origin_calls::stream(
                guard,
                member.transport.send_typed_streaming_request_with_query(
                    request,
                    extra_headers,
                    query,
                ),
            )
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
        Box::pin(self.execute_borrowed(method, params, extra_headers, query))
    }

    fn send_borrowed_streaming_request_with_query<'a>(
        &'a self,
        method: &'a str,
        params: &'a serde_json::Value,
        extra_headers: &'a HashMap<String, String>,
        query: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = ClientResult<EventStream>> + Send + 'a>> {
        Box::pin(async move {
            let set = self.members.get().await?;
            let (member, guard) = self.pick(&set, None)?;
            origin_calls::stream(
                guard,
                member.transport.send_borrowed_streaming_request_with_query(
                    method,
                    params,
                    extra_headers,
                    query,
                ),
            )
            .await
        })
    }

    fn send_request_with_query<'a>(
        &'a self,
        method: &'a str,
        params: serde_json::Value,
        extra_headers: &'a HashMap<String, String>,
        query: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = ClientResult<serde_json::Value>> + Send + 'a>> {
        Box::pin(async move {
            let set = self.members.get().await?;
            let hedge = self
                .hedge
                .as_ref()
                .filter(|_| self.hedgeable(method, &params));
            let Some((delay, ledger)) = hedge else {
                let (first_member, guard) = self.pick(&set, None)?;
                return origin_calls::unary(
                    guard,
                    first_member.transport.send_request_with_query(
                        method,
                        params,
                        extra_headers,
                        query,
                    ),
                )
                .await;
            };
            self.execute_hedged(&set, method, &params, extra_headers, query, *delay, ledger)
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
            let set = self.members.get().await?;
            let (member, guard) = self.pick(&set, None)?;
            origin_calls::stream(
                guard,
                member.transport.send_streaming_request_with_query(
                    method,
                    params,
                    extra_headers,
                    query,
                ),
            )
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
            let set = self.members.get().await?;
            let (member, guard) = self.pick(&set, None)?;
            origin_calls::live_stream(
                guard,
                member
                    .transport
                    .open_live_stream(opening, extra_headers, query),
            )
            .await
        })
    }
}

impl BalancedTransport {
    async fn execute_typed(
        &self,
        request: &crate::transport::TypedRequest,
        extra_headers: &HashMap<String, String>,
        query: &[(String, String)],
    ) -> ClientResult<crate::transport::TypedResponse> {
        let set = self.members.get().await?;
        let hedge = self
            .hedge
            .as_ref()
            .filter(|_| self.hedgeable_typed(request));
        if let Some((delay, ledger)) = hedge {
            return self
                .execute_hedged_typed(&set, request, extra_headers, query, *delay, ledger)
                .await;
        }
        let (first_member, guard) = self.pick(&set, None)?;
        origin_calls::unary(
            guard,
            first_member
                .transport
                .send_typed_request_with_query(request, extra_headers, query),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_hedged_typed(
        &self,
        set: &Set,
        request: &crate::transport::TypedRequest,
        extra_headers: &HashMap<String, String>,
        query: &[(String, String)],
        delay: Duration,
        ledger: &Ledger,
    ) -> ClientResult<crate::transport::TypedResponse> {
        let (first_member, guard) = self.pick(set, None)?;
        let first = origin_calls::unary(
            guard,
            first_member
                .transport
                .send_typed_request_with_query(request, extra_headers, query),
        );
        ledger.deposit();
        tokio::pin!(first);
        tokio::select! {
            result = &mut first => return result,
            () = tokio::time::sleep(delay) => {}
        }
        if !ledger.withdraw() {
            return first.await;
        }
        let Ok((second_member, guard)) = self.pick(set, Some(&first_member)) else {
            ledger.refund();
            return first.await;
        };
        let _method = request.method_name();
        trace_debug!(
            method = _method,
            "no answer within the hedge delay; sent a second copy"
        );
        let second = origin_calls::unary(
            guard,
            second_member
                .transport
                .send_typed_request_with_query(request, extra_headers, query),
        );
        tokio::pin!(second);
        tokio::select! {
            result = &mut first => match result {
                Ok(value) => Ok(value),
                Err(e) => second.await.map_err(|_| e),
            },
            result = &mut second => match result {
                Ok(value) => Ok(value),
                Err(_) => first.await,
            },
        }
    }

    async fn execute_borrowed(
        &self,
        method: &str,
        params: &serde_json::Value,
        extra_headers: &HashMap<String, String>,
        query: &[(String, String)],
    ) -> ClientResult<serde_json::Value> {
        let set = self.members.get().await?;
        let hedge = self
            .hedge
            .as_ref()
            .filter(|_| self.hedgeable(method, params));
        if let Some((delay, ledger)) = hedge {
            return self
                .execute_hedged(&set, method, params, extra_headers, query, *delay, ledger)
                .await;
        }
        let (first_member, guard) = self.pick(&set, None)?;
        origin_calls::unary(
            guard,
            first_member.transport.send_borrowed_request_with_query(
                method,
                params,
                extra_headers,
                query,
            ),
        )
        .await
    }

    /// Runs a hedgeable unary call borrowing `params`: bundled transports pay
    /// zero `serde_json::Value` clones whether or not the hedge timer fires,
    /// and a second copy is only ever dispatched after `delay` elapses.
    #[allow(clippy::too_many_arguments)]
    async fn execute_hedged(
        &self,
        set: &Set,
        method: &str,
        params: &serde_json::Value,
        extra_headers: &HashMap<String, String>,
        query: &[(String, String)],
        delay: Duration,
        ledger: &Ledger,
    ) -> ClientResult<serde_json::Value> {
        let (first_member, guard) = self.pick(set, None)?;
        let first = origin_calls::unary(
            guard,
            first_member.transport.send_borrowed_request_with_query(
                method,
                params,
                extra_headers,
                query,
            ),
        );
        ledger.deposit();
        tokio::pin!(first);
        tokio::select! {
            result = &mut first => return result,
            () = tokio::time::sleep(delay) => {}
        }
        if !ledger.withdraw() {
            return first.await;
        }
        let Ok((second_member, guard)) = self.pick(set, Some(&first_member)) else {
            ledger.refund();
            return first.await;
        };
        trace_debug!(
            method,
            "no answer within the hedge delay; sent a second copy"
        );
        let second = origin_calls::unary(
            guard,
            second_member.transport.send_borrowed_request_with_query(
                method,
                params,
                extra_headers,
                query,
            ),
        );
        tokio::pin!(second);
        // The first answer that is not an error wins and the other call
        // is dropped; when both fail, the first call's error is returned.
        tokio::select! {
            result = &mut first => match result {
                Ok(value) => Ok(value),
                Err(e) => second.await.map_err(|_| e),
            },
            result = &mut second => match result {
                Ok(value) => Ok(value),
                Err(_) => first.await,
            },
        }
    }
}
