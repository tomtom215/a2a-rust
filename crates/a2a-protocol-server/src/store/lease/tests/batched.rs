// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! `SqliteLeaseStore::lapsed_many` reads every lease asked for in one
//! statement (R7, 2026-11-27): the trait's default asked once per lease.

use std::time::Instant;

use super::super::{LapsedLeases, LeaseStore, SqliteLeaseStore};

/// `n` leases, every other one lapsed (a deadline in 1970) and the rest
/// live; the keys, with one that has no lease.
async fn leases(store: &SqliteLeaseStore, n: usize) -> Vec<(String, String)> {
    let mut keys = Vec::new();
    for i in 0..n {
        let task = format!("task-{i}");
        let deadline = if i % 2 == 0 { 1 } else { i64::MAX };
        store.grant("t", &task, 1_000, deadline).await.unwrap();
        keys.push(("t".to_owned(), task));
    }
    keys.push(("t".to_owned(), "none".to_owned()));
    keys
}

/// 1, 10, 100 and 1000 leases, the last past SQLite's classic limit of 999
/// bound parameters for a statement that bound two per lease: each lease
/// that exists is answered, with whether it lapsed, and the one that does
/// not is absent; and the answer is the one `lapsed` gives lease by lease.
#[tokio::test]
async fn every_lease_is_read_in_one_statement_however_many() {
    for n in [1, 10, 100, 1_000] {
        let store = SqliteLeaseStore::new("sqlite::memory:").await.unwrap();
        let keys = leases(&store, n).await;
        let many = store.lapsed_many(&keys).await.unwrap();
        assert_eq!(many.len(), n, "{n}: every lease that exists");
        let mut each = LapsedLeases::new();
        for (tenant, task) in &keys {
            if let Some(lapsed) = store.lapsed(tenant, task).await.unwrap() {
                each.insert((tenant.clone(), task.clone()), lapsed);
            }
        }
        assert_eq!(many, each, "{n}");
        assert_eq!(
            many.get(&("t".to_owned(), "task-0".to_owned())),
            Some(&true)
        );
        if n > 1 {
            assert_eq!(
                many.get(&("t".to_owned(), "task-1".to_owned())),
                Some(&false)
            );
        }
    }
    let store = SqliteLeaseStore::new("sqlite::memory:").await.unwrap();
    assert!(store.lapsed_many(&[]).await.unwrap().is_empty());
}

/// What the one statement costs against a read per lease, for 1000 leases.
/// A measurement, not a check: run with `--ignored --nocapture`.
#[tokio::test]
#[ignore = "a measurement: prints timings"]
async fn measure_one_statement_against_one_per_lease() {
    let store = SqliteLeaseStore::new("sqlite::memory:").await.unwrap();
    let keys = leases(&store, 1_000).await;
    for round in 0..3 {
        let began = Instant::now();
        let many = store.lapsed_many(&keys).await.unwrap();
        let batched = began.elapsed();
        let began = Instant::now();
        for (tenant, task) in &keys {
            let _ = store.lapsed(tenant, task).await.unwrap();
        }
        let each = began.elapsed();
        println!(
            "round {round}: 1000 leases, one statement {batched:?}, one per lease {each:?} ({} answered)",
            many.len()
        );
    }
}
