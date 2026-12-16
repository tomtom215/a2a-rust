// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What dropping a [`Delegation`] does: submits unsettled children to a
//! bounded [`CancellationDrain`](super::CancellationDrain) rather than firing
//! untracked detached spawns.

use super::Delegation;
use super::capture::CapturedTask;
use super::drain::CancellationDrain;

impl Drop for Delegation {
    /// Cancels an unsettled child through the handle's [`CancellationDrain`]
    /// (or [`CancellationDrain::default_shared`]), bounding concurrency and
    /// allowing graceful shutdown to await completion.
    fn drop(&mut self) {
        if !self.armed || self.settled.is_some() || self.is_fenced_out() {
            return;
        }
        let drain = self
            .drain
            .take()
            .unwrap_or_else(CancellationDrain::default_shared);
        let rest = Self {
            client: std::sync::Arc::clone(&self.client),
            tenant: self.tenant.take(),
            stream: self.stream.take(),
            task_id: self.task_id.take(),
            settled: None,
            armed: false,
            id_wait: self.id_wait,
            renewal: None,
            budget: None,
            idempotency_key: self.idempotency_key.take(),
            origin: self.origin.clone(),
            resume_policy: super::ResumePolicy::none(),
            last_event_id: self.last_event_id.take(),
            streak: 0,
            resumed_at: None,
            opened_at: None,
            events_since_open: 0,
            message: None,
            context_id: None,
            handed_back: false,
            continued: 0,
            hand_off_policy: super::HandOffPolicy::default(),
            // The cancel the drop sends settles the record too.
            journal: self.journal.take(),
            capture: CapturedTask::default(),
            drain: None,
        };
        let _ = drain.submit(rest);
    }
}
