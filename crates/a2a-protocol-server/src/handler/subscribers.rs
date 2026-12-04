// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The handler's bounds on open `SubscribeToTask` streams, applied to the
//! count kept in [`crate::streaming::subscribers`], which the stream's reader
//! holds its slot from.

use a2a_protocol_types::task::TaskId;

use crate::error::ServerError;
use crate::streaming::subscribers::SubscriberSlot;

impl super::RequestHandler {
    /// A slot for one more subscription to `task` in the current tenant,
    /// against this handler's two bounds.
    ///
    /// # Errors
    ///
    /// [`ServerError::Overloaded`] past either bound.
    pub(crate) fn subscriber_slot(&self, task: &TaskId) -> Result<SubscriberSlot, ServerError> {
        self.subscribers.take(
            crate::store::tenant::TenantContext::current(),
            task.clone(),
            self.limits.max_subscribers_per_task,
            self.limits.max_subscribers,
        )
    }
}
