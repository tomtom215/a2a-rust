// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A stream's hold on its task's event log (spec §3.5.2: "Each stream MUST
//! receive the same events in the same order").
//!
//! A lagging stream catches up from the event log after the last position it
//! delivered. Stream holds ([`EventHolds`](crate::store::EventHolds)) retain
//! those positions in the in-memory log up to a configured ceiling before
//! eviction.

use a2a_protocol_types::task::{Task, TaskId};

use crate::error::ServerResult;
use crate::handler::RequestHandler;
use crate::streaming::InMemoryQueueReader;

impl RequestHandler {
    /// [`Self::snapshot_and_live`], with the stream's reader holding the
    /// task's log ([`Self::holding_log`]) from where a resume starts, or from
    /// where the snapshot is known to reach.
    ///
    /// The reader's position is not known until the snapshot is read, and
    /// that read may wait for the store (`subscribe_replay_catchup`) while
    /// the task runs on. Meanwhile the log is held from `resume_after`, or
    /// from the start, so the wait cannot trim what the stream will owe; the
    /// stream's own hold replaces that one as soon as it is taken. A future
    /// dropped during the wait drops the hold with it.
    pub(super) async fn held_snapshot_and_live(
        &self,
        task_id: &TaskId,
        stored: Task,
        shape: impl FnOnce(&mut Task),
        resume_after: Option<u64>,
    ) -> ServerResult<(InMemoryQueueReader, Option<u64>)> {
        let setup = self
            .task_store
            .event_log()
            .and_then(|log| log.hold_events(task_id, resume_after.unwrap_or(0)));
        let (reader, gap) = self.snapshot_and_live(task_id, stored, shape).await?;
        let reader = self.holding_log(reader, task_id, resume_after.or(gap));
        drop(setup);
        Ok((reader, gap))
    }

    /// `reader` holding `task_id`'s log after the first position it may read
    /// from it: `from` (a resume's `Last-Event-ID`, or where a late snapshot
    /// is known to reach) when that is below where the reader starts,
    /// otherwise the reader's start.
    ///
    /// Taken here, synchronously, inside the request's tenant scope, where a
    /// tenant-aware store resolves the partition the stream's hooks later
    /// read; and before the stream reads the log at all, so a resume's first
    /// page is held too. The reader raises the hold as it delivers, keeps it
    /// across turns while the reattach hook waits for the next one, and
    /// drops it when it ends or the client goes away. A store without holds
    /// answers `None`, and the stream behaves as before.
    pub(crate) fn holding_log(
        &self,
        reader: InMemoryQueueReader,
        task_id: &TaskId,
        from: Option<u64>,
    ) -> InMemoryQueueReader {
        let start = reader.owed_after();
        let start = from.map_or(start, |from| from.min(start));
        let hold = self
            .task_store
            .event_log()
            .and_then(|log| log.hold_events(task_id, start));
        reader.with_hold(hold)
    }
}
