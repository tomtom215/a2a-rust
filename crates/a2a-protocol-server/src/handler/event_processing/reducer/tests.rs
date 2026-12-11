// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Pure unit tests for [`TaskReducer`].

use a2a_protocol_types::artifact::Artifact;
use a2a_protocol_types::events::{StreamResponse, TaskArtifactUpdateEvent, TaskStatusUpdateEvent};
use a2a_protocol_types::message::{Message, MessageId, MessageRole, Part};
use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};

use super::*;

fn sample_task(state: TaskState) -> Task {
    Task::new(
        TaskId::new("t1"),
        ContextId::new("c1"),
        TaskStatus::new(state),
    )
}

fn reducer() -> TaskReducer {
    TaskReducer::new(ReducerLimits {
        max_artifacts_per_task: 2,
        max_parts_per_artifact: 3,
    })
}

#[test]
fn reducer_valid_status_transition_and_undo() {
    let mut task = sample_task(TaskState::Submitted);
    let event = StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
        TaskId::new("t1"),
        ContextId::new("c1"),
        TaskStatus::new(TaskState::Working),
    ));
    let (effects, undo) = reducer().apply_with_undo(&mut task, &event);
    assert_eq!(task.status.state, TaskState::Working);
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::Persist(PersistOp::StatusDelta { .. })))
    );
    assert!(effects.iter().any(|e| matches!(e, Effect::SignalPersisted)));
    assert!(effects.iter().any(|e| matches!(e, Effect::MarkTaskShaped)));
    undo.revert(&mut task);
    assert_eq!(task.status.state, TaskState::Submitted);
}

#[test]
fn reducer_artifact_push_append_replace_caps_and_undo() {
    let mut task = sample_task(TaskState::Working);
    let r = reducer();

    let push = StreamResponse::ArtifactUpdate(TaskArtifactUpdateEvent::new(
        TaskId::new("t1"),
        ContextId::new("c1"),
        Artifact::new("a1", vec![Part::text("one")]),
    ));
    let (effects, _) = r.apply_with_undo(&mut task, &push);
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::Persist(PersistOp::ArtifactDelta {
            delta: ArtifactDelta::Pushed { index: 0 },
            ..
        })
    )));

    let mut append_ev = TaskArtifactUpdateEvent::new(
        TaskId::new("t1"),
        ContextId::new("c1"),
        Artifact::new("a1", vec![Part::text("two")]),
    );
    append_ev.append = Some(true);
    let (effects, undo) = r.apply_with_undo(&mut task, &StreamResponse::ArtifactUpdate(append_ev));
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::Persist(PersistOp::ArtifactDelta {
            delta: ArtifactDelta::AppendedParts { index: 0, count: 1 },
            ..
        })
    )));
    assert_eq!(task.artifacts.as_ref().unwrap()[0].parts.len(), 2);
    undo.revert(&mut task);
    assert_eq!(task.artifacts.as_ref().unwrap()[0].parts.len(), 1);
}

#[test]
fn reducer_terminal_repeat_and_conflict_are_distinct() {
    let mut task = sample_task(TaskState::Completed);
    let repeat = StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
        TaskId::new("t1"),
        ContextId::new("c1"),
        TaskStatus::new(TaskState::Completed),
    ));
    let repeat_effects = reducer().apply(&mut task, &repeat);
    assert!(matches!(
        repeat_effects.as_slice(),
        [Effect::TerminalRepeat {
            state: TaskState::Completed
        }]
    ));
    let conflict = StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
        TaskId::new("t1"),
        ContextId::new("c1"),
        TaskStatus::new(TaskState::Canceled),
    ));
    let conflict_effects = reducer().apply(&mut task, &conflict);
    assert!(matches!(
        conflict_effects.as_slice(),
        [Effect::AlreadyTerminalConflict {
            stored: TaskState::Completed,
            attempted: TaskState::Canceled,
        }]
    ));
}

#[test]
fn reducer_message_history_append_and_undo() {
    let mut task = sample_task(TaskState::Working);
    let msg = Message::new(
        MessageId::new("m1"),
        MessageRole::Agent,
        vec![Part::text("hi")],
    );
    let (effects, undo) = reducer().apply_with_undo(&mut task, &StreamResponse::Message(msg));
    assert_eq!(task.history.as_ref().map(Vec::len), Some(1));
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::RecordDirectMessage))
    );
    undo.revert(&mut task);
    assert!(task.history.is_none());
}
