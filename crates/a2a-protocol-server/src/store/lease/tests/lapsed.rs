// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The [`LeaseStore::lapsed_leases`] part of the contract, run against every
//! store by `caller_clock_contract`.

use super::super::{LapsedLease, LeaseStore};

/// COR-08: the leases lapsed at `now_ms`, in every tenant, the most recently
/// lapsed first and then by tenant and task, at most `limit`, and after
/// `after` when given; a lease is not lapsed through its deadline's
/// millisecond. Paging from each page's last lease reads every lapsed lease
/// once, however many share a deadline. A store that keeps the trait's
/// default lists nothing and fails here.
pub(super) async fn contract(store: &dyn LeaseStore) {
    let lease = |t: &str, k: &str, d: i64| LapsedLease {
        tenant: t.to_owned(),
        task_id: k.to_owned(),
        deadline_ms: d,
    };
    store.grant("t", "late", 1, 300).await.unwrap();
    store.grant("u", "early", 1, 100).await.unwrap();
    store.grant("t", "edge", 1, 500).await.unwrap();
    store.grant("t", "live", 1, 900).await.unwrap();
    // Three on one deadline, in two tenants: ordered by tenant, then task.
    store.grant("u", "tie-a", 1, 200).await.unwrap();
    store.grant("t", "tie-b", 1, 200).await.unwrap();
    store.grant("t", "tie-a", 1, 200).await.unwrap();
    let all = [
        lease("t", "late", 300),
        lease("t", "tie-a", 200),
        lease("t", "tie-b", 200),
        lease("u", "tie-a", 200),
        lease("u", "early", 100),
    ];
    assert_eq!(store.lapsed_leases(500, None, 10).await.unwrap(), all);
    assert_eq!(
        store.lapsed_leases(500, None, 1).await.unwrap(),
        [lease("t", "late", 300)],
        "at most the limit, the most recently lapsed first"
    );
    assert_eq!(store.lapsed_leases(500, None, 0).await.unwrap(), []);
    assert_eq!(store.lapsed_leases(100, None, 10).await.unwrap(), []);
    pages(store, &all).await;
    for (t, k) in [
        ("t", "late"),
        ("u", "early"),
        ("t", "edge"),
        ("t", "live"),
        ("u", "tie-a"),
        ("t", "tie-b"),
        ("t", "tie-a"),
    ] {
        store.release(t, k).await.unwrap();
    }
}

/// The pages after a lease, for [`contract`]: `all` is every
/// lease lapsed at 500, in order.
async fn pages(store: &dyn LeaseStore, all: &[LapsedLease]) {
    // After a lease: the rest, starting inside a shared deadline, by tenant
    // and by task.
    assert_eq!(
        store.lapsed_leases(500, Some(&all[1]), 10).await.unwrap(),
        all[2..]
    );
    assert_eq!(
        store.lapsed_leases(500, Some(&all[2]), 10).await.unwrap(),
        all[3..]
    );
    assert_eq!(
        store.lapsed_leases(500, Some(&all[4]), 10).await.unwrap(),
        []
    );
    // After a lease that is no longer there: from where it would be.
    assert_eq!(
        store
            .lapsed_leases(
                500,
                Some(&LapsedLease {
                    tenant: "t".to_owned(),
                    task_id: "tie-ab".to_owned(),
                    deadline_ms: 200,
                }),
                10
            )
            .await
            .unwrap(),
        all[2..]
    );
    // Paged one at a time: each lapsed lease once, in order.
    let mut paged = Vec::new();
    let mut after = None;
    while let Some(next) = store
        .lapsed_leases(500, after.as_ref(), 1)
        .await
        .unwrap()
        .pop()
    {
        paged.push(next.clone());
        after = Some(next);
    }
    assert_eq!(paged, all);
}
