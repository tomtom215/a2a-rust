// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! An unattended `CancelTask` whose claim or status write fails, or whose
//! task is ended by another canceller meanwhile (R-008). The record that
//! the ending is owed is taken before anything is changed; a claim store
//! that cannot be asked is a refusal under a strict profile; and a write
//! whose outcome is unknown is read back, by the status message it wrote,
//! before the record is let go. Every case ends with the cancel not
//! accepted, or with the ending told exactly once, now or by the reaper.

#![cfg(feature = "sqlite")]

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::params::CancelTaskParams;
use a2a_protocol_types::task::{TaskId, TaskState, TaskStatus};

use super::remove_sqlite;
use super::repair::{Fault, Rig, rig_with};
use crate::builder::RequestHandlerBuilder;
use crate::executor::AgentExecutor;
use crate::request_context::RequestContext;
use crate::store::{ClaimRelease, Handed, HeldClaim, PendingSteering, TaskStore, TurnClaimStore};
use crate::streaming::EventQueueWriter;

/// The claim store's next `claim` fails; every other call is the inner
/// store's own, so no default of the trait stands in for it.
pub(super) struct ClaimFailsOnce {
    pub(super) inner: Arc<dyn TurnClaimStore>,
    pub(super) fails: Arc<AtomicBool>,
}

type Fut<'a, T> = Pin<Box<dyn Future<Output = A2aResult<T>> + Send + 'a>>;

impl TurnClaimStore for ClaimFailsOnce {
    fn claim<'a>(
        &'a self,
        scope: &'a str,
        task_id: &'a str,
        owner: &'a str,
        token: &'a str,
        ttl: Duration,
    ) -> Fut<'a, bool> {
        if self.fails.swap(false, Ordering::SeqCst) {
            return Box::pin(async { Err(a2a_protocol_types::error::A2aError::internal("down")) });
        }
        self.inner.claim(scope, task_id, owner, token, ttl)
    }
    fn release<'a>(&'a self, token: &'a str) -> Fut<'a, ()> {
        self.inner.release(token)
    }
    fn release_unless_ended<'a>(&'a self, token: &'a str) -> Fut<'a, ClaimRelease> {
        self.inner.release_unless_ended(token)
    }
    fn renew<'a>(
        &'a self,
        owner: &'a str,
        tokens: &'a [String],
        ttl: Duration,
    ) -> Fut<'a, Vec<HeldClaim>> {
        self.inner.renew(owner, tokens, ttl)
    }
    fn request_cancel<'a>(&'a self, scope: &'a str, task_id: &'a str) -> Fut<'a, bool> {
        self.inner.request_cancel(scope, task_id)
    }
    fn sweep(&self, older_than: Duration) -> Fut<'_, u64> {
        self.inner.sweep(older_than)
    }
    fn abandoned(&self, quiet: Duration, limit: usize) -> Fut<'_, Vec<(String, String)>> {
        self.inner.abandoned(quiet, limit)
    }
    fn abandoned_except_handed_off(
        &self,
        quiet: Duration,
        hand_off_window: Duration,
        limit: usize,
    ) -> Fut<'_, Vec<(String, String)>> {
        self.inner
            .abandoned_except_handed_off(quiet, hand_off_window, limit)
    }
    fn ended_unreleased(&self, quiet: Duration, limit: usize) -> Fut<'_, Vec<(String, String)>> {
        self.inner.ended_unreleased(quiet, limit)
    }
    fn hand_steering<'a>(
        &'a self,
        scope: &'a str,
        task_id: &'a str,
        message: &'a str,
        capacity: usize,
    ) -> Fut<'a, Handed> {
        self.inner.hand_steering(scope, task_id, message, capacity)
    }
    fn peek_steering<'a>(
        &'a self,
        owner: &'a str,
        tokens: &'a [String],
        limit: usize,
    ) -> Fut<'a, Vec<PendingSteering>> {
        self.inner.peek_steering(owner, tokens, limit)
    }
    fn ack_steering<'a>(&'a self, seqs: &'a [i64]) -> Fut<'a, ()> {
        self.inner.ack_steering(seqs)
    }
    fn steering_signals(&self) -> Option<tokio::sync::broadcast::Receiver<()>> {
        self.inner.steering_signals()
    }
}

