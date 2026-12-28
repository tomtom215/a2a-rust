// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Giving every task status a timestamp before it leaves the executor.
//!
//! Spec §5.6.1 says timestamps are ISO 8601 UTC strings, and §3.1.4 orders
//! `ListTasks` by each task's status timestamp, so a status without one can
//! neither be read as "when" nor be ordered. Ensures every emitted status
//! carries a canonical UTC timestamp.
//!
//! Stamping here, on the one writer every event passes through before it is
//! persisted or broadcast, covers the helper and hand-written executors
//! alike.
//!
//! A timestamp the executor set is kept when it is already in the canonical
//! UTC shape (`T`, `Z`). One with another offset, or a lower-case `t` or `z`,
//! is rewritten to the same instant in UTC, at millisecond precision: §5.6.1
//! says timestamps MUST NOT carry an offset other than `Z`. One that is not
//! RFC 3339, as the gRPC conversion reads it, is refused, as an oversized
//! event is.

use a2a_protocol_types::error::{A2aError, A2aResult};
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::message::{Message, MessageRole};
use a2a_protocol_types::task::{ContextId, TaskId, TaskState};

fn normalize_timestamp(ts: &mut Option<String>, field: &str) -> A2aResult<()> {
    match ts.as_deref() {
        None => *ts = Some(a2a_protocol_types::utc_now_iso8601()),
        Some(raw) => {
            let millis =
                a2a_protocol_types::parse_iso8601_to_unix_millis(raw).ok_or_else(|| {
                    A2aError::internal(format!(
                        "{field} {raw:?} is not an ISO 8601 date-time (spec §5.6.1)"
                    ))
                })?;
            let canonical = raw.as_bytes().get(10) == Some(&b'T') && raw.ends_with('Z');
            if !canonical {
                *ts = Some(a2a_protocol_types::unix_millis_to_iso8601(millis));
            }
        }
    }
    Ok(())
}

fn normalize_optional_timestamp(ts: &mut Option<String>, field: &str) -> A2aResult<()> {
    if ts.is_some() {
        normalize_timestamp(ts, field)?;
    }
    Ok(())
}

fn canonicalize_artifact_updated_at(updated_at: &mut Option<String>) -> A2aResult<()> {
    if let Some(raw) = updated_at.as_deref() {
        let canonical = a2a_protocol_types::canonicalize_proto_rfc3339(raw).ok_or_else(|| {
            A2aError::internal(format!(
                "artifact updatedAt {raw:?} is not an ISO 8601 date-time (spec §5.6.1)"
            ))
        })?;
        if canonical != raw {
            *updated_at = Some(canonical);
        }
    }
    Ok(())
}

/// Gives the status of a status update or a task snapshot a UTC timestamp:
/// now when the executor left it empty, the same instant in UTC when it
/// carries another offset. Its status message, and an agent message in a
/// snapshot's history, are given the task's ids when they carry none.
///
/// # Errors
///
/// An internal error when the executor set a timestamp that is not ISO 8601.
pub(super) fn stamp_status(event: &mut StreamResponse) -> A2aResult<()> {
    let (status, task_id, context_id) = match event {
        StreamResponse::StatusUpdate(update) => {
            normalize_optional_timestamp(&mut update.timestamp, "status update timestamp")?;
            if update.status.timestamp.is_none() && update.timestamp.is_some() {
                update.status.timestamp.clone_from(&update.timestamp);
            }
            (&mut update.status, &update.task_id, &update.context_id)
        }
        StreamResponse::ArtifactUpdate(update) => {
            canonicalize_artifact_updated_at(&mut update.artifact.updated_at)?;
            return Ok(());
        }
        StreamResponse::MessageUpdate(update) => {
            stamp_ids(&mut update.message, &update.task_id, &update.context_id);
            normalize_timestamp(&mut update.timestamp, "message update timestamp")?;
            return Ok(());
        }
        StreamResponse::Task(task) => {
            normalize_optional_timestamp(&mut task.updated_at, "task updatedAt")?;
            normalize_optional_timestamp(&mut task.created_at, "task createdAt")?;
            for artifact in task.artifacts.iter_mut().flatten() {
                canonicalize_artifact_updated_at(&mut artifact.updated_at)?;
            }
            if task.status.timestamp.is_none() && task.updated_at.is_some() {
                task.status.timestamp.clone_from(&task.updated_at);
            }
            for message in task.history.iter_mut().flatten() {
                stamp_ids(message, &task.id, &task.context_id);
            }
            (&mut task.status, &task.id, &task.context_id)
        }
        _ => return Ok(()),
    };
    if let Some(message) = status.message.as_mut() {
        stamp_ids(message, task_id, context_id);
    } else if status.state == TaskState::AuthRequired {
        // §7.6.1: the agent "MUST include a TaskStatus message explaining the
        // required authorization, unless the details ... have been
        // negotiated out-of-band or via an extension". Only the executor
        // knows which, so this is a warning, not a refusal;
        // `EventEmitter::auth_required` always includes one.
        trace_warn!(
            task_id = %task_id,
            "AUTH_REQUIRED with no status message explaining the authorization (spec §7.6.1)"
        );
    }
    normalize_timestamp(&mut status.timestamp, "status timestamp")
}

