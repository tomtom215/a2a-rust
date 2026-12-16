// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Per-chain in-process append lock table for [`AuditLog`](super::AuditLog).

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};

pub(super) type ChainLocks = StdMutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>;

/// The hold on one chain's append lock; see [`AuditLog::lock_chain`](super::AuditLog::lock_chain).
pub(in crate::audit) struct ChainGuard<'a> {
    locks: &'a ChainLocks,
    chain: String,
    held: Option<tokio::sync::OwnedMutexGuard<()>>,
    lock: Option<Arc<tokio::sync::Mutex<()>>>,
}

impl Drop for ChainGuard<'_> {
    fn drop(&mut self) {
        // The lock first, then this guard's own handle on it.
        drop(self.held.take());
        drop(self.lock.take());
        let mut locks = self
            .locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Checked under the lock that hands out clones: when the map's is the
        // only one left, no one holds the chain and no one waits for it.
        if locks
            .get(&self.chain)
            .is_some_and(|entry| Arc::strong_count(entry) == 1)
        {
            locks.remove(&self.chain);
        }
    }
}

pub(super) async fn lock_chain<'a>(locks: &'a ChainLocks, chain: &str) -> ChainGuard<'a> {
    let lock = {
        let mut map = locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(map.entry(chain.to_owned()).or_default())
    };
    let to_wait_on = Arc::clone(&lock);
    let mut guard = ChainGuard {
        locks,
        chain: chain.to_owned(),
        held: None,
        lock: Some(lock),
    };
    guard.held = Some(to_wait_on.lock_owned().await);
    guard
}