/// A cancel hook that does nothing, or that stores the task `Canceled`
/// itself: another canceller's write, which landed while this cancel held
/// the claim and so was told by nobody.
struct Hook {
    store: Option<Arc<dyn TaskStore>>,
}

impl AgentExecutor for Hook {
    fn execute<'a>(
        &'a self,
        _ctx: &'a RequestContext,
        _queue: &'a dyn EventQueueWriter,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }
    fn cancel<'a>(
        &'a self,
        ctx: &'a RequestContext,
        _queue: &'a dyn EventQueueWriter,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            if let Some(store) = &self.store {
                let mut task = store
                    .get(&TaskId::new(ctx.task_id.0.as_str()))
                    .await?
                    .unwrap();
                task.status = TaskStatus::with_timestamp(TaskState::Canceled);
                store.save_status_delta(&task).await?;
            }
            Ok(())
        })
    }
}

/// The handler's claims live this long: the shortest `build` accepts.
const HANDLER_TTL: Duration = Duration::from_secs(3);

fn handler(rig: &Rig, hook: Hook) -> crate::RequestHandler {
    RequestHandlerBuilder::new(hook)
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&rig.store) as Arc<dyn TaskStore>)
        .with_turn_claim_timing(HANDLER_TTL, Duration::from_secs(1))
        .build()
        .expect("builds")
}

async fn stored(rig: &Rig) -> TaskState {
    rig.store
        .inner
        .get(&TaskId::new(rig.id.as_str()))
        .await
        .unwrap()
        .unwrap()
        .status
        .state
}

/// Waits out the marker and lets the reaper look: whatever is still owed
/// is told then.
async fn after_the_reaper(rig: &Rig) {
    tokio::time::sleep(HANDLER_TTL + Duration::from_millis(1300)).await;
    rig.reaper.look().await;
}

/// The write landed and its reply was lost. Until R-008 the marker was
/// released and an error returned: the task was `canceled`, its ending told
/// by nobody, and nothing said it was owed.
#[tokio::test]
async fn a_cancel_whose_write_reply_is_lost_still_tells_its_ending_once() {
    let rig = rig_with(TaskState::Working, false).await;
    let h = handler(&rig, Hook { store: None });
    *rig.store.fault.lock().unwrap() = Some(Fault::StatusWriteLost);
    let answer = h
        .on_cancel_task(CancelTaskParams::new(rig.id.clone()), None)
        .await;
    assert_eq!(stored(&rig).await, TaskState::Canceled, "the write landed");
    assert!(
        answer.is_ok(),
        "read back, the write is this cancel's: {answer:?}"
    );
    after_the_reaper(&rig).await;
    assert_eq!(rig.ending().await.len(), 1, "told once");
    assert!(rig.claim_free().await);
    remove_sqlite(&rig.path);
}

/// Another writer ended the task in the write's place, and the write
/// answered an error: the stored status is not this cancel's, so the
/// answer is the error, and the marker stays for the ending nobody told.
#[tokio::test]
async fn a_cancel_overtaken_at_its_write_keeps_the_ending_owed() {
    let rig = rig_with(TaskState::Working, false).await;
    let h = handler(&rig, Hook { store: None });
    *rig.store.fault.lock().unwrap() = Some(Fault::StatusWriteOvertaken);
    let answer = h
        .on_cancel_task(CancelTaskParams::new(rig.id.clone()), None)
        .await;
    assert!(answer.is_err(), "not this cancel's write: {answer:?}");
    assert_eq!(stored(&rig).await, TaskState::Canceled);
    assert!(!rig.claim_free().await, "the marker stays");
    after_the_reaper(&rig).await;
    assert_eq!(rig.ending().await.len(), 1, "told once");
    assert!(rig.claim_free().await);
    remove_sqlite(&rig.path);
}