/// Gives an agent message the task's ids where it carries none. a2a.proto,
/// `Message`: "For server messages, `context_id` must be provided, and
/// `task_id` only if a task was created"; a message on a task's status or in
/// its history belongs to a task that exists. Ids the executor set are kept
/// as written.
fn stamp_ids(message: &mut Message, task_id: &TaskId, context_id: &ContextId) {
    if message.role != MessageRole::Agent {
        return;
    }
    if message.context_id.is_none() {
        message.context_id = Some(context_id.clone());
    }
    if message.task_id.is_none() {
        message.task_id = Some(task_id.clone());
    }
}

#[cfg(test)]
mod tests {
    use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
    use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};

    use super::stamp_status;

    fn update(status: TaskStatus) -> StreamResponse {
        StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
            TaskId::new("t"),
            ContextId::new("c"),
            status,
        ))
    }

    fn timestamp(event: &StreamResponse) -> Option<&str> {
        match event {
            StreamResponse::StatusUpdate(u) => u.status.timestamp.as_deref(),
            StreamResponse::Task(t) => t.status.timestamp.as_deref(),
            _ => None,
        }
    }

    #[test]
    fn a_status_without_a_timestamp_is_stamped_in_iso_8601_utc() {
        let mut event = update(TaskStatus::new(TaskState::Working));
        stamp_status(&mut event).expect("stamps");
        let ts = timestamp(&event).expect("stamped");
        assert!(ts.ends_with('Z') && ts.contains('T'), "{ts}");
        assert!(
            a2a_protocol_types::parse_iso8601_to_unix_millis(ts).is_some(),
            "{ts} parses"
        );
    }

    #[test]
    fn a_timestamp_the_executor_set_is_kept() {
        let mut status = TaskStatus::new(TaskState::Completed);
        status.timestamp = Some("2026-01-02T03:04:05Z".into());
        let mut event = update(status);
        stamp_status(&mut event).expect("stamps");
        assert_eq!(timestamp(&event), Some("2026-01-02T03:04:05Z"));
    }

    #[test]
    fn a_task_snapshot_without_a_timestamp_is_stamped() {
        let mut event = StreamResponse::Task(Task::new(
            TaskId::new("t"),
            ContextId::new("c"),
            TaskStatus::new(TaskState::Submitted),
        ));
        stamp_status(&mut event).expect("stamps");
        let ts = timestamp(&event).expect("stamped");
        assert!(
            a2a_protocol_types::parse_iso8601_to_unix_millis(ts).is_some(),
            "{ts} parses"
        );
    }

    /// §5.6.1: no offset other than `Z`. The same instant, in UTC.
    #[test]
    fn an_offset_timestamp_is_rewritten_in_utc() {
        let mut status = TaskStatus::new(TaskState::Completed);
        status.timestamp = Some("2026-01-02T05:04:05+02:00".into());
        let mut event = update(status);
        stamp_status(&mut event).expect("stamps");
        assert_eq!(timestamp(&event), Some("2026-01-02T03:04:05.000Z"));
    }

    #[test]
    fn task_snapshot_validates_and_canonicalizes_artifact_updated_at() {
        use a2a_protocol_types::artifact::Artifact;
        use a2a_protocol_types::message::Part;

        let mut art = Artifact::new("a1", vec![Part::text("ok")]);
        art.updated_at = Some("2035-06-15T12:34:56.000Z".into());
        let mut task = Task::new("t", "c", TaskStatus::new(TaskState::Completed));
        task.artifacts = Some(vec![art]);
        let mut event = StreamResponse::Task(task);
        stamp_status(&mut event).expect("valid artifact timestamp");
        let StreamResponse::Task(stamped) = event else {
            panic!("expected task");
        };
        assert_eq!(
            stamped.artifacts.unwrap()[0].updated_at.as_deref(),
            Some("2035-06-15T12:34:56Z")
        );

        for bad in [
            "yesterday",
            "0000-06-15T12:00:00Z",
            "0001-01-01T00:00:00+02:00",
        ] {
            let mut bad_art = Artifact::new("a1", vec![Part::text("x")]);
            bad_art.updated_at = Some(bad.into());
            let mut bad_task = Task::new("t", "c", TaskStatus::new(TaskState::Completed));
            bad_task.artifacts = Some(vec![bad_art]);
            let mut ev = StreamResponse::Task(bad_task);
            assert!(
                stamp_status(&mut ev).is_err(),
                "Task snapshot must refuse invalid/out-of-range artifact updatedAt {bad:?}"
            );
        }
    }

    #[test]
    fn a_timestamp_that_is_not_iso_8601_is_refused() {
        for bad in [
            "yesterday",
            "2026-1-2T3:4:5Z",
            "2026-02-30T00:00:00Z",
            " 2026-01-02T03:04:05Z",
        ] {
            let mut status = TaskStatus::new(TaskState::Completed);
            status.timestamp = Some(bad.into());
            let mut event = update(status);
            let err = stamp_status(&mut event).expect_err(bad);
            assert!(err.message.contains(bad), "{err}");
        }
    }

    /// Only the canonical shape is kept as written: a lower-case `t` or `z`
    /// is rewritten, as an offset is, so no binding serves another string.
    #[test]
    fn a_lower_case_timestamp_is_rewritten_and_a_pre_epoch_one_kept() {
        for (given, served) in [
            ("2026-01-02t03:04:05z", "2026-01-02T03:04:05.000Z"),
            ("2026-01-02T03:04:05z", "2026-01-02T03:04:05.000Z"),
            ("2026-01-02t03:04:05Z", "2026-01-02T03:04:05.000Z"),
            ("1969-07-20T20:17:00Z", "1969-07-20T20:17:00Z"),
            ("1969-07-20T21:17:00+01:00", "1969-07-20T20:17:00.000Z"),
        ] {
            let mut status = TaskStatus::new(TaskState::Completed);
            status.timestamp = Some(given.into());
            let mut event = update(status);
            stamp_status(&mut event).expect(given);
            assert_eq!(timestamp(&event), Some(served), "{given}");
        }
    }

    /// a2a.proto `Message`: "For server messages, `context_id` must be
    /// provided". An agent message on a status, or in a snapshot's history,
    /// gets the task's ids where it has none; ids it has are kept, and a
    /// user message is left as the client sent it.
    #[test]
    fn agent_messages_on_a_status_or_in_history_get_the_tasks_ids() {
        use a2a_protocol_types::message::{Message, Part};

        let mut status = TaskStatus::new(TaskState::InputRequired);
        status.message = Some(Message::agent("m1", vec![Part::text("which date?")]));
        let mut event = update(status);
        stamp_status(&mut event).expect("stamp");
        let StreamResponse::StatusUpdate(u) = &event else {
            unreachable!()
        };
        let m = u.status.message.as_ref().expect("message");
        assert_eq!(m.context_id, Some(ContextId::new("c")));
        assert_eq!(m.task_id, Some(TaskId::new("t")));

        let mut own = Message::agent("m2", vec![Part::text("x")]);
        own.context_id = Some(ContextId::new("given"));
        let user = Message::user_text("u1", "hi");
        let mut event = StreamResponse::Task(
            Task::new(
                TaskId::new("t"),
                ContextId::new("c"),
                TaskStatus::new(TaskState::Working),
            )
            .with_history(vec![user, own]),
        );
        stamp_status(&mut event).expect("stamp");
        let StreamResponse::Task(task) = &event else {
            unreachable!()
        };
        let history = task.history.as_ref().expect("history");
        assert_eq!(
            history[0].context_id, None,
            "a user message is the client's"
        );
        assert_eq!(
            history[1].context_id,
            Some(ContextId::new("given")),
            "kept as written"
        );
        assert_eq!(history[1].task_id, Some(TaskId::new("t")));
    }
}
