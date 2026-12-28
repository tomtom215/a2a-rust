// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Shared helpers for `artifact_compare_and_append` across in-memory, SQLite,
//! and PostgreSQL stores.

use a2a_protocol_server::store::{ArtifactDelta, TaskStore};
use a2a_protocol_types::artifact::Artifact;
use a2a_protocol_types::message::Part;
use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};

fn task(artifacts: Vec<Artifact>) -> Task {
    Task::new(
        TaskId::new("t-cas"),
        ContextId::new("ctx"),
        TaskStatus::new(TaskState::Working),
    )
    .with_artifacts(artifacts)
}

fn parts(texts: &[&str]) -> Vec<Part> {
    texts.iter().map(|t| Part::text(*t)).collect()
}

pub fn texts(task: &Task) -> Vec<Vec<String>> {
    task.artifacts
        .iter()
        .flatten()
        .map(|a| {
            a.parts
                .iter()
                .map(|p| p.text_content().unwrap_or("<sealed>").to_owned())
                .collect()
        })
        .collect()
}

/// B appends a part after A did, from a snapshot that has not seen A's.
pub async fn stale_part_append(a: &dyn TaskStore, b: &dyn TaskStore) {
    a.save(&task(vec![Artifact::new("art", parts(&["p0"]))]))
        .await
        .expect("seed");
    a.save_artifact_delta(
        &task(vec![Artifact::new("art", parts(&["p0", "a1"]))]),
        ArtifactDelta::AppendedParts { index: 0, count: 1 },
    )
    .await
    .expect("A appends");
    b.save_artifact_delta(
        &task(vec![Artifact::new("art", parts(&["p0", "b1"]))]),
        ArtifactDelta::AppendedParts { index: 0, count: 1 },
    )
    .await
    .expect("B appends");
}

/// A replaces the artifact at index 0 with another of the same length; B,
/// whose snapshot still holds the old one, appends a part to it. The length
/// matches, so only the artifact id tells the two apart.
pub async fn append_to_a_replaced_artifact(a: &dyn TaskStore, b: &dyn TaskStore) {
    a.save(&task(vec![Artifact::new("art", parts(&["p0"]))]))
        .await
        .expect("seed");
    a.save(&task(vec![Artifact::new("other", parts(&["x"]))]))
        .await
        .expect("A replaces");
    b.save_artifact_delta(
        &task(vec![Artifact::new("art", parts(&["p0", "b1"]))]),
        ArtifactDelta::AppendedParts { index: 0, count: 1 },
    )
    .await
    .expect("B appends");
}

pub fn ids_and_texts(task: &Task) -> (Vec<String>, Vec<Vec<String>>) {
    (
        task.artifacts
            .iter()
            .flatten()
            .map(|a| a.id.0.clone())
            .collect(),
        texts(task),
    )
}

/// B pushes a second artifact after A did, from a snapshot with one.
pub async fn stale_push(a: &dyn TaskStore, b: &dyn TaskStore) {
    let first = Artifact::new("first", parts(&["f"]));
    a.save(&task(vec![first.clone()])).await.expect("seed");
    a.save_artifact_delta(
        &task(vec![first.clone(), Artifact::new("from-a", parts(&["a"]))]),
        ArtifactDelta::Pushed { index: 1 },
    )
    .await
    .expect("A pushes");
    b.save_artifact_delta(
        &task(vec![first, Artifact::new("from-b", parts(&["b"]))]),
        ArtifactDelta::Pushed { index: 1 },
    )
    .await
    .expect("B pushes");
}