/// Another writer ended the task just before the write, which the store
/// refuses: the cancel is not accepted, and the marker stays for the
/// ending that writer, not a turn, left untold.
#[tokio::test]
async fn a_cancel_refused_as_a_terminal_conflict_keeps_the_ending_owed() {
    let rig = rig_with(TaskState::Working, false).await;
    let h = handler(&rig, Hook { store: None });
    *rig.store.fault.lock().unwrap() = Some(Fault::StatusWriteConflicts);
    let answer = h
        .on_cancel_task(CancelTaskParams::new(rig.id.clone()), None)
        .await;
    assert!(
        matches!(answer, Err(crate::ServerError::TaskNotCancelable(_))),
        "{answer:?}"
    );
    assert_eq!(stored(&rig).await, TaskState::Completed);
    assert!(!rig.claim_free().await, "the marker stays");
    after_the_reaper(&rig).await;
    assert_eq!(rig.ending().await.len(), 1, "told once");
    assert!(rig.claim_free().await);
    remove_sqlite(&rig.path);
}

/// Another canceller ended the task during the hook, and the re-read after
/// the hook failed: whether the task ended is unknown, so the marker stays
/// for the reaper, which tells the ending once (FUP-01). Until then a
/// failed re-read released it, and the ending was told by nobody.
#[tokio::test]
async fn a_cancel_whose_reread_fails_after_another_ended_it_keeps_the_ending_owed() {
    let rig = rig_with(TaskState::Working, false).await;
    let h = handler(
        &rig,
        Hook {
            store: Some(Arc::clone(&rig.store.inner)),
        },
    );
    *rig.store.fault.lock().unwrap() = Some(Fault::LaterTaskRead(1));
    let answer = h
        .on_cancel_task(CancelTaskParams::new(rig.id.clone()), None)
        .await;
    assert!(answer.is_err(), "{answer:?}");
    assert_eq!(stored(&rig).await, TaskState::Canceled);
    assert!(!rig.claim_free().await, "the marker stays");
    after_the_reaper(&rig).await;
    assert_eq!(rig.ending().await.len(), 1, "told once");
    assert!(rig.claim_free().await);
    remove_sqlite(&rig.path);
}

/// The re-read after the hook failed and the task had not ended: the
/// marker stays all the same, since the read cannot tell (FUP-01). The
/// marker proved no turn held the task's claim, so the reaper finds a task
/// nobody runs: a `working` one it ends `failed`, class transient, as any
/// orphan, and tells once; a parked one it leaves as it was.
#[tokio::test]
async fn a_cancel_whose_reread_fails_leaves_the_task_to_the_reaper() {
    for (from, after) in [
        (TaskState::Working, TaskState::Failed),
        (TaskState::InputRequired, TaskState::InputRequired),
    ] {
        let rig = rig_with(from, false).await;
        let h = handler(&rig, Hook { store: None });
        *rig.store.fault.lock().unwrap() = Some(Fault::LaterTaskRead(1));
        let answer = h
            .on_cancel_task(CancelTaskParams::new(rig.id.clone()), None)
            .await;
        assert!(answer.is_err(), "{answer:?}");
        assert_eq!(stored(&rig).await, from);
        assert!(!rig.claim_free().await, "the marker stays");
        after_the_reaper(&rig).await;
        assert_eq!(stored(&rig).await, after);
        let told = usize::from(after.is_terminal());
        assert_eq!(rig.ending().await.len(), told, "{from:?}");
        assert!(rig.claim_free().await);
        remove_sqlite(&rig.path);
    }
}

/// The cancel's write landed and the read after it failed: the answer is
/// the status it wrote, not an error, and the ending is told now (FUP-04).
#[tokio::test]
async fn a_cancel_whose_last_read_fails_answers_what_it_wrote() {
    let rig = rig_with(TaskState::Working, false).await;
    let h = handler(&rig, Hook { store: None });
    *rig.store.fault.lock().unwrap() = Some(Fault::LaterTaskRead(2));
    let answer = h
        .on_cancel_task(CancelTaskParams::new(rig.id.clone()), None)
        .await;
    assert_eq!(
        answer.map(|t| t.status.state).ok(),
        Some(TaskState::Canceled)
    );
    assert_eq!(rig.ending().await.len(), 1, "told now");
    assert!(rig.claim_free().await);
    remove_sqlite(&rig.path);
}

