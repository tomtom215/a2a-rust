// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Leases granted before leases were kept under the task's partition
//! (2026-11-26) are keyed by the tenant alone. On a handler that isolates
//! callers no request asks for them by that key and nothing in them says
//! which caller's partition their task is in, so they are not migrated by
//! guesswork: readiness refuses traffic while the store holds any, until an
//! operator drains them (ADR 0020's amendment of 2026-11-27).

use std::future::Future;
use std::pin::Pin;

use a2a_protocol_types::error::{A2aError, A2aResult};

use crate::auth::BearerTokenAuthInterceptor;
use crate::builder::RequestHandlerBuilder;
use crate::store::claim::InMemoryTurnClaims;
use crate::store::{InMemoryLeaseStore, LeaseStore};
use crate::{EventEmitter, RequestHandler, agent_executor};

struct Idle;
agent_executor!(Idle, |ctx, queue| async {
    EventEmitter::new(ctx, queue)
        .status(a2a_protocol_types::task::TaskState::InputRequired)
        .await
});

/// What `pre_partition_leases` answers.
#[derive(Clone, Copy)]
enum Answer {
    Count(u64),
    Unknown,
    Fails,
}

/// The in-memory lease store, answering `pre_partition_leases` as told.
struct Reports(InMemoryLeaseStore, Answer);

/// A lease store whose count of pre-partition rows a test sets: a 0.16.0
/// replica that still runs granting one after the new replica was ready.
struct Counted(
    InMemoryLeaseStore,
    std::sync::Arc<std::sync::atomic::AtomicU64>,
);

impl LeaseStore for Counted {
    fn grant<'a>(&'a self, t: &'a str, k: &'a str, ttl: i64, d: i64) -> Fut<'a, ()> {
        self.0.grant(t, k, ttl, d)
    }
    fn renew<'a>(&'a self, t: &'a str, k: &'a str, now: i64) -> Fut<'a, bool> {
        self.0.renew(t, k, now)
    }
    fn deadline<'a>(&'a self, t: &'a str, k: &'a str) -> Fut<'a, Option<i64>> {
        self.0.deadline(t, k)
    }
    fn release<'a>(&'a self, t: &'a str, k: &'a str) -> Fut<'a, ()> {
        self.0.release(t, k)
    }
    fn pre_partition_leases(&self) -> Fut<'_, Option<u64>> {
        let n = self.1.load(std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move { Ok(Some(n)) })
    }
}

type Fut<'a, T> = Pin<Box<dyn Future<Output = A2aResult<T>> + Send + 'a>>;

impl LeaseStore for Reports {
    fn grant<'a>(&'a self, t: &'a str, k: &'a str, ttl: i64, d: i64) -> Fut<'a, ()> {
        self.0.grant(t, k, ttl, d)
    }
    fn renew<'a>(&'a self, t: &'a str, k: &'a str, now: i64) -> Fut<'a, bool> {
        self.0.renew(t, k, now)
    }
    fn deadline<'a>(&'a self, t: &'a str, k: &'a str) -> Fut<'a, Option<i64>> {
        self.0.deadline(t, k)
    }
    fn release<'a>(&'a self, t: &'a str, k: &'a str) -> Fut<'a, ()> {
        self.0.release(t, k)
    }
    fn pre_partition_leases(&self) -> Fut<'_, Option<u64>> {
        let answer = self.1;
        Box::pin(async move {
            match answer {
                Answer::Count(n) => Ok(Some(n)),
                Answer::Unknown => Ok(None),
                Answer::Fails => Err(A2aError::internal("store down")),
            }
        })
    }
}

fn handler(answer: Answer, isolated: bool) -> RequestHandler {
    let builder = RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_turn_claims(InMemoryTurnClaims::new())
        .with_lease_store(Reports(InMemoryLeaseStore::new(), answer));
    let builder = if isolated {
        builder
            .with_interceptor(BearerTokenAuthInterceptor::with_labelled_tokens([(
                "t-alice", "alice",
            )]))
            .isolate_tasks_by_caller()
    } else {
        builder.share_tasks_across_callers()
    };
    builder.build().expect("handler")
}

/// Isolating callers: not ready while the store holds leases from before
/// the change; ready with none; ready, and said once, when the store cannot
/// tell; not ready when it cannot be read.
#[tokio::test]
async fn an_isolating_handler_is_not_ready_while_pre_partition_leases_remain() {
    assert_eq!(
        handler(Answer::Count(2), true).readiness().await,
        Err("pre_partition_leases")
    );
    assert_eq!(handler(Answer::Count(0), true).readiness().await, Ok(()));
    assert_eq!(handler(Answer::Unknown, true).readiness().await, Ok(()));
    assert_eq!(
        handler(Answer::Fails, true).readiness().await,
        Err("lease_store")
    );
}

