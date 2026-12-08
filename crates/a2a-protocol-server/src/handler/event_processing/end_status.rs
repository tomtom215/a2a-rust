// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The one constructor of every `failed` status the handler writes for an
//! executor that did not end its task itself (ENG-07 step 3; duplicate
//! decision 1 of the lifecycle trace, `docs/program/evidence/12-lifecycle-trace.md`).
//!
//! Until 2026-12-03 five sites built it, each with its own message and
//! class. What differs per reason is kept, and decided here: each
//! [`FailReason`] says what its status carries.

use a2a_protocol_extensions::failure::{FailureClass, set_class};
use a2a_protocol_types::error::A2aError;
use a2a_protocol_types::message::{Message, MessageId, MessageRole, Part};
use a2a_protocol_types::task::{ContextId, TaskId, TaskState, TaskStatus};

/// The message of a task whose executor panicked. What it panicked with is
/// its own business (SEC-07 withholds an executor's internal error text for
/// the same reason).
pub const PANICKED: &str = "The agent stopped unexpectedly before it finished this task.";

/// Why the handler, not the executor, ends a task `failed`.
pub enum FailReason<'a> {
    /// The executor returned an error, or ran out of time: the error's text
    /// as the agent's message, with its class.
    Executor {
        /// What the executor returned.
        error: &'a A2aError,
        /// Its failure class.
        class: FailureClass,
    },
    /// The executor panicked: a fixed message, no class (audit D-03).
    Panicked,
    /// The claim reaper found no replica running the task: its message,
    /// class `transient`.
    Abandoned(&'static str),
    /// The queue carried an error, or the executor asked for a move the
    /// state machine refuses: no message, no class.
    Unexplained,
    /// The store did not take one of the task's updates, so its run was
    /// stopped rather than continued against a task the store does not hold
    /// (register X-10): [`NOT_STORED`], class `transient`.
    NotStored,
    /// Under `DurableProduction`, the push outbox refused one of the task's
    /// events for good, as larger than its quota allows when it holds nothing
    /// (X4-4), so the event could not be promised to the task's webhooks and
    /// was not stored: [`PUSH_OVERSIZED`], class `budget_exhausted`.
    PushOversized,
}

/// The message of a task whose run was stopped because the store did not take
/// one of its updates. Which update, and the store's error, are logged.
pub const NOT_STORED: &str =
    "An update of this task could not be stored, so the agent's work on it was stopped.";

/// The message of a task whose run was stopped because one of its events was
/// larger than the push outbox may hold. Which event, and the outbox's
/// refusal, are logged.
pub const PUSH_OVERSIZED: &str = "An update of this task was larger than its push notifications may carry, so the agent's work on it was stopped.";

/// The `failed` status for `reason`, its message (if any) addressed to the
/// task.
pub fn failed_status(
    reason: &FailReason<'_>,
    task_id: &TaskId,
    context_id: &ContextId,
) -> TaskStatus {
    let mut status = TaskStatus::with_timestamp(TaskState::Failed);
    let (text, class) = match reason {
        FailReason::Executor { error, class } => (error.to_string(), Some(*class)),
        FailReason::Panicked => (PANICKED.to_owned(), None),
        FailReason::Abandoned(why) => ((*why).to_owned(), Some(FailureClass::Transient)),
        FailReason::NotStored => (NOT_STORED.to_owned(), Some(FailureClass::Transient)),
        FailReason::PushOversized => (
            PUSH_OVERSIZED.to_owned(),
            Some(FailureClass::BudgetExhausted),
        ),
        FailReason::Unexplained => return status,
    };
    let mut note = Message::new(
        MessageId::new(uuid::Uuid::new_v4().to_string()),
        MessageRole::Agent,
        vec![Part::text(text)],
    )
    .with_task_id(task_id.clone())
    .with_context_id(context_id.clone());
    if let Some(class) = class {
        // The class rides the status message beside the prose, so a caller
        // can branch on a value instead of matching English.
        set_class(&mut note, class);
    }
    status.message = Some(note);
    status
}

#[cfg(test)]
mod tests {
    use a2a_protocol_extensions::failure::class_of;

    use super::*;

    type Says = Option<(String, Option<FailureClass>)>;

    fn says(status: &TaskStatus) -> Says {
        status
            .message
            .as_ref()
            .map(|m| (m.text().unwrap_or_default().to_owned(), class_of(m)))
    }

    /// What each reason's status carries, pinned: the five constructors this
    /// replaced built exactly these.
    #[test]
    fn each_reason_carries_what_it_did_before() {
        let (task, context) = (TaskId::new("t"), ContextId::new("c"));
        let error = A2aError::internal("the model is down");
        let table: [(FailReason<'_>, Says); 4] = [
            (
                FailReason::Executor {
                    error: &error,
                    class: FailureClass::BudgetExhausted,
                },
                Some((error.to_string(), Some(FailureClass::BudgetExhausted))),
            ),
            (FailReason::Panicked, Some((PANICKED.to_owned(), None))),
            (
                FailReason::Abandoned("gone"),
                Some(("gone".to_owned(), Some(FailureClass::Transient))),
            ),
            (FailReason::Unexplained, None),
        ];
        for (reason, expected) in table {
            let status = failed_status(&reason, &task, &context);
            assert_eq!(status.state, TaskState::Failed);
            assert_eq!(says(&status), expected);
            if let Some(m) = &status.message {
                assert_eq!(m.role, MessageRole::Agent);
                assert_eq!(m.task_id.as_ref(), Some(&task));
                assert_eq!(m.context_id.as_ref(), Some(&context));
            }
        }
    }

    /// X-10: a run stopped over an update the store did not take says so, is
    /// transient (the same work may succeed once the store is back), and has a
    /// message id of its own, by which `ending_written` knows its write.
    #[test]
    fn an_update_not_stored_says_so_and_is_transient() {
        let (task, context) = (TaskId::new("t"), ContextId::new("c"));
        let one = failed_status(&FailReason::NotStored, &task, &context);
        let two = failed_status(&FailReason::NotStored, &task, &context);
        assert_eq!(one.state, TaskState::Failed);
        assert_eq!(
            says(&one),
            Some((NOT_STORED.to_owned(), Some(FailureClass::Transient)))
        );
        let id = |s: &TaskStatus| s.message.as_ref().map(|m| m.id.clone());
        assert_ne!(id(&one), id(&two), "each write is known by its own id");
    }
}
