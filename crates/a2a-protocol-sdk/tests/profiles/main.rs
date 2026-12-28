// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Cross-crate deployment-profile enforcement tests (`DurableProduction`,
//! `Production`, and `RegulatedData`) exercising server, swarm, audit, and
//! encryption stores together.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    dead_code,
    unused_imports
)]

pub(crate) use a2a_protocol_server::profile::Profile;
pub(crate) use a2a_protocol_server::store::{
    InMemoryHaltStore, InMemoryLeaseStore, InMemoryTaskStore,
};
pub(crate) use a2a_protocol_server::{
    BearerTokenAuthInterceptor, RequestHandlerBuilder, agent_executor,
};

pub(crate) struct Idle;
agent_executor!(Idle, |_ctx, _q| async { Ok(()) });

pub(crate) struct DeclaredClaims {
    inner: a2a_protocol_server::store::InMemoryTurnClaims,
    durability: a2a_protocol_server::store::Durability,
    serves: bool,
}

impl DeclaredClaims {
    pub(crate) fn new(durability: a2a_protocol_server::store::Durability, serves: bool) -> Self {
        Self {
            inner: a2a_protocol_server::store::InMemoryTurnClaims::new(),
            durability,
            serves,
        }
    }
}

type ClaimsFut<'a, T> = std::pin::Pin<
    Box<dyn std::future::Future<Output = a2a_protocol_types::error::A2aResult<T>> + Send + 'a>,
>;

impl a2a_protocol_server::store::TurnClaimStore for DeclaredClaims {
    fn claim<'a>(
        &'a self,
        scope: &'a str,
        task_id: &'a str,
        owner: &'a str,
        token: &'a str,
        ttl: std::time::Duration,
    ) -> ClaimsFut<'a, bool> {
        self.inner.claim(scope, task_id, owner, token, ttl)
    }
    fn release<'a>(&'a self, token: &'a str) -> ClaimsFut<'a, ()> {
        self.inner.release(token)
    }
    fn renew<'a>(
        &'a self,
        owner: &'a str,
        tokens: &'a [String],
        ttl: std::time::Duration,
    ) -> ClaimsFut<'a, Vec<a2a_protocol_server::store::HeldClaim>> {
        self.inner.renew(owner, tokens, ttl)
    }
    fn request_cancel<'a>(&'a self, scope: &'a str, task_id: &'a str) -> ClaimsFut<'a, bool> {
        self.inner.request_cancel(scope, task_id)
    }
    fn sweep(&self, older_than: std::time::Duration) -> ClaimsFut<'_, u64> {
        self.inner.sweep(older_than)
    }
    fn durability(&self) -> a2a_protocol_server::store::Durability {
        self.durability
    }
    fn serves_the_reaper(&self) -> bool {
        self.serves
    }
}

pub(crate) fn durable() -> RequestHandlerBuilder {
    RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_profile(Profile::DurableProduction)
}

pub(crate) fn authenticated() -> BearerTokenAuthInterceptor {
    BearerTokenAuthInterceptor::with_labelled_tokens([("t", "alice")])
}

pub(crate) fn refusal(b: RequestHandlerBuilder) -> String {
    match b.build() {
        Err(a2a_protocol_server::error::ServerError::Config(m)) => m,
        other => panic!("expected a refusal, got {:?}", other.map(|_| ())),
    }
}

#[cfg(feature = "sqlite")]
mod durable_sqlite;
mod regulated;
#[cfg(feature = "sqlite")]
mod shared;