/// Sharing tasks across callers, a lease's key did not change: such leases
/// are leases like any other.
#[tokio::test]
async fn a_sharing_handler_keys_them_as_it_always_did() {
    assert_eq!(handler(Answer::Count(2), false).readiness().await, Ok(()));
}

/// A handler built outside a runtime cannot start its reaper at `build`
/// (which starts it when a runtime is running, audit NEW-h-s0-5); before
/// this it waited for the first request. The readiness probe, the first
/// thing a load balancer sends a new replica, now starts it.
#[test]
fn the_readiness_probe_starts_a_reaper_build_could_not() {
    let h = handler(Answer::Count(0), true);
    let claims = h.turn_claims.as_ref().expect("claims");
    assert!(!claims.reaper_started(), "built outside a runtime");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        h.readiness().await.unwrap();
    });
    assert!(claims.reaper_started());
}

/// Every probe reads the store again: a replica that was ready turns unready
/// when a 0.16.0 replica grants a pre-partition lease, and ready again once
/// it is drained (R5, ADR 0020 amendment of 2026-11-28).
#[tokio::test]
async fn a_ready_replica_turns_unready_when_a_pre_partition_lease_appears() {
    let rows = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let h = RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_turn_claims(InMemoryTurnClaims::new())
        .with_lease_store(Counted(
            InMemoryLeaseStore::new(),
            std::sync::Arc::clone(&rows),
        ))
        .with_interceptor(BearerTokenAuthInterceptor::with_labelled_tokens([(
            "t-alice", "alice",
        )]))
        .isolate_tasks_by_caller()
        .build()
        .expect("handler");
    assert_eq!(h.readiness().await, Ok(()));
    rows.store(1, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(h.readiness().await, Err("pre_partition_leases"));
    rows.store(0, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(h.readiness().await, Ok(()));
}

/// A leased send as alice, on `h`.
async fn leased_send(h: &RequestHandler) -> Result<(), crate::error::ServerError> {
    let mut message = a2a_protocol_types::message::Message::new(
        a2a_protocol_types::message::MessageId::new(uuid::Uuid::new_v4().to_string()),
        a2a_protocol_types::message::MessageRole::User,
        vec![a2a_protocol_types::message::Part::text("work")],
    );
    a2a_protocol_extensions::lease::Lease::new(super::MIN_LEASE_TTL * 30).attach(&mut message);
    let headers = std::collections::HashMap::from([(
        "authorization".to_owned(),
        "Bearer t-alice".to_owned(),
    )]);
    h.on_send_message(
        a2a_protocol_types::params::MessageSendParams::new(message),
        false,
        Some(&headers),
    )
    .await
    .map(|_| ())
}

/// X2-27, 2026-11-29 review: the drain check fails closed under a strict
/// profile. A count that fails, or a store that cannot say, refuses a leased
/// send before any work, marked as not accepted; without a strict profile it
/// is served, as documented. Until then both were served under every profile.
#[tokio::test]
async fn a_strict_handler_refuses_a_grant_it_cannot_check_against_the_drain() {
    for answer in [Answer::Fails, Answer::Unknown] {
        let mut strict = handler(answer, true);
        strict.leases.as_mut().expect("leases").strict = true;
        let refused = leased_send(&strict)
            .await
            .expect_err("refused when the drain cannot be checked");
        let error = refused.to_a2a_error();
        assert!(
            a2a_protocol_extensions::acceptance::is_not_accepted(&error),
            "{error:?}"
        );
        assert!(
            leased_send(&handler(answer, true)).await.is_ok(),
            "without a strict profile the send is served"
        );
    }
    let mut counted = handler(Answer::Count(0), true);
    counted.leases.as_mut().expect("leases").strict = true;
    assert!(leased_send(&counted).await.is_ok(), "drained: served");
}

/// A strict handler is not ready while the store cannot say whether such
/// leases remain; one without a strict profile is, as before.
#[tokio::test]
async fn a_strict_handler_is_not_ready_when_the_drain_cannot_be_checked() {
    let mut strict = handler(Answer::Unknown, true);
    strict.leases.as_mut().expect("leases").strict = true;
    assert_eq!(
        strict.readiness().await,
        Err("pre_partition_leases_unknown")
    );
    assert_eq!(handler(Answer::Unknown, true).readiness().await, Ok(()));
}

/// Which profiles make the drain check strict.
#[test]
fn the_production_profiles_make_the_drain_check_strict() {
    use crate::profile::ProfileKind;
    assert!(super::strict_drain(&[ProfileKind::Production]));
    assert!(super::strict_drain(&[ProfileKind::DurableProduction]));
    assert!(!super::strict_drain(&[ProfileKind::MultiTenant]));
    assert!(!super::strict_drain(&[]));
}
