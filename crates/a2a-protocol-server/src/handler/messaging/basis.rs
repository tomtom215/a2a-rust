// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The read a continuation's save is built from, and the log position that
//! save records (spec §3.5.2; [`AppliedPosition`](crate::store::AppliedPosition)).
//!
//! A continuation saves its turn's task with `save_appending_history`, which
//! replaces the stored artifacts and metadata with the ones the send read.
//! Another replica's turn may still be folding events into the task
//! (`tests/multi_replica.rs`: the single-writer refusal does not cross
//! replicas); an artifact it folded after that read is gone from the stored
//! task once the save lands. Until 2026-10-20 the save was made outside a
//! position scope and kept the position that fold had stored, so the store
//! said the task reflected an event it had just lost. A subscriber starting
//! from (task, position) on a replica with no live queue replays the log
//! after the position, and the event was in neither: missing from its
//! stream, with no `streamLagged` (`tests/stale_write_position`).
//!
//! So the save is built from the read the queue lease already makes to
//! number the turn (`admission::resume_after`), and records that read's
//! position, so the stored position claims no more than the task holds: a
//! subscriber replays from where the read was, and an event the save kept
//! after all (its history, say) is delivered twice rather than not at all.
//! The turn's first fold stores a position past the overwritten event
//! again; that the task lacks it is the lost update `store/applied.rs`
//! describes, which only a compare-and-set write would refuse.
//!
//! # Why lowering the stored position cannot number two events alike
//!
//! A new turn is numbered after the later of the log's end and the stored
//! position, because a failed append leaves the stored position past the log
//! (`store/applied.rs`). The position this save records is the lease read's,
//! and the turn is numbered after it. A position above it that the log
//! already held when the lease read it stays covered by the log's end. The
//! only positions the save can drop the stored one below are those that read
//! saw in neither place: issued by another replica's turn that is still
//! running. This turn's numbering, made from the same read, can already give
//! them to its own events, and its first fold lowers the stored position
//! below them in the same way. That is the concurrent-turns case, open and
//! pinned by `tests/multi_replica.rs`, not a new one.

use a2a_protocol_types::task::Task;

use crate::store::applied::{ContinuationCas, ExpectedApplied};

/// The task as the queue lease read it, and the log position it reflects (when
/// the store reported one).
#[derive(Debug)]
pub(super) struct LeaseRead {
    task: Task,
    position: Option<u64>,
    position_observed: bool,
}

impl LeaseRead {
    pub(super) const fn new(task: Task, position: Option<u64>) -> Self {
        Self {
            task,
            position,
            position_observed: true,
        }
    }

    /// Fallback snapshot for stores whose `supports_event_log()` is `false`
    /// (so `get_with_position` was never queried and `applied_seq` is opaque).
    pub(super) const fn without_position(task: Task) -> Self {
        Self {
            task,
            position: None,
            position_observed: false,
        }
    }

    /// The read taken under the claim, at `position`, for a continuation:
    /// the lease uses it rather than reading the row again (`claimed`).
    pub(super) fn under_claim(
        position: Option<u64>,
        stored: Option<&Task>,
        continues: bool,
    ) -> Option<Self> {
        position
            .filter(|_| continues)
            .zip(stored.cloned())
            .map(|(position, task)| Self::new(task, Some(position)))
    }

    pub(super) const fn position(&self) -> Option<u64> {
        self.position
    }
}

/// Result of basing a turn's task on the lease read.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct TaskBasis {
    pub(super) task: Task,
    pub(super) read_at: Option<u64>,
    pub(super) whole: bool,
    /// Compare-and-set expectation for unclaimed continuations (`continues && !claimed`).
    pub(super) cas: Option<ContinuationCas>,
}

