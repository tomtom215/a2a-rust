// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The task store of the repair rig, which fails one call once when armed.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use a2a_protocol_types::error::A2aError;
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::task::{Task, TaskId, TaskState};

use super::{F, down};
use crate::store::{RecordedEvent, TaskStore, TurnClaimStore};

/// Which call fails, once.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fault {
    TaskRead,
    /// The task read after this many more succeed.
    LaterTaskRead(usize),
    LogRead,
    Append,
    /// The status write lands and its answer is an error: a reply lost
    /// after the commit (R-008).
    StatusWriteLost,
    /// The status write lands, its answer is an error, and the next task
    /// read fails: a writer that cannot tell whether it wrote (FUP-02).
    StatusWriteLostUnread,
    /// The status write fails and does not land.
    StatusWriteFails,
    /// Another writer's `Canceled` lands in the write's place, and the
    /// write's answer is an error.
    StatusWriteOvertaken,
    /// Another writer's `Completed` lands first, so the store refuses the
    /// write as a terminal-state conflict.
    StatusWriteConflicts,
    /// The status write fails, does not land, and its error says the
    /// request was refused before any work (a custom store's signal).
    StatusWriteRefused,
    /// The status write lands and its answer never comes: the request is
    /// dropped there, as a process killed after the write stops.
    StatusWriteThenStop,
    /// Before the task read after this many more succeed, another writer's
    /// `Canceled` lands, and that writer stops before logging or announcing
    /// it: a replica that ended the task between the pass's selection of it
    /// and its read under the claim, then died (FUP-02). With `then_append`,
    /// the next log append fails once that has landed.
    EndedBeforeRead {
        reads: usize,
        then_append: bool,
    },
}

/// A SQLite task store that fails one call once, when armed.
pub struct Faulty {
    pub inner: Arc<dyn TaskStore>,
    pub fault: Mutex<Option<Fault>>,
    /// Hand out the SQLite claims behind a store that cannot release
    /// conditionally (`release_unless_ended`'s default), as the in-memory
    /// claims are: what a handler built after it is set takes.
    pub undecided_claims: AtomicBool,
    /// The claim store's next `claim` fails: what a handler built after it
    /// is set takes (R-008).
    pub claim_fails: Arc<AtomicBool>,
}

impl Faulty {
    fn trips(&self, at: Fault) -> bool {
        let mut fault = self.fault.lock().unwrap();
        let trips = *fault == Some(at);
        if trips {
            *fault = None;
        }
        drop(fault);
        trips
    }
}

