// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Shared helper for `retried_statements`: every write a turn's event consumer
//! makes again, run once and twice on twin tasks.

use a2a_protocol_server::store::{ArtifactDelta, TaskStore};
use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};

fn task(id: &str, state: TaskState, artifacts: serde_json::Value) -> Task {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "contextId": "c-twins",
        "status": { "state": state },
        "artifacts": artifacts,
    }))
    .expect("task parses")
}

fn status_event(id: &str, state: TaskState) -> StreamResponse {
    StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
        TaskId::new(id),
        ContextId::new("c-twins"),
        TaskStatus::new(state),
    ))
}

/// What the store holds for `id`, with `id` blanked so twins compare equal.
async fn held(store: &dyn TaskStore, id: &str) -> (serde_json::Value, Vec<(u64, String)>) {
    let row = store
        .get(&TaskId::new(id))
        .await
        .expect("get")
        .map(|t| serde_json::to_string(&t).expect("json").replace(id, "TWIN"));
    let log = store
        .event_log()
        .expect("event log")
        .read_events(&TaskId::new(id), 0, 100)
        .await
        .expect("read log")
        .into_iter()
        .map(|e| {
            (
                e.seq,
                serde_json::to_string(&e.event)
                    .expect("json")
                    .replace(id, "TWIN"),
            )
        })
        .collect();
    (serde_json::json!(row), log)
}

/// Runs `op` once on the `once` twin and twice on the `twice` twin, and
/// asserts both answers and both stores agree.
macro_rules! once_and_twice {
    ($store:expr, $what:literal, |$id:ident| $op:expr) => {{
        let once = {
            let $id = "t-once";
            $op.await
        };
        let twice = {
            let $id = "t-twice";
            let _first = $op.await;
            $op.await
        };
        assert_eq!(
            format!("{once:?}").replace("t-once", "TWIN"),
            format!("{twice:?}").replace("t-twice", "TWIN"),
            "{}: run twice, the second run answered differently",
            $what
        );
        assert_eq!(
            held($store, "t-once").await,
            held($store, "t-twice").await,
            "{}: run twice, the store holds something one run does not leave",
            $what
        );
    }};
}

/// Every write a turn's event consumer makes again (`TaskStore`'s "Writes
/// the handler makes again"), each run once and twice on `s`.
pub async fn every_write_twice(s: &dyn TaskStore) {
    once_and_twice!(s, "save (insert)", |id| s.save(&task(
        id,
        TaskState::Submitted,
        serde_json::json!(null)
    )));
    once_and_twice!(s, "save (update)", |id| s.save(&task(
        id,
        TaskState::Working,
        serde_json::json!(null)
    )));
    once_and_twice!(s, "save_status_delta", |id| s.save_status_delta(&task(
        id,
        TaskState::InputRequired,
        serde_json::json!(null)
    )));
    for seq in 1..=3 {
        once_and_twice!(s, "append_event", |id| s
            .event_log()
            .expect("event log")
            .append_event(
                &TaskId::new(id),
                seq,
                &status_event(id, TaskState::Working)
            ));
    }
    let one_artifact = serde_json::json!([{ "artifactId": "a", "parts": [{ "text": "p0" }] }]);
    once_and_twice!(s, "save_artifact_delta (pushed)", |id| s
        .save_artifact_delta(
            &task(id, TaskState::InputRequired, one_artifact.clone()),
            ArtifactDelta::Pushed { index: 0 }
        ));
    let two_parts = serde_json::json!([{
        "artifactId": "a", "parts": [{ "text": "p0" }, { "text": "p1" }]
    }]);
    once_and_twice!(s, "save_artifact_delta (appended parts)", |id| s
        .save_artifact_delta(
            &task(id, TaskState::InputRequired, two_parts.clone()),
            ArtifactDelta::AppendedParts { index: 0, count: 1 }
        ));
    once_and_twice!(s, "save (terminal)", |id| s.save(&task(
        id,
        TaskState::Completed,
        two_parts.clone()
    )));
    once_and_twice!(s, "delete", |id| s.delete(&TaskId::new(id)));
}
