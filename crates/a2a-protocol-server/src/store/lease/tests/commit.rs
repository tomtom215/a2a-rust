// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! [`LeaseStore::expire`], the reaper's commit point, run against every
//! store on whichever clock it keeps: every deadline here is read back from
//! the store, not computed by the test.

use std::time::Duration;

use super::super::{LeaseStore, now_unix_ms};

const T: &str = "commit";

/// Grants `task` a one-millisecond lease and waits until it has lapsed on
/// the store's clock; its deadline as the store keeps it.
async fn lapsed_lease(store: &dyn LeaseStore, tenant: &str, task: &str) -> i64 {
    store.grant(tenant, task, 1, 1).await.unwrap();
    while store.lapsed(tenant, task).await.unwrap() != Some(true) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    store.deadline(tenant, task).await.unwrap().unwrap()
}

pub(super) async fn contract(store: &dyn LeaseStore) {
    assert!(
        store.serves_the_reaper(),
        "a store this crate ships serves the reaper"
    );
    expire_contract(store).await;
}

/// A store this crate ships knows whether it holds a lease from before
/// leases were keyed by partition: the in-memory and SQLite stores cannot.
pub(super) async fn knows_it_holds_no_pre_partition_lease(store: &dyn LeaseStore) {
    assert_eq!(store.pre_partition_leases().await.unwrap(), Some(0));
}

/// Marked only at the deadline it was read with, once that has passed;
/// marked, a renewal is refused and moves nothing, the lease still reads
/// lapsed and is still listed; a grant (a continuation's) voids the mark.
async fn expire_contract(store: &dyn LeaseStore) {
    let deadline = lapsed_lease(store, T, "a").await;
    assert!(
        !store.expire(T, "a", deadline - 1).await.unwrap(),
        "a deadline other than the one read: renewed since"
    );
    assert!(store.expire(T, "a", deadline).await.unwrap());
    assert!(store.expire(T, "a", deadline).await.unwrap(), "idempotent");
    assert!(
        !store.renew(T, "a", now_unix_ms()).await.unwrap(),
        "an expired lease is not renewed"
    );
    assert_eq!(store.deadline(T, "a").await.unwrap(), Some(deadline));
    assert_eq!(store.lapsed(T, "a").await.unwrap(), Some(true));
    let listed = store
        .lapsed_leases(now_unix_ms(), None, 10_000)
        .await
        .unwrap();
    assert!(
        listed.iter().any(|l| l.tenant == T && l.task_id == "a"),
        "still listed, until the ending is durable and it is released"
    );
    // A continuation grants it again: no longer expired.
    store
        .grant(T, "a", 60_000, now_unix_ms() + 60_000)
        .await
        .unwrap();
    assert!(store.renew(T, "a", now_unix_ms()).await.unwrap());
    assert_eq!(store.lapsed(T, "a").await.unwrap(), Some(false));

    // A live lease, and none, are not expired.
    let live = store.deadline(T, "a").await.unwrap().unwrap();
    assert!(!store.expire(T, "a", live).await.unwrap(), "not lapsed");
    assert!(!store.expire(T, "none", 0).await.unwrap(), "no lease");
    store.release(T, "a").await.unwrap();
}

/// The defaults, for a store that keeps neither: `expire` answers whether
/// the lease has lapsed and marks nothing (so a renewal still succeeds), and
/// `pre_partition_leases` cannot tell (`None`), which is not "none".
#[tokio::test]
async fn the_defaults_have_no_commit_point_and_move_nothing() {
    use std::future::Future;
    use std::pin::Pin;

    use a2a_protocol_types::error::A2aResult;

    use super::super::InMemoryLeaseStore;

    type Fut<'a, T> = Pin<Box<dyn Future<Output = A2aResult<T>> + Send + 'a>>;
    struct Plain(InMemoryLeaseStore);
    impl LeaseStore for Plain {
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
    }
    let store = Plain(InMemoryLeaseStore::new());
    store.grant(T, "a", 1_000, 1).await.unwrap();
    store.grant(T, "b", 1_000, i64::MAX).await.unwrap();
    assert!(store.expire(T, "a", 1).await.unwrap(), "lapsed");
    assert!(!store.expire(T, "b", i64::MAX).await.unwrap(), "live");
    assert!(!store.expire(T, "none", 0).await.unwrap(), "no lease");
    assert!(store.renew(T, "a", 5).await.unwrap(), "nothing was marked");
    assert_eq!(store.pre_partition_leases().await.unwrap(), None);
}