impl crate::store::TaskRepository for Faulty {
    fn save<'a>(&'a self, t: &'a Task) -> F<'a, ()> {
        self.inner.save(t)
    }
    fn save_status_delta<'a>(&'a self, t: &'a Task) -> F<'a, ()> {
        if self.trips(Fault::StatusWriteThenStop) {
            return Box::pin(async move {
                self.inner.save_status_delta(t).await?;
                std::future::pending().await
            });
        }
        if self.trips(Fault::StatusWriteRefused) {
            return Box::pin(async {
                Err(a2a_protocol_extensions::acceptance::refused_before_work(
                    down(),
                ))
            });
        }
        if self.trips(Fault::StatusWriteFails) {
            return Box::pin(async { Err(down()) });
        }
        if self.trips(Fault::StatusWriteLostUnread) {
            return Box::pin(async move {
                self.inner.save_status_delta(t).await?;
                *self.fault.lock().unwrap() = Some(Fault::TaskRead);
                Err(down())
            });
        }
        if self.trips(Fault::StatusWriteLost) {
            return Box::pin(async move {
                self.inner.save_status_delta(t).await?;
                Err(down())
            });
        }
        if self.trips(Fault::StatusWriteOvertaken) {
            let mut theirs = t.clone();
            theirs.status =
                a2a_protocol_types::task::TaskStatus::with_timestamp(TaskState::Canceled);
            return Box::pin(async move {
                self.inner.save_status_delta(&theirs).await?;
                Err(down())
            });
        }
        if self.trips(Fault::StatusWriteConflicts) {
            let mut theirs = t.clone();
            theirs.status =
                a2a_protocol_types::task::TaskStatus::with_timestamp(TaskState::Completed);
            return Box::pin(async move {
                self.inner.save_status_delta(&theirs).await?;
                self.inner.save_status_delta(t).await
            });
        }
        self.inner.save_status_delta(t)
    }
    fn try_save_status_delta<'a>(&'a self, t: &'a Task) -> F<'a, bool> {
        self.inner.try_save_status_delta(t)
    }
    fn try_save_artifact_delta<'a>(
        &'a self,
        t: &'a Task,
        delta: crate::store::ArtifactDelta,
    ) -> F<'a, bool> {
        self.inner.try_save_artifact_delta(t, delta)
    }
    fn get<'a>(&'a self, id: &'a TaskId) -> F<'a, Option<Task>> {
        {
            let mut fault = self.fault.lock().unwrap();
            if let Some(Fault::LaterTaskRead(n)) = *fault {
                *fault = if n == 0 {
                    Some(Fault::TaskRead)
                } else {
                    Some(Fault::LaterTaskRead(n - 1))
                };
            }
        }
        if self.trips(Fault::TaskRead) {
            return Box::pin(async { Err(down()) });
        }
        let lands = {
            let mut fault = self.fault.lock().unwrap();
            match *fault {
                Some(Fault::EndedBeforeRead {
                    reads: 0,
                    then_append,
                }) => {
                    *fault = then_append.then_some(Fault::Append);
                    true
                }
                Some(Fault::EndedBeforeRead { reads, then_append }) => {
                    *fault = Some(Fault::EndedBeforeRead {
                        reads: reads - 1,
                        then_append,
                    });
                    false
                }
                _ => false,
            }
        };
        if lands {
            return Box::pin(async move {
                let mut theirs = self.inner.get(id).await?.expect("the task");
                theirs.status =
                    a2a_protocol_types::task::TaskStatus::with_timestamp(TaskState::Canceled);
                self.inner.save_status_delta(&theirs).await?;
                self.inner.get(id).await
            });
        }
        self.inner.get(id)
    }
    fn get_with_position<'a>(&'a self, id: &'a TaskId) -> F<'a, Option<(Task, Option<u64>)>> {
        self.inner.get_with_position(id)
    }
    fn list<'a>(
        &'a self,
        p: &'a a2a_protocol_types::params::ListTasksParams,
    ) -> F<'a, a2a_protocol_types::responses::TaskListResponse> {
        self.inner.list(p)
    }
    fn insert_if_absent<'a>(&'a self, t: &'a Task) -> F<'a, bool> {
        self.inner.insert_if_absent(t)
    }
    fn delete<'a>(&'a self, id: &'a TaskId) -> F<'a, ()> {
        self.inner.delete(id)
    }
    fn turn_claims(&self) -> Option<Arc<dyn TurnClaimStore>> {
        let inner = self.inner.turn_claims()?;
        if self.undecided_claims.load(Ordering::SeqCst) {
            return Some(Arc::new(super::super::owed_shutdown::Undecided(inner)));
        }
        if self.claim_fails.load(Ordering::SeqCst) {
            return Some(Arc::new(super::super::owed_cancel_faults::ClaimFailsOnce {
                inner,
                fails: Arc::clone(&self.claim_fails),
            }));
        }
        Some(inner)
    }
    fn parked_tasks<'a>(
        &'a self,
        after: Option<&'a crate::store::ParkedTask>,
        limit: usize,
    ) -> crate::store::ParkedPage<'a> {
        self.inner.parked_tasks(after, limit)
    }
}

impl crate::store::EventLog for Faulty {
    fn append_event<'a>(&'a self, id: &'a TaskId, seq: u64, e: &'a StreamResponse) -> F<'a, ()> {
        if self.trips(Fault::Append) {
            // Not "unavailable": `append_ending_after` does not wait it out.
            return Box::pin(async { Err(A2aError::invalid_params("the append was refused")) });
        }
        self.inner
            .event_log()
            .expect("event log")
            .append_event(id, seq, e)
    }
    fn last_event_seq<'a>(&'a self, id: &'a TaskId) -> F<'a, u64> {
        if self.trips(Fault::LogRead) {
            return Box::pin(async { Err(down()) });
        }
        self.inner
            .event_log()
            .expect("event log")
            .last_event_seq(id)
    }
    fn read_events<'a>(
        &'a self,
        id: &'a TaskId,
        after: u64,
        limit: usize,
    ) -> F<'a, Vec<RecordedEvent>> {
        self.inner
            .event_log()
            .expect("event log")
            .read_events(id, after, limit)
    }
    fn earliest_event_seq<'a>(&'a self, id: &'a TaskId) -> F<'a, Option<u64>> {
        self.inner
            .event_log()
            .expect("event log")
            .earliest_event_seq(id)
    }
    fn trim_event_log<'a>(&'a self, id: &'a TaskId, below: u64) -> F<'a, u64> {
        self.inner
            .event_log()
            .expect("event log")
            .trim_event_log(id, below)
    }
}

impl TaskStore for Faulty {
    fn event_log(&self) -> Option<&dyn crate::store::EventLog> {
        Some(self)
    }
}
