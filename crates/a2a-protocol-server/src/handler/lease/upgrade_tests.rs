// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A lease granted before leases moved under the task's partition, while
//! callers were isolated, is kept under the tenant alone. A replica not yet
//! upgraded watches it there; an upgraded replica's renewal must reach it,
//! or that watcher stops a child whose parent is renewing it.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::lease::LEASE_EXTENSION_URI;

use super::tests::TTL;
use crate::builder::RequestHandlerBuilder;
use crate::call_context::CallContext;
use crate::store::lease::now_unix_ms;
use crate::store::tenant::{CALLER_SEPARATOR, TenantContext};
use crate::store::{InMemoryLeaseStore, LeaseStore};
use crate::{EventEmitter, RequestHandler, agent_executor};

struct Idle;
agent_executor!(Idle, |ctx, queue| async {
    EventEmitter::new(ctx, queue)
        .status(a2a_protocol_types::task::TaskState::InputRequired)
        .await
});

fn handler(leases: &InMemoryLeaseStore) -> RequestHandler {
    RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_lease_store(leases.clone())
        .build()
        .expect("handler")
}

/// Renews `task` as a `GetTask` activating the extension does, in `partition`.
async fn renew_in(h: &RequestHandler, partition: &str, task: &str) {
    let call = CallContext::new("GetTask").with_extensions(vec![LEASE_EXTENSION_URI.to_owned()]);
    TenantContext::scope_partition(partition, "", h.renew_lease_if_asked(&call, task)).await;
}

/// The pre-upgrade lease, under the tenant alone, is renewed by a caller's
/// renewal; a lease under the partition is renewed there, and the old key
/// is then not touched.
#[tokio::test]
async fn a_renewal_reaches_a_lease_granted_before_the_upgrade() {
    let leases = InMemoryLeaseStore::new();
    let h = handler(&leases);
    let ttl = i64::try_from(TTL.as_millis()).unwrap();
    let soon = now_unix_ms() + 10;
    let partition = format!("t{CALLER_SEPARATOR}alice");

    leases.grant("t", "old", ttl, soon).await.unwrap();
    renew_in(&h, &partition, "old").await;
    let renewed = leases.deadline("t", "old").await.unwrap().unwrap();
    assert!(renewed >= soon - 10 + ttl, "the old key's lease is renewed");
    assert_eq!(leases.deadline(&partition, "old").await.unwrap(), None);

    leases.grant(&partition, "new", ttl, soon).await.unwrap();
    leases.grant("t", "new", ttl, soon).await.unwrap();
    renew_in(&h, &partition, "new").await;
    assert!(leases.deadline(&partition, "new").await.unwrap().unwrap() > soon);
    assert_eq!(
        leases.deadline("t", "new").await.unwrap(),
        Some(soon),
        "found under the partition: the old key is not renewed"
    );
}

/// Counts the renewals it is asked for.
#[derive(Clone, Default)]
struct Counting {
    inner: InMemoryLeaseStore,
    renews: Arc<AtomicUsize>,
}

type Fut<'a, T> = Pin<Box<dyn Future<Output = A2aResult<T>> + Send + 'a>>;

impl LeaseStore for Counting {
    fn grant<'a>(&'a self, t: &'a str, k: &'a str, ttl: i64, d: i64) -> Fut<'a, ()> {
        self.inner.grant(t, k, ttl, d)
    }
    fn renew<'a>(&'a self, t: &'a str, k: &'a str, now: i64) -> Fut<'a, bool> {
        self.renews.fetch_add(1, Ordering::SeqCst);
        self.inner.renew(t, k, now)
    }
    fn deadline<'a>(&'a self, t: &'a str, k: &'a str) -> Fut<'a, Option<i64>> {
        self.inner.deadline(t, k)
    }
    fn release<'a>(&'a self, t: &'a str, k: &'a str) -> Fut<'a, ()> {
        self.inner.release(t, k)
    }
}

/// Without a caller the partition is the tenant: there is no other key, so
/// a renewal that finds no lease asks the store once, not twice.
#[tokio::test]
async fn without_a_caller_there_is_no_other_key() {
    let leases = Counting::default();
    let h = RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_lease_store(leases.clone())
        .build()
        .expect("handler");
    renew_in(&h, "t", "none").await;
    assert_eq!(leases.renews.load(Ordering::SeqCst), 1);
    renew_in(&h, &format!("t{CALLER_SEPARATOR}alice"), "none").await;
    assert_eq!(
        leases.renews.load(Ordering::SeqCst),
        3,
        "with a caller: the partition, then the tenant"
    );
}
