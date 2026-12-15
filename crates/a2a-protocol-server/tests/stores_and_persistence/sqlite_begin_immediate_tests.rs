// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Concurrent-writer stress test for SQLite `BEGIN IMMEDIATE` write
//! transactions across idempotency key claims, fenced leases, and audit
//! retention (F-031).

#![cfg(all(feature = "sqlite", feature = "audit"))]

use std::collections::HashSet;
use std::sync::Arc;

use a2a_protocol_server::audit::{AuditStore as _, SqliteAuditStore};
use a2a_protocol_server::store::{
    IdempotencyClaim, IdempotencyStore as _, LeaseStore as _, SqliteLeaseStore, SqliteTaskStore,
};
use a2a_protocol_types::message::MessageId;
use a2a_protocol_types::task::TaskId;

struct TempSqliteDb(std::path::PathBuf);

impl TempSqliteDb {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "a2a-m1-2-{tag}-{}-{}.db",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        Self(path)
    }

    fn url(&self) -> String {
        format!("sqlite://{}?mode=rwc", self.0.display())
    }
}

impl Drop for TempSqliteDb {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

/// Concurrent writers across `SqliteTaskStore` (idempotency claims),
/// `SqliteLeaseStore` (fenced grants), and `SqliteAuditStore` (retention
/// deletes) on a file-backed WAL database MUST complete with zero spurious
/// `SQLITE_BUSY` errors thanks to shared `BEGIN IMMEDIATE` (F-031).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sqlite_concurrent_writers_produce_zero_spurious_sqlite_busy() {
    let db = TempSqliteDb::new("begin-immediate-stress");
    let task_store = Arc::new(SqliteTaskStore::new(&db.url()).await.expect("task store"));
    let lease_store = Arc::new(SqliteLeaseStore::new(&db.url()).await.expect("lease store"));
    let audit_store = Arc::new(SqliteAuditStore::new(&db.url()).await.expect("audit store"));

    const WORKERS: usize = 8;
    const ITERS: usize = 12;
    let mut claim_handles = Vec::with_capacity(WORKERS);
    let mut lease_handles = Vec::with_capacity(WORKERS);
    let mut audit_handles = Vec::with_capacity(WORKERS);

    for w in 0..WORKERS {
        let ts = Arc::clone(&task_store);
        claim_handles.push(tokio::spawn(async move {
            for i in 0..ITERS {
                let key = format!("k-{w:02}-{i:02}-000000000000000000000000");
                let res = ts
                    .claim_idempotency_key(
                        &key,
                        &MessageId::new(format!("m-{w}-{i}")),
                        &TaskId::new(format!("t-{w}-{i}")),
                    )
                    .await;
                assert_eq!(
                    res.expect("no SQLITE_BUSY on claim"),
                    IdempotencyClaim::Claimed
                );
            }
        }));

        let ls = Arc::clone(&lease_store);
        lease_handles.push(tokio::spawn(async move {
            let mut gens = Vec::with_capacity(ITERS);
            for i in 0..ITERS {
                let generation = ls
                    .grant_fenced("acme", &format!("task-{w}-{i}"), 30_000, 999_999_999)
                    .await
                    .expect("no SQLITE_BUSY on grant_fenced")
                    .expect("generation");
                gens.push(generation);
            }
            gens
        }));

        let aus = Arc::clone(&audit_store);
        audit_handles.push(tokio::spawn(async move {
            for i in 0..ITERS {
                let chain = format!("chain-{w}");
                let _ = aus
                    .delete_through(&chain, i as u64)
                    .await
                    .expect("no SQLITE_BUSY on delete_through");
                let _ = aus
                    .delete_through_unless_held(&chain, i as u64)
                    .await
                    .expect("no SQLITE_BUSY on delete_through_unless_held");
            }
        }));
    }

    for h in claim_handles {
        h.await.expect("claim worker panicked");
    }
    let mut all_gens = HashSet::new();
    for h in lease_handles {
        for g in h.await.expect("lease worker panicked") {
            assert!(all_gens.insert(g), "duplicate lease generation {g}");
        }
    }
    assert_eq!(all_gens.len(), WORKERS * ITERS);
    for h in audit_handles {
        h.await.expect("audit worker panicked");
    }
}
