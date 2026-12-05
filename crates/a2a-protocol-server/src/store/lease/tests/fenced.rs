// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The reaper's operations on a lapsed lease it read, fenced by the grant it
//! read (R-032): [`LeaseStore::lapsed_grants`] lists each lapsed lease with
//! its generation, and [`LeaseStore::expire_grant`] and
//! [`LeaseStore::release_lapsed`] change the row only while it is still that
//! grant. The case the deadline alone cannot decide: a grant made after the
//! list was read, at the same deadline (a clock that stepped back by the
//! lease's time to live). `regrant` makes that grant on each store: with the
//! caller's deadline where the store takes it, and by writing the row's
//! deadline back where the store keeps its own clock.

use std::time::Duration;

use super::super::{LeaseStore, now_unix_ms};

pub(super) const T: &str = "fenced";

/// Grants `task` a one-millisecond lease and waits until the store lists it
/// lapsed; its deadline and generation as the list gives them.
async fn listed_lapsed(store: &dyn LeaseStore, task: &str) -> (i64, u64) {
    let granted = store
        .grant_fenced(T, task, 1, 1)
        .await
        .unwrap()
        .expect("a generation");
    loop {
        let listed = store
            .lapsed_grants(now_unix_ms(), None, 10_000)
            .await
            .unwrap();
        if let Some((lease, generation)) = listed
            .into_iter()
            .find(|(l, _)| l.tenant == T && l.task_id == task)
        {
            assert_eq!(generation, Some(granted), "listed with its generation");
            return (lease.deadline_ms, granted);
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

pub(super) async fn contract(store: &dyn LeaseStore, regrant: impl AsyncFn(&str, i64) -> u64) {
    // Grant A is listed lapsed; grant B is made at A's deadline after that.
    let (deadline, a) = listed_lapsed(store, "a").await;
    let b = regrant("a", deadline).await;
    assert_ne!(a, b, "a new grant has a new generation");
    assert_eq!(store.deadline(T, "a").await.unwrap(), Some(deadline));

    // A's identity changes nothing of B: not its expiry, not its row.
    assert!(
        !store.expire_grant(T, "a", deadline, a).await.unwrap(),
        "a stale grant's expiry"
    );
    assert!(
        !store
            .release_lapsed(T, "a", deadline, Some(a))
            .await
            .unwrap(),
        "a stale grant's cleanup"
    );
    assert_eq!(
        store.deadline(T, "a").await.unwrap(),
        Some(deadline),
        "B kept"
    );

    // B's own identity expires B: the mark holds, a renewal is refused.
    assert!(store.expire_grant(T, "a", deadline, b).await.unwrap());
    assert!(
        store.expire_grant(T, "a", deadline, b).await.unwrap(),
        "idempotent"
    );
    assert!(!store.renew(T, "a", now_unix_ms()).await.unwrap());
    // And deletes it, once.
    assert!(
        store
            .release_lapsed(T, "a", deadline, Some(b))
            .await
            .unwrap()
    );
    assert_eq!(store.deadline(T, "a").await.unwrap(), None);
    assert!(
        !store
            .release_lapsed(T, "a", deadline, Some(b))
            .await
            .unwrap(),
        "nothing left"
    );

    renewal_and_no_generation(store).await;
}

/// A legitimate renewal of the grant read, and the cleanup of a store that
/// lists no generation.
async fn renewal_and_no_generation(store: &dyn LeaseStore) {
    // A legitimate renewal of the grant read moves its deadline: the
    // cleanup of the deadline read, with or without the generation, is
    // then refused, and the renewed lease is kept.
    let (deadline, c) = listed_lapsed(store, "c").await;
    assert!(store.renew(T, "c", now_unix_ms() + 60_000).await.unwrap());
    let renewed = store.deadline(T, "c").await.unwrap().unwrap();
    assert_ne!(renewed, deadline);
    for generation in [Some(c), None] {
        assert!(
            !store
                .release_lapsed(T, "c", deadline, generation)
                .await
                .unwrap(),
            "the deadline read, after a renewal ({generation:?})"
        );
    }
    assert!(!store.expire_grant(T, "c", deadline, c).await.unwrap());
    assert_eq!(store.deadline(T, "c").await.unwrap(), Some(renewed));
    store.release(T, "c").await.unwrap();

    // A live grant is not expired, even by its own identity.
    let live = store
        .grant_fenced(T, "e", 60_000, now_unix_ms() + 60_000)
        .await
        .unwrap()
        .expect("a generation");
    let deadline = store.deadline(T, "e").await.unwrap().unwrap();
    assert!(
        !store.expire_grant(T, "e", deadline, live).await.unwrap(),
        "live"
    );
    assert!(store.renew(T, "e", now_unix_ms()).await.unwrap());
    store.release(T, "e").await.unwrap();

    // Without a generation, the deadline still fences: the row read goes.
    let (deadline, _) = listed_lapsed(store, "d").await;
    assert!(store.release_lapsed(T, "d", deadline, None).await.unwrap());
    assert_eq!(store.deadline(T, "d").await.unwrap(), None);
}

/// The defaults, for a store that keeps no generation: the list carries
/// none, and `release_lapsed` releases by key, as the reaper did before
/// R-032.
#[tokio::test]
async fn the_defaults_list_no_generation_and_release_by_key() {
    use std::future::Future;
    use std::pin::Pin;

    use a2a_protocol_types::error::A2aResult;

    use super::super::{InMemoryLeaseStore, LapsedLease};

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
        fn lapsed_leases<'a>(
            &'a self,
            now: i64,
            after: Option<&'a LapsedLease>,
            limit: usize,
        ) -> Fut<'a, Vec<LapsedLease>> {
            self.0.lapsed_leases(now, after, limit)
        }
    }
    let store = Plain(InMemoryLeaseStore::new());
    store.grant(T, "x", 1, 1).await.unwrap();
    let listed = store.lapsed_grants(now_unix_ms(), None, 10).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].0.task_id, "x");
    assert_eq!(listed[0].1, None, "no generation");
    assert!(store.release_lapsed(T, "x", 0, Some(7)).await.unwrap());
    assert_eq!(store.deadline(T, "x").await.unwrap(), None, "by key");
}
