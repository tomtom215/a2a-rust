// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The host-name lookup behind the SSRF pre-flight, with a global cap and
//! per-tenant fairness partitioning on how many may run at once.
//!
//! `getaddrinfo` cannot be cancelled. A lookup that outlives the caller's
//! timeout keeps its blocking-pool thread until the resolver answers, and the
//! timeout only stopped the caller waiting. A caller who can register
//! webhooks under a domain whose name server answers slowly could therefore
//! fill the pool with threads, one per registration, and every other user of
//! `spawn_blocking` (file I/O, other lookups) waited behind them (audit
//! D-22). Here the permits are held by the thread itself and returned when the
//! lookup returns, not when the caller stops waiting, so at most
//! [`MAX_CONCURRENT_LOOKUPS`] threads can be held globally, and any single
//! tenant is capped at [`MAX_CONCURRENT_LOOKUPS_PER_TENANT`] concurrent
//! lookups so one tenant flooding slow DNS names cannot starve other tenants.
//!
//! The per-tenant semaphore table is bounded at [`MAX_TRACKED_TENANTS`] active
//! entries (evicting idle tenants as soon as their last lookup finishes) with
//! a fixed array of [`OVERFLOW_STRIPES`] fallback semaphores, preventing
//! unbounded memory growth from arbitrary tenant identifiers.

use std::collections::HashMap;
use std::io;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// The most pre-flight lookups that may hold a blocking-pool thread at once,
/// across the process. The pool's default is 512 threads.
const MAX_CONCURRENT_LOOKUPS: usize = 32;

/// Maximum concurrent pre-flight lookups permitted per tenant so one tenant
/// saturating slow DNS lookups cannot starve another tenant's webhooks or
/// OIDC/JWKS fetches.
const MAX_CONCURRENT_LOOKUPS_PER_TENANT: usize = 4;

/// Hard upper bound on concurrently tracked per-tenant semaphores in the
/// active table. Beyond this cap, new tenants share the pre-allocated
/// [`OVERFLOW_STRIPES`] semaphores by hash so unbounded random tenant IDs can
/// never cause unbounded memory growth.
const MAX_TRACKED_TENANTS: usize = 256;

/// Pre-allocated fallback stripes used when the active tenant table is full.
const OVERFLOW_STRIPES: usize = 16;

static LOOKUPS: LazyLock<Arc<LookupLimiter>> = LazyLock::new(|| {
    Arc::new(LookupLimiter::new(
        MAX_CONCURRENT_LOOKUPS,
        MAX_CONCURRENT_LOOKUPS_PER_TENANT,
        MAX_TRACKED_TENANTS,
    ))
});

/// Bounded global + per-tenant concurrency limiter for blocking DNS lookups.
pub(super) struct LookupLimiter {
    global: Arc<Semaphore>,
    per_tenant: usize,
    max_tracked_tenants: usize,
    tenants: Mutex<HashMap<String, Arc<Semaphore>>>,
    overflow: [Arc<Semaphore>; OVERFLOW_STRIPES],
}

impl LookupLimiter {
    fn new(global_limit: usize, per_tenant: usize, max_tracked_tenants: usize) -> Self {
        Self {
            global: Arc::new(Semaphore::new(global_limit)),
            per_tenant,
            max_tracked_tenants,
            tenants: Mutex::new(HashMap::new()),
            overflow: std::array::from_fn(|_| Arc::new(Semaphore::new(per_tenant))),
        }
    }

    fn acquire_tenant_slot(self: &Arc<Self>, tenant: &str) -> (TenantSlot, Arc<Semaphore>) {
        let mut map = self.tenants.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(sem) = map.get(tenant) {
            let sem = Arc::clone(sem);
            let slot = TenantSlot {
                limiter: Arc::clone(self),
                key: Some(tenant.to_owned()),
            };
            return (slot, sem);
        }
        if map.len() < self.max_tracked_tenants {
            let sem = Arc::new(Semaphore::new(self.per_tenant));
            map.insert(tenant.to_owned(), Arc::clone(&sem));
            let slot = TenantSlot {
                limiter: Arc::clone(self),
                key: Some(tenant.to_owned()),
            };
            return (slot, sem);
        }
        drop(map);
        let stripe = overflow_stripe(tenant);
        let slot = TenantSlot {
            limiter: Arc::clone(self),
            key: None,
        };
        (slot, Arc::clone(&self.overflow[stripe]))
    }

