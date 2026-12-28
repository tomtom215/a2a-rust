// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The task a continuation starts from, once its turn holds the claim
//! (`handler::claims`).
//!
//! The send read the task before it could take the claim: the task id is
//! what the claim is keyed by, and resolving it reads the task. A turn on
//! another replica may have stored events between that read and the claim,
//! the last of them just before it released the claim. So a continuation
//! reads the task again under the claim and starts from that, which is the
//! cross-replica half of what `settled_task` does for a turn in this
//! process. Without it, the continuation's save replaced what that turn
//! stored after the first read: the lost update `tests/stale_write_position`
//! pinned.

use a2a_protocol_types::message::Message;
use a2a_protocol_types::params::MessageSendParams;
use a2a_protocol_types::task::{Task, TaskId};

use super::super::RequestHandler;
use super::super::claims::{TurnAttempt, TurnClaim, Waited};
use super::super::locks::ContextLock;
use super::idempotency::SendKey;
use super::quorum::Gated;
use crate::approval::VerifiedApproval;
use crate::call_context::CallContext;
use crate::error::{ServerError, ServerResult};

/// What a send goes on with once it has asked for the claim.
pub(super) enum Claimed {
    /// The turn may run.
    Turn(Box<ClaimedTurn>),
    /// The gate, run again on the task as it now is, recorded an approval
    /// toward a quorum that is still short.
    Waiting(Box<Task>),
    /// The send's idempotency key is held by this same message, which has
    /// the turn or has had it: that message's task, executing nothing.
    Replay(Box<Task>),
}

/// A turn that may run, as the claim left it.
pub(super) struct ClaimedTurn {
    /// The claim; `None` without claims.
    pub(super) claim: Option<TurnClaim>,
    /// The idempotency key the send claimed once it held the turn: released
    /// if the send goes on to fail. `None` when the send carries no key.
    pub(super) key: Option<String>,
    /// The task the send goes on from.
    pub(super) stored: Option<Task>,
    /// The approval gate's verdict again, when the read under the claim
    /// changed the task.
    pub(super) regated: Regated,
    /// The log position `stored` reflects, when it was read under the claim
    /// and the store reports one: the queue lease starts from that read
    /// rather than reading the row again.
    pub(super) read_at: Option<u64>,
}

/// Whether the approval gate ran again under the claim.
pub(super) enum Regated {
    /// The task was as first read: the first verdict stands.
    No,
    /// The task changed, and this is the gate's verdict on it now.
    Yes(Box<Option<VerifiedApproval>>),
}

fn turn(claim: Option<TurnClaim>, stored: Option<Task>, regated: Regated) -> Claimed {
    turn_read_at(claim, stored, regated, None)
}

fn turn_read_at(
    claim: Option<TurnClaim>,
    stored: Option<Task>,
    regated: Regated,
    read_at: Option<u64>,
) -> Claimed {
    Claimed::Turn(Box::new(ClaimedTurn {
        claim,
        key: None,
        stored,
        regated,
        read_at,
    }))
}

impl RequestHandler {
    /// Claims `task_id`, then the send's idempotency key, and when the send
    /// continues the task, reads it again under the claim. See the module
    /// docs. A send that does not go on to run releases the key it claimed,
    /// so the caller's retry is not answered with a task that was never
    /// created.
    ///
    /// The turn comes first, and the key only once the turn is held: a send
    /// that has to wait for another replica's turn holds no key while it
    /// waits. A retry routed to another replica meanwhile would otherwise be
    /// answered "accepted" by the key while this send could still be refused
    /// when its wait ran out, and the message would never run. What a retry
    /// of a send that *is running* finds instead is the key's holder, read
    /// without claiming it (`replay_of_held_key`), and it is answered with
    /// that send's task at once, as it is when the first attempt ran in this
    /// process. A retry that wins the turn while the first send waits takes
    /// the key, and the first send, reading it on its next attempt, is
    /// answered with the retry's task and runs nothing: of the two, one runs
    /// and the other replays it.
    ///
    /// A malformed key, or a store that cannot honour one, is refused before
    /// anything is claimed, as it was when the key came first.
    ///
    /// # Errors
    ///
    /// A generation mismatch if the task advanced while waiting for the
    /// turn; [`ServerError::UnsupportedOperation`] if the turn is busy or
    /// the task reached a terminal state before the claim was taken (spec
    /// CORE-SEND-002, as when it was terminal at the first read); the
    /// key's, as `claim_send_key` reports them; the store's.
    pub(super) async fn claimed_view(
        &self,
        task_id: &TaskId,
        stored: Option<Task>,
        params: &MessageSendParams,
        call_ctx: &CallContext,
        context_lock: &mut ContextLock,
    ) -> ServerResult<Claimed> {
        let message = params.message.as_ref();
        if let Some(msg) = message {
            self.send_key_of(msg)?;
        }
        let if_generation_match = params
            .configuration
            .as_ref()
            .and_then(|c| c.if_generation_match);
        let claim = match self.try_claim_turn(task_id).await? {
            TurnAttempt::Off => None,
            TurnAttempt::Held(claim) => Some(claim),
            // Another replica's turn: waited for without the per-context
            // lock, so the other sends in this context go on meanwhile
            // (audit E-F23). The task is read again under the claim below,
            // which is what the lock's find and save need of it.
            TurnAttempt::Busy => match context_lock
                .unlocked_during(self.claim_turn(task_id, params))
                .await?
            {
                Waited::Busy => {
                    // A local winner registers its token before saving the new
                    // generation. Wait until the context lock is ours again to
                    // read the committed task, even when the token is visible.
                    if if_generation_match.is_some()
                        && let Some(current) = self.task_store.get(task_id).await?
                    {
                        super::decisions::check_generation(&current, if_generation_match)?;
                    }
                    return Err(super::super::claims::busy(task_id));
                }
                Waited::Turn(claim) => claim,
                Waited::Replay(task) => return Ok(Claimed::Replay(task)),
            },
        };
        // Held, so a retry that took the key meanwhile is a replay, and
        // dropping the claim releases the turn this send no longer needs.
        let key = match Box::pin(self.claim_send_key(params, task_id, Some(context_lock))).await? {
            SendKey::Replay(task) => return Ok(Claimed::Replay(task)),
            SendKey::Claimed(key) => Some(key),
            SendKey::Absent => None,
        };
        match self
            .read_under_claim(
                task_id,
                claim,
                stored,
                message,
                if_generation_match,
                call_ctx,
            )
            .await
        {
            Ok(Claimed::Turn(mut turn)) => {
                turn.key = key;
                Ok(Claimed::Turn(turn))
            }
            other => {
                if let Some(key) = key {
                    self.release_send_key_for(&key, task_id).await;
                }
                other
            }
        }
    }

