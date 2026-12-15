// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A lease's generation (ENG07-D8): every grant of a key raises it in the
//! statement that grants, a renewal keeps it, and a release fenced by one
//! generation never deletes a later grant. This is the takeover race the
//! watcher of a turn that lost its task runs into, decided by the store: the
//! old turn's release comes after the new owner's grant, deterministically,
//! and must change nothing.

use super::super::LeaseStore;

pub(super) async fn contract(store: &dyn LeaseStore) {
    assert!(store.fences_grants(), "the store says it fences its grants");
    let first = store
        .grant_fenced("t", "g", 60_000, i64::MAX)
        .await
        .unwrap()
        .expect("a generation");
    assert!(store.renew("t", "g", 1_000).await.unwrap());
    // The new owner's grant, on another replica, after the takeover.
    let second = store
        .grant_fenced("t", "g", 60_000, i64::MAX)
        .await
        .unwrap()
        .expect("a generation");
    assert_ne!(first, second, "a new grant has a new generation");
    // The old owner's turn ends and releases its own grant: the new one stays.
    assert!(
        !store.release_fenced("t", "g", first).await.unwrap(),
        "a stale generation deleted nothing"
    );
    assert!(
        store.deadline("t", "g").await.unwrap().is_some(),
        "the new grant is kept"
    );
    assert!(store.renew("t", "g", 2_000).await.unwrap(), "and renews");
    // Another key's generation is not this one's.
    let other = store
        .grant_fenced("u", "g", 60_000, i64::MAX)
        .await
        .unwrap()
        .expect("a generation");
    let _ = store.release_fenced("u", "g", second).await.unwrap();
    assert!(
        store.deadline("u", "g").await.unwrap().is_some(),
        "tenant u kept"
    );
    assert!(store.release_fenced("u", "g", other).await.unwrap());
    // The owner's own release deletes its grant, once.
    assert!(store.release_fenced("t", "g", second).await.unwrap());
    assert_eq!(store.deadline("t", "g").await.unwrap(), None);
    assert!(!store.release_fenced("t", "g", second).await.unwrap());
    // A key released and granted again never repeats a generation.
    let third = store
        .grant_fenced("t", "g", 60_000, i64::MAX)
        .await
        .unwrap()
        .expect("a generation");
    assert!(
        !store.release_fenced("t", "g", second).await.unwrap(),
        "an old generation of a released key"
    );
    assert!(store.release_fenced("t", "g", third).await.unwrap());
}