/// A store error after the hook ran is the answer of a request that did
/// work: whatever refusal signal the store put on it is not passed on as
/// proof that the cancel was not accepted (FUP-04, R-012).
#[tokio::test]
async fn a_store_refusal_after_the_hook_is_not_passed_on_as_not_accepted() {
    let rig = rig_with(TaskState::Working, false).await;
    let h = handler(&rig, Hook { store: None });
    *rig.store.fault.lock().unwrap() = Some(Fault::StatusWriteRefused);
    let answer = h
        .on_cancel_task(CancelTaskParams::new(rig.id.clone()), None)
        .await;
    let Err(error) = answer else {
        panic!("the write failed: {answer:?}")
    };
    assert!(
        !a2a_protocol_extensions::acceptance::is_not_accepted(&error.to_a2a_error()),
        "{error:?}"
    );
    assert_eq!(stored(&rig).await, TaskState::Working);
    assert!(rig.claim_free().await, "the write did not land");
    remove_sqlite(&rig.path);
}

/// The write failed and did not land: the cancel is not accepted, the task
/// is as it was, and no marker is left behind it.
#[tokio::test]
async fn a_cancel_whose_write_fails_changes_nothing() {
    let rig = rig_with(TaskState::Working, false).await;
    let h = handler(&rig, Hook { store: None });
    *rig.store.fault.lock().unwrap() = Some(Fault::StatusWriteFails);
    let answer = h
        .on_cancel_task(CancelTaskParams::new(rig.id.clone()), None)
        .await;
    assert!(answer.is_err(), "{answer:?}");
    assert_eq!(stored(&rig).await, TaskState::Working);
    assert!(
        rig.claim_free().await,
        "no marker behind a task that did not end"
    );
    assert_eq!(rig.ending().await.len(), 0);
    remove_sqlite(&rig.path);
}

/// The claim store cannot be asked for the marker. Under a strict profile
/// the cancel is refused before anything is changed; until R-008 it was
/// accepted, the task stored `canceled`, and with no marker and no turn
/// found the ending was told by nobody once the store could not be asked.
#[tokio::test]
async fn a_strict_cancel_that_cannot_record_its_ending_is_refused_first() {
    let rig = rig_with(TaskState::Working, false).await;
    rig.store.claim_fails.store(true, Ordering::SeqCst);
    let mut h = handler(&rig, Hook { store: None });
    h.unrecorded_ending = crate::handler::claims::UnrecordedEnding::Refuse;
    let answer = h
        .on_cancel_task(CancelTaskParams::new(rig.id.clone()), None)
        .await;
    assert!(answer.is_err(), "{answer:?}");
    assert_eq!(stored(&rig).await, TaskState::Working, "nothing changed");
    assert!(rig.claim_free().await);
    remove_sqlite(&rig.path);
}

/// Not strict, the same cancel goes on, and is told as a handler without a
/// claim store tells one: here the store answers again, finds no turn, and
/// the cancel tells the ending itself.
#[tokio::test]
async fn a_cancel_that_cannot_record_its_ending_goes_on_when_not_strict() {
    let rig = rig_with(TaskState::Working, false).await;
    rig.store.claim_fails.store(true, Ordering::SeqCst);
    let h = handler(&rig, Hook { store: None });
    let task = h
        .on_cancel_task(CancelTaskParams::new(rig.id.clone()), None)
        .await
        .expect("accepted");
    assert_eq!(task.status.state, TaskState::Canceled);
    assert_eq!(rig.ending().await.len(), 1, "told");
    assert!(rig.claim_free().await);
    remove_sqlite(&rig.path);
}

/// Another canceller stores the task `canceled` while this one holds the
/// marker (its hook stands in for it): the other found the claim held, so
/// took a turn to be running it and told nothing. Until R-008 this cancel
/// took its marker only after the hook, read `canceled`, and returned: the
/// ending was told by nobody. Now the marker, taken first, is kept, and the
/// reaper tells the ending once.
#[tokio::test]
async fn a_cancel_overtaken_by_another_while_it_holds_the_marker_is_told_once() {
    let rig = rig_with(TaskState::Working, false).await;
    let h = handler(
        &rig,
        Hook {
            store: Some(Arc::clone(&rig.store.inner)),
        },
    );
    let task = h
        .on_cancel_task(CancelTaskParams::new(rig.id.clone()), None)
        .await
        .expect("canceled");
    assert_eq!(task.status.state, TaskState::Canceled);
    after_the_reaper(&rig).await;
    assert_eq!(rig.ending().await.len(), 1, "told once");
    assert!(rig.claim_free().await);
    remove_sqlite(&rig.path);
}