/// `task`, a continuation's, with the artifacts and metadata of `read`, and
/// the position its save records; `task` as it is and no position for a new
/// task, or when the store reported no matching read.
///
/// The artifacts and metadata are the fields the save replaces from `task`;
/// its status is the turn's own and its history is appended to the stored
/// one, so those are kept.
///
/// `whole` says the task returned is the whole row to store, so the save
/// need not read the row to append to its history, and the turn's event
/// consumer need not read it back: a new task, which is saved as it is; or a
/// continuation built from `read` while the turn holds its claim (`claimed`),
/// whose history is `read`'s with this turn's message appended and trimmed.
///
/// Without a claim (`continues && !claimed`), `cas` records the exact
/// `(applied_seq, state, last_message_id)` snapshot read so the store rejects
/// stale concurrent saves via compare-and-set instead of clobbering updates
/// written after `read`.
pub(super) fn based_on(
    mut task: Task,
    read: Option<LeaseRead>,
    continues: bool,
    claimed: bool,
) -> TaskBasis {
    if !continues {
        return TaskBasis {
            task,
            read_at: None,
            whole: true,
            cas: None,
        };
    }
    match read {
        Some(read) if read.task.id == task.id => {
            let cas = (!claimed).then(|| {
                let expected = if read.position_observed {
                    ExpectedApplied::Observed(read.position)
                } else {
                    ExpectedApplied::Unobserved
                };
                ContinuationCas::from_task(&read.task, expected)
            });
            let has_message = task.history.as_ref().is_some_and(|h| !h.is_empty());
            let next_gen = if has_message {
                read.task.generation_value().saturating_add(1)
            } else {
                read.task.generation_value()
            };
            task.artifacts = read.task.artifacts;
            task.metadata = read.task.metadata;
            if read.task.created_at.is_some() {
                task.created_at = read.task.created_at;
            }
            if task.generation.is_some() || read.task.generation.is_some() {
                if has_message {
                    let now = a2a_protocol_types::monotonic_utc_now_iso8601(
                        read.task
                            .updated_at
                            .as_deref()
                            .or(read.task.status.timestamp.as_deref()),
                    );
                    task.generation = Some(next_gen);
                    task.updated_at = Some(now.clone());
                    task.status.timestamp = Some(now.clone());
                    if let Some(mut incoming_tl) = task.timeline.take() {
                        let mut tl = read.task.timeline.unwrap_or_default();
                        if let Some(mut last) = incoming_tl.pop() {
                            last.generation = Some(next_gen);
                            last.timestamp = Some(now);
                            tl.push(last);
                        }
                        task.timeline = Some(tl);
                    } else {
                        task.timeline = read.task.timeline;
                    }
                } else {
                    task.generation = Some(next_gen);
                    task.updated_at.clone_from(&read.task.updated_at);
                    task.status.timestamp = read
                        .task
                        .updated_at
                        .clone()
                        .or_else(|| read.task.status.timestamp.clone());
                    task.timeline = read.task.timeline;
                }
            } else if read.task.timeline.is_some() {
                task.timeline = read.task.timeline;
            }
            if !claimed {
                return TaskBasis {
                    task,
                    read_at: read.position,
                    whole: false,
                    cas,
                };
            }
            if read.position.is_some() {
                let mut history = read.task.history.unwrap_or_default();
                history.extend(task.history.take().unwrap_or_default());
                crate::store::task_store::TASK_HISTORY_LIMIT.trim(&mut history);
                task.history = Some(history);
                TaskBasis {
                    task,
                    read_at: read.position,
                    whole: true,
                    cas: None,
                }
            } else {
                TaskBasis {
                    task,
                    read_at: None,
                    whole: false,
                    cas: None,
                }
            }
        }
        _ => TaskBasis {
            task,
            read_at: None,
            whole: false,
            cas: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use a2a_protocol_types::artifact::Artifact;
    use a2a_protocol_types::message::Part;
    use a2a_protocol_types::task::{ContextId, TaskId, TaskState, TaskStatus};

    use super::*;

    fn task(id: &str, artifact: &str) -> Task {
        Task::new(
            TaskId::new(id),
            ContextId::new("ctx"),
            TaskStatus::new(TaskState::Submitted),
        )
        .with_artifacts(vec![Artifact::new(artifact, vec![Part::text("x")])])
        .with_metadata(serde_json::json!({ "from": artifact }))
    }

    #[test]
    fn a_continuation_is_saved_as_the_lease_read_it_at_that_position() {
        let mut read_task = task("t", "read");
        read_task.status = TaskStatus::new(TaskState::Working);
        let read = || Some(LeaseRead::new(read_task.clone(), Some(7)));
        let basis = based_on(task("t", "sent"), read(), true, true);
        assert_eq!(basis.read_at, Some(7));
        assert!(
            basis.whole,
            "built from the read under the claim, it is the row to store"
        );
        assert!(
            basis.cas.is_none(),
            "claimed continuation uses fence, not CAS"
        );
        assert_eq!(basis.task.artifacts, task("t", "read").artifacts);
        assert_eq!(basis.task.metadata, task("t", "read").metadata);
        assert_eq!(
            basis.task.status.state,
            TaskState::Submitted,
            "the turn's own"
        );

        let mut sent = task("t", "sent");
        sent.history = Some(Vec::new());
        let unclaimed = based_on(sent, read(), true, false);
        assert_eq!(unclaimed.read_at, Some(7));
        assert!(
            !unclaimed.whole,
            "with no claim another turn may write the history"
        );
        assert_eq!(
            unclaimed.cas,
            Some(ContinuationCas {
                applied_seq: ExpectedApplied::Observed(Some(7)),
                state: TaskState::Working,
                last_message_id: None,
            }),
            "unclaimed continuation carries CAS expectation from the lease read"
        );
        assert_eq!(unclaimed.task.artifacts, task("t", "read").artifacts);
        assert_eq!(
            unclaimed.task.history,
            Some(Vec::new()),
            "left to the append"
        );
    }

    #[test]
    fn a_new_task_or_no_position_is_saved_as_it_is_outside_a_scope() {
        let sent = task("t", "sent");
        let read = || Some(LeaseRead::new(task("t", "read"), Some(7)));
        assert_eq!(
            based_on(sent.clone(), read(), false, false),
            TaskBasis {
                task: sent.clone(),
                read_at: None,
                whole: true,
                cas: None,
            },
            "a new task is the whole row"
        );
        assert_eq!(
            based_on(sent.clone(), None, true, true),
            TaskBasis {
                task: sent.clone(),
                read_at: None,
                whole: false,
                cas: None,
            },
            "a continuation with no read appends to what is stored"
        );
        let other = Some(LeaseRead::new(task("other", "read"), Some(7)));
        assert_eq!(
            based_on(sent.clone(), other, true, true),
            TaskBasis {
                task: sent,
                read_at: None,
                whole: false,
                cas: None,
            }
        );
    }

    /// A continuation saved whole holds the history `save_appending_history`
    /// would have stored from the same row: the read's, then this turn's
    /// message, trimmed to the same limit.
    #[tokio::test]
    async fn a_whole_continuation_holds_what_the_append_would_have_stored() {
        use a2a_protocol_types::message::{Message, MessageId, MessageRole};

        use crate::store::{InMemoryTaskStore, TaskRepository};

        let message = |text: &str| {
            Message::new(
                MessageId::new(text),
                MessageRole::User,
                vec![Part::text(text)],
            )
        };
        let mut stored = task("t", "read");
        stored.history = Some(
            (0..crate::store::task_store::MAX_TASK_HISTORY_MESSAGES + 3)
                .map(|i| message(&format!("old-{i}")))
                .collect(),
        );
        let mut sent = task("t", "sent");
        sent.history = Some(vec![message("new")]);

        let appended = InMemoryTaskStore::new();
        appended.save(&stored).await.unwrap();
        appended
            .save_appending_history(
                &based_on(sent.clone(), None, true, true).task,
                &[message("new")],
                crate::store::task_store::TASK_HISTORY_LIMIT,
            )
            .await
            .unwrap();
        let basis = based_on(sent, Some(LeaseRead::new(stored, Some(1))), true, true);
        assert!(basis.whole);
        let via_append = appended.get(&TaskId::new("t")).await.unwrap().unwrap();
        assert_eq!(basis.task.history, via_append.history);
    }
}