    #[cfg(test)]
    fn tracked_tenant_count(&self) -> usize {
        self.tenants
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

/// Drops an idle tenant's entry from `LookupLimiter::tenants` once all permits
/// and pending waiters for that tenant have released their `Arc<Semaphore>`.
struct TenantSlot {
    limiter: Arc<LookupLimiter>,
    key: Option<String>,
}

impl Drop for TenantSlot {
    fn drop(&mut self) {
        let Some(key) = self.key.take() else {
            return;
        };
        let mut map = self
            .limiter
            .tenants
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(sem) = map.get(&key)
            && Arc::strong_count(sem) == 1
            && sem.available_permits() == self.limiter.per_tenant
        {
            map.remove(&key);
        }
    }
}

/// Holds both permits and the slot guard inside `spawn_blocking`.
///
/// Field declaration order guarantees `_global` and `_tenant` drop BEFORE
/// `_slot`, so `TenantSlot::drop` observes `Arc::strong_count(sem) == 1` when
/// no other task references that tenant's semaphore.
struct HeldPermits {
    _global: OwnedSemaphorePermit,
    _tenant: OwnedSemaphorePermit,
    _slot: TenantSlot,
}

fn overflow_stripe(tenant: &str) -> usize {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in tenant.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    usize::try_from(hash % (OVERFLOW_STRIPES as u64)).unwrap_or(0)
}

/// Resolves `host:port` through the system resolver, within the global and
/// active tenant's concurrency bounds.
pub(super) async fn lookup_host(addr: String) -> io::Result<Vec<SocketAddr>> {
    let tenant = crate::store::tenant::TenantContext::current();
    run_for_tenant(&LOOKUPS, &tenant, move || {
        addr.to_socket_addrs().map(Iterator::collect)
    })
    .await
}

/// Runs `lookup` on the blocking pool once both the per-tenant and global
/// semaphores grant permits (always acquired in tenant-then-global order so
/// one tenant cannot hold global permits while queued behind its own limit),
/// keeping both permits until `lookup` returns.
// Both permits are moved into `HeldPermits` inside `spawn_blocking` and are
// intentionally held until `lookup()` returns; clippy misreports the move as
// a late drop.
#[allow(clippy::significant_drop_tightening)]
pub(super) async fn run_for_tenant<F>(
    limiter: &Arc<LookupLimiter>,
    tenant: &str,
    lookup: F,
) -> io::Result<Vec<SocketAddr>>
where
    F: FnOnce() -> io::Result<Vec<SocketAddr>> + Send + 'static,
{
    let (slot, tenant_sem) = limiter.acquire_tenant_slot(tenant);
    // `tenant_sem` is consumed by `acquire_owned()` so if this future is
    // dropped while waiting, the Arc inside the future drops before `slot`.
    let tenant_permit = tenant_sem.acquire_owned().await.map_err(io::Error::other)?;
    let global_permit = Arc::clone(&limiter.global)
        .acquire_owned()
        .await
        .map_err(io::Error::other)?;
    let held = HeldPermits {
        _global: global_permit,
        _tenant: tenant_permit,
        _slot: slot,
    };
    tokio::task::spawn_blocking(move || {
        let _held = held;
        lookup()
    })
    .await
    .map_err(io::Error::other)?
}

/// Runs `lookup` on the blocking pool once `limit` has a permit, and keeps the
/// permit until `lookup` returns, whether or not anyone is still waiting.
#[cfg(test)]
pub(super) async fn run_bounded<F>(limit: &Arc<Semaphore>, lookup: F) -> io::Result<Vec<SocketAddr>>
where
    F: FnOnce() -> io::Result<Vec<SocketAddr>> + Send + 'static,
{
    let permit = Arc::clone(limit)
        .acquire_owned()
        .await
        .map_err(io::Error::other)?;
    tokio::task::spawn_blocking(move || {
        let _held = permit;
        lookup()
    })
    .await
    .map_err(io::Error::other)?
}

#[cfg(test)]
mod tests;
