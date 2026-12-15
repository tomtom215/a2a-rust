// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Tenant context propagation for partition-isolated stores.
//!
//! Provides [`TenantContext`] for threading tenant and caller partition
//! identity into store operations through `tokio::task_local!` without
//! requiring extra parameters on every storage trait method. All six bundled
//! stores (`InMemoryTaskStore`, `SqliteTaskStore`, `PostgresTaskStore`,
//! `InMemoryPushConfigStore`, `SqlitePushConfigStore`,
//! `PostgresPushConfigStore`) partition natively by [`TenantContext::partition`],
//! defaulting to `""` in single-tenant deployments.

mod context;

pub use crate::store::task_store::TenantStoreConfig;
pub use context::{CALLER_SEPARATOR, CapturedTenant, TenantContext};
pub(crate) use context::{PartitionedTaskKey, PartitionedTaskKeyRef};
