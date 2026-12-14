// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Shared contract helpers for `terminal_state_store` across in-memory,
//! SQLite, and PostgreSQL stores.

use std::sync::Arc;

use a2a_protocol_server::store::{ArtifactDelta, TaskStore, TerminalStateConflict};
use a2a_protocol_types::artifact::{Artifact, ArtifactId};
use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::message::{Message, MessageId, MessageRole, Part};
use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};

fn artifact(id: &str, parts: usize) -> Artifact {
    Artifact::new(
        ArtifactId::new(id),
        (0..parts)
            .map(|i| Part::text(format!("{id}-{i}")))
            .collect(),
    )
}

fn task(id: &str, state: TaskState, artifacts: Vec<Artifact>) -> Task {
    Task::new(
        TaskId::new(id),
        ContextId::new("ctx"),
        TaskStatus::new(state),
    )
    .with_artifacts(artifacts)
}

fn message(id: &str) -> Message {
    Message::new(
        MessageId::new(id),
        MessageRole::User,
        vec![Part::text("late")],
    )
}

/// Asserts `result` is the refusal of `attempted` over `stored`.
fn assert_refused(result: A2aResult<()>, stored: TaskState, attempted: TaskState, what: &str) {
    let err = result.expect_err(what);
    let conflict = TerminalStateConflict::from_error(&err)
        .unwrap_or_else(|| panic!("{what}: refused with the wrong error: {err:?}"));
    assert_eq!(conflict.stored, stored, "{what}");
    assert_eq!(conflict.attempted, attempted, "{what}");
}

/// The whole contract, against one store.
pub async fn terminal_is_sticky(store: &dyn TaskStore) {
    let id = TaskId::new("t-sticky");
    let stored = task("t-sticky", TaskState::Canceled, vec![artifact("a0", 1)]);
    store.save(&stored).await.expect("seed");

    let working = |artifacts| task("t-sticky", TaskState::Working, artifacts);

    assert_refused(
        store.save(&working(vec![artifact("a0", 1)])).await,
        TaskState::Canceled,
        TaskState::Working,
        "save of a running state",
    );
    assert_refused(
        store
            .save(&task("t-sticky", TaskState::Completed, vec![]))
            .await,
        TaskState::Canceled,
        TaskState::Completed,
        "save of another terminal state",
    );
    assert_refused(
        store
            .save_status_delta(&task("t-sticky", TaskState::Completed, vec![]))
            .await,
        TaskState::Canceled,
        TaskState::Completed,
        "status delta",
    );
    assert_refused(
        store
            .save_artifact_delta(
                &working(vec![artifact("a0", 2)]),
                ArtifactDelta::AppendedParts { index: 0, count: 1 },
            )
            .await,
        TaskState::Canceled,
        TaskState::Working,
        "artifact delta: one appended part",
    );
    assert_refused(
        store
            .save_artifact_delta(
                &working(vec![artifact("a0", 3)]),
                ArtifactDelta::AppendedParts { index: 0, count: 2 },
            )
            .await,
        TaskState::Canceled,
        TaskState::Working,
        "artifact delta: several appended parts",
    );
    assert_refused(
        store
            .save_artifact_delta(
                &working(vec![artifact("a0", 1), artifact("a1", 1)]),
                ArtifactDelta::Pushed { index: 1 },
            )
            .await,
        TaskState::Canceled,
        TaskState::Working,
        "artifact delta: pushed artifact",
    );
    assert_refused(
        store
            .save_appending_history(
                &working(vec![]),
                &[message("m-late")],
                a2a_protocol_server::store::HistoryLimit::new(16, usize::MAX),
            )
            .await,
        TaskState::Canceled,
        TaskState::Working,
        "history append",
    );

    let after = store.get(&id).await.expect("get").expect("still stored");
    assert_eq!(after.status.state, TaskState::Canceled, "the state held");
    let artifacts = after.artifacts.expect("artifacts kept");
    assert_eq!(artifacts.len(), 1, "no refused artifact landed");
    assert_eq!(artifacts[0].parts.len(), 1, "no refused part landed");
    assert!(
        after.history.unwrap_or_default().is_empty(),
        "no refused message landed"
    );

    let mut again = task("t-sticky", TaskState::Canceled, vec![artifact("a0", 1)]);
    again.metadata = Some(serde_json::json!({"rewritten": true}));
    store.save(&again).await.expect("same-state save");
    store
        .save_status_delta(&again)
        .await
        .expect("same-state status delta");
    let after = store.get(&id).await.expect("get").expect("stored");
    assert_eq!(after.metadata, again.metadata, "the same-state save landed");
}

/// The interrupted states are not terminal, and must stay writable: a
/// continuation moves `InputRequired` back to `Working`.
pub async fn interrupted_is_not_sticky(store: &dyn TaskStore) {
    let parked = task("t-parked", TaskState::InputRequired, vec![]);
    store.save(&parked).await.expect("seed");
    store
        .save_status_delta(&task("t-parked", TaskState::Working, vec![]))
        .await
        .expect("InputRequired -> Working by delta");
    store
        .save(&task("t-parked", TaskState::AuthRequired, vec![]))
        .await
        .expect("Working -> AuthRequired by save");
    store
        .save(&task("t-parked", TaskState::Completed, vec![]))
        .await
        .expect("AuthRequired -> Completed by save");
    let stored = store
        .get(&TaskId::new("t-parked"))
        .await
        .expect("get")
        .expect("stored");
    assert_eq!(stored.status.state, TaskState::Completed);
}

/// Racing writers: exactly one terminal state wins, and every refused writer
/// is told which.
pub async fn racing_terminal_writers_agree(store: Arc<dyn TaskStore>) {
    const ROUNDS: usize = 20;
    for round in 0..ROUNDS {
        let id = format!("t-race-{round}");
        store
            .save(&task(&id, TaskState::Working, vec![]))
            .await
            .expect("seed");
        let mut writers = Vec::new();
        for i in 0..8 {
            let store = Arc::clone(&store);
            let id = id.clone();
            let state = if i % 2 == 0 {
                TaskState::Canceled
            } else {
                TaskState::Completed
            };
            writers.push(tokio::spawn(async move {
                let t = task(&id, state, vec![]);
                let result = if i % 4 < 2 {
                    store.save_status_delta(&t).await
                } else {
                    store.save(&t).await
                };
                (state, result)
            }));
        }
        let mut outcomes = Vec::new();
        for w in writers {
            outcomes.push(w.await.expect("writer joins"));
        }
        let final_state = store
            .get(&TaskId::new(&id))
            .await
            .expect("get")
            .expect("stored")
            .status
            .state;
        for (state, result) in outcomes {
            match result {
                Ok(()) => assert_eq!(
                    state, final_state,
                    "round {round}: a write of {state} was accepted but the task ended {final_state}"
                ),
                Err(e) => {
                    let conflict = TerminalStateConflict::from_error(&e)
                        .unwrap_or_else(|| panic!("round {round}: unexpected error {e:?}"));
                    assert_eq!(conflict.stored, final_state, "round {round}");
                }
            }
        }
    }
}