    async fn read_under_claim(
        &self,
        task_id: &TaskId,
        claim: Option<TurnClaim>,
        stored: Option<Task>,
        message: Option<&Message>,
        if_generation_match: Option<i64>,
        call_ctx: &CallContext,
    ) -> ServerResult<Claimed> {
        let Some(claim) = claim else {
            return Ok(turn(None, stored, Regated::No));
        };
        // Only a continuation of `task_id` read the task it goes on from.
        let Some(before) = stored.as_ref().filter(|t| t.id == *task_id) else {
            return Ok(turn(Some(claim), stored, Regated::No));
        };
        let (fresh, read_at) = self
            .task_store
            .get_with_position(task_id)
            .await?
            .ok_or_else(|| ServerError::TaskNotFound(task_id.clone()))?;
        super::decisions::check_generation(&fresh, if_generation_match)?;
        if fresh.status.state.is_terminal() {
            return Err(ServerError::UnsupportedOperation(format!(
                "task {} is in terminal state '{}' and cannot accept new messages",
                fresh.id, fresh.status.state
            )));
        }
        // A quorum is counted here, under the claim, whether or not the task
        // changed: the first gate only checked it (`quorum`).
        let quorum = self
            .approval_gate
            .as_ref()
            .is_some_and(crate::approval::ApprovalGate::has_quorum);
        if same_view(before, &fresh) && !quorum {
            return Ok(turn_read_at(Some(claim), Some(fresh), Regated::No, read_at));
        }
        // The approval request the gate checks a decision against may have
        // been stored only now.
        let Some(message) = message else {
            return Ok(turn_read_at(Some(claim), Some(fresh), Regated::No, read_at));
        };
        match Box::pin(self.gate_decision(Some(&fresh), message, call_ctx, true)).await? {
            Gated::Pass(approval) => Ok(turn_read_at(
                Some(claim),
                Some(fresh),
                Regated::Yes(Box::new(approval)),
                read_at,
            )),
            Gated::Waiting(task) => Ok(Claimed::Waiting(task)),
        }
    }
}

/// Whether two reads of one task show the same turn's result: the state and
/// its timestamp, and how much history and how many artifacts it holds.
fn same_view(a: &Task, b: &Task) -> bool {
    a.status.state == b.status.state
        && a.status.timestamp == b.status.timestamp
        && a.history.as_ref().map(Vec::len) == b.history.as_ref().map(Vec::len)
        && a.artifacts.as_ref().map(Vec::len) == b.artifacts.as_ref().map(Vec::len)
}

#[cfg(test)]
mod tests {
    use a2a_protocol_types::artifact::Artifact;
    use a2a_protocol_types::message::Part;
    use a2a_protocol_types::task::{ContextId, TaskState, TaskStatus};

    use super::*;

    fn task() -> Task {
        let mut status = TaskStatus::new(TaskState::InputRequired);
        status.timestamp = Some("2026-10-29T00:00:00Z".into());
        Task::new(TaskId::new("t"), ContextId::new("ctx"), status)
            .with_history(vec![Message::user_text("m", "x")])
            .with_artifacts(vec![Artifact::new("a", vec![Part::text("x")])])
    }

    /// Each of the four differs alone, with the rest the same: a change in
    /// any one is a different view, so the gate runs again under the claim.
    #[test]
    fn two_reads_are_the_same_view_only_when_all_four_match() {
        assert!(same_view(&task(), &task()));
        let mut state = task();
        state.status.state = TaskState::Working;
        let mut stamp = task();
        stamp.status.timestamp = Some("2026-10-29T00:00:01Z".into());
        let mut history = task();
        history.history = None;
        let mut artifacts = task();
        artifacts.artifacts = Some(Vec::new());
        for (what, other) in [
            ("state", state),
            ("timestamp", stamp),
            ("history", history),
            ("artifacts", artifacts),
        ] {
            assert!(!same_view(&task(), &other), "{what} differs");
            assert!(!same_view(&other, &task()), "{what} differs");
        }
    }
}
