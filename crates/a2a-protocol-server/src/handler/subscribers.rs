// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The handler's bounds on open `SubscribeToTask` streams, applied to the
//! count kept in [`crate::streaming::subscribers`], which the stream's reader
//! holds its slot from.

use std::collections::BTreeMap;

use a2a_protocol_types::ProtocolVersion;
use a2a_protocol_types::task::TaskId;

use crate::error::ServerError;
use crate::streaming::subscribers::SubscriberSlot;

impl super::RequestHandler {
    /// A slot for one more subscription to `task` in the current partition
    /// (`TenantContext::partition()`, scoping both tenant and isolated caller)
    /// at `version`, against this handler's two bounds.
    ///
    /// # Errors
    ///
    /// [`ServerError::Overloaded`] past either bound.
    pub(crate) fn subscriber_slot(
        &self,
        task: &TaskId,
        version: ProtocolVersion,
    ) -> Result<SubscriberSlot, ServerError> {
        self.subscribers.take(
            crate::store::tenant::TenantContext::partition(),
            task.clone(),
            version,
            self.limits.max_subscribers_per_task,
            self.limits.max_subscribers,
        )
    }

    /// Returns active `SubscribeToTask` subscriber counts grouped by
    /// negotiated [`ProtocolVersion`] for `task` in `tenant` (the task's
    /// partition key, i.e. [`TenantContext::partition`](crate::store::tenant::TenantContext::partition):
    /// the tenant alone when callers share tasks, or tenant + caller when
    /// callers are isolated; `F-019`).
    #[must_use]
    pub fn active_subscriber_versions(
        &self,
        tenant: &str,
        task: &TaskId,
    ) -> BTreeMap<ProtocolVersion, usize> {
        self.subscribers.versions_for(tenant, task)
    }
}
