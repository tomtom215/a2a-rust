// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Unit tests for in-memory artifact delta application.

use super::*;
use a2a_protocol_types::artifact::Artifact;
use a2a_protocol_types::message::Part;
use a2a_protocol_types::task::{ContextId, TaskState, TaskStatus};

fn task_with(id: &str, artifacts: Option<Vec<Artifact>>) -> Task {
    {
        let mut built = Task::new(
            TaskId::new(id),
            ContextId::new("ctx"),
            TaskStatus::new(TaskState::Working),
        );
        built.artifacts = artifacts;
        built
    }
}

fn artifact(id: &str, parts: usize) -> Artifact {
    Artifact::new(
        id,
        (0..parts).map(|i| Part::text(format!("p{i}"))).collect(),
    )
}

// ── apply_delta's accept/reject decision ─────────────────────────────────
//
// The tests above compare a delta-driven store against a `save`-driven one
// and require them to agree. That catches a delta which *corrupts*, but not
// one which merely *declines*: returning `false` makes the caller fall back
// to a full replace, which writes the same bytes. Both stores still agree,
// so the assertion holds while the fast path silently stops being used.
//
// Mutation testing found seven survivors on exactly those guards. These call
// `apply_delta` directly and assert the boolean, which is the only thing the
// mutants change.

/// The append guard accepts precisely the well-formed case and rejects each
/// way of being ill-formed, one at a time.
#[test]
fn append_delta_accepts_only_a_well_formed_append() {
    let base = || task_with("t", Some(vec![artifact("a", 2)]));

    // Well-formed: stored has 2 parts, incoming has 3, count is 1.
    let mut stored = base();
    let mut incoming = task_with("t", Some(vec![artifact("a", 3)]));
    assert!(
        apply_delta(
            &mut stored,
            &incoming,
            ArtifactDelta::AppendedParts { index: 0, count: 1 }
        ),
        "a delta whose arithmetic checks out must be applied, not declined"
    );
    assert_eq!(
        stored.artifacts.as_ref().expect("artifacts")[0].parts.len(),
        3
    );

    // Different artifact id at the same index: not the same artifact.
    let mut stored = base();
    incoming = task_with("t", Some(vec![artifact("other", 3)]));
    assert!(
        !apply_delta(
            &mut stored,
            &incoming,
            ArtifactDelta::AppendedParts { index: 0, count: 1 }
        ),
        "a delta for a different artifact id must be declined"
    );

    // count larger than the incoming artifact holds.
    let mut stored = base();
    incoming = task_with("t", Some(vec![artifact("a", 3)]));
    assert!(
        !apply_delta(
            &mut stored,
            &incoming,
            ArtifactDelta::AppendedParts { index: 0, count: 4 }
        ),
        "a delta claiming more parts than the incoming artifact holds must be declined"
    );

    // The arithmetic must balance: stored + count == incoming.
    let mut stored = base();
    incoming = task_with("t", Some(vec![artifact("a", 5)]));
    assert!(
        !apply_delta(
            &mut stored,
            &incoming,
            ArtifactDelta::AppendedParts { index: 0, count: 1 }
        ),
        "2 stored + 1 appended is not 5 incoming, so the delta must be declined"
    );

    // Note what is *not* asserted: `count == incoming.parts.len()`, the
    // whole-artifact append. Reaching it needs a stored artifact with zero
    // parts, which `Artifact::new` rejects as invalid per the A2A spec, so
    // the case cannot arise here. The SQLite and Postgres guards do see it
    // — they run before anything is stored — and both cover it.
}

/// The push guard accepts only a push landing exactly at the end of what is
/// stored, with the incoming vector exactly one longer.
#[test]
fn push_delta_accepts_only_an_append_at_the_end() {
    // Well-formed: stored holds 1, incoming holds 2, pushing index 1.
    let mut stored = task_with("t", Some(vec![artifact("a", 1)]));
    let incoming = task_with("t", Some(vec![artifact("a", 1), artifact("b", 1)]));
    assert!(
        apply_delta(&mut stored, &incoming, ArtifactDelta::Pushed { index: 1 }),
        "a push landing at the end must be applied"
    );
    assert_eq!(stored.artifacts.as_ref().expect("artifacts").len(), 2);

    // Index does not match where the stored vector ends.
    let mut stored = task_with("t", Some(vec![artifact("a", 1)]));
    assert!(
        !apply_delta(&mut stored, &incoming, ArtifactDelta::Pushed { index: 0 }),
        "a push at an index that is not the stored end must be declined"
    );

    // Incoming is not exactly one longer than the index.
    let mut stored = task_with("t", Some(vec![artifact("a", 1)]));
    let too_long = task_with(
        "t",
        Some(vec![artifact("a", 1), artifact("b", 1), artifact("c", 1)]),
    );
    assert!(
        !apply_delta(&mut stored, &too_long, ArtifactDelta::Pushed { index: 1 }),
        "a push whose incoming vector holds more than index + 1 must be declined"
    );

    // The first artifact of an empty task is a push at index 0.
    let mut stored = task_with("t", Some(Vec::new()));
    let first = task_with("t", Some(vec![artifact("a", 1)]));
    assert!(
        apply_delta(&mut stored, &first, ArtifactDelta::Pushed { index: 0 }),
        "the first artifact is pushed at index 0 and must be applied"
    );
}

/// Streams 200 appends into one artifact through both paths and requires
/// the stores to agree at every step — the LLM token-streaming shape.
#[tokio::test]
async fn appending_matches_full_save_at_every_step() {
    let delta_store = InMemoryTaskStore::new();
    let save_store = InMemoryTaskStore::new();

    let mut task = task_with("t", Some(vec![artifact("a", 1)]));
    delta_store.save(&task).await.unwrap();
    save_store.save(&task).await.unwrap();

    for i in 0..200 {
        let arts = task.artifacts.as_mut().unwrap();
        arts[0].parts.push(Part::text(format!("chunk{i}")));

        delta_store
            .save_artifact_delta(&task, ArtifactDelta::AppendedParts { index: 0, count: 1 })
            .await
            .unwrap();
        save_store.save(&task).await.unwrap();

        let id = TaskId::new("t");
        assert_eq!(
            delta_store.get(&id).await.unwrap(),
            save_store.get(&id).await.unwrap(),
            "diverged after {i} appends"
        );
    }
}

/// The distinct-artifact shape: each event pushes a new artifact.
#[tokio::test]
async fn pushing_matches_full_save_at_every_step() {
    let delta_store = InMemoryTaskStore::new();
    let save_store = InMemoryTaskStore::new();

    let mut task = task_with("t", Some(vec![]));
    delta_store.save(&task).await.unwrap();
    save_store.save(&task).await.unwrap();

    for i in 0..100 {
        let arts = task.artifacts.as_mut().unwrap();
        arts.push(artifact(&format!("a{i}"), 2));
        let index = arts.len() - 1;

        delta_store
            .save_artifact_delta(&task, ArtifactDelta::Pushed { index })
            .await
            .unwrap();
        save_store.save(&task).await.unwrap();

        let id = TaskId::new("t");
        assert_eq!(
            delta_store.get(&id).await.unwrap(),
            save_store.get(&id).await.unwrap(),
            "diverged after {i} pushes"
        );
    }
}

/// A delta for a task the store has never seen must still persist it.
#[tokio::test]
async fn absent_task_falls_back_to_full_save() {
    let store = InMemoryTaskStore::new();
    let task = task_with("never-saved", Some(vec![artifact("a", 3)]));

    store
        .save_artifact_delta(&task, ArtifactDelta::Pushed { index: 0 })
        .await
        .unwrap();

    assert_eq!(
        store.get(&TaskId::new("never-saved")).await.unwrap(),
        Some(task)
    );
}

/// A delta naming an artifact that is not where it claims must not be
/// applied blindly; the fallback has to leave the store correct anyway.
#[tokio::test]
async fn mismatched_index_falls_back_and_stays_correct() {
    let store = InMemoryTaskStore::new();
    let mut task = task_with("t", Some(vec![artifact("a", 1)]));
    store.save(&task).await.unwrap();

    // Grow the artifact, then describe the change as happening somewhere
    // it did not.
    task.artifacts.as_mut().unwrap()[0]
        .parts
        .push(Part::text("new"));
    store
        .save_artifact_delta(&task, ArtifactDelta::AppendedParts { index: 7, count: 1 })
        .await
        .unwrap();

    assert_eq!(store.get(&TaskId::new("t")).await.unwrap(), Some(task));
}

/// A wrong `count` must be rejected rather than copying the wrong tail.
#[tokio::test]
async fn wrong_count_falls_back_and_stays_correct() {
    let store = InMemoryTaskStore::new();
    let mut task = task_with("t", Some(vec![artifact("a", 2)]));
    store.save(&task).await.unwrap();

    task.artifacts.as_mut().unwrap()[0]
        .parts
        .push(Part::text("one-more"));
    // One part was appended; claim three.
    store
        .save_artifact_delta(&task, ArtifactDelta::AppendedParts { index: 0, count: 3 })
        .await
        .unwrap();

    assert_eq!(store.get(&TaskId::new("t")).await.unwrap(), Some(task));
}

/// The delta path must not disturb list ordering, which keys off the
/// status timestamp rather than the write.
#[tokio::test]
async fn delta_preserves_list_position() {
    let store = InMemoryTaskStore::new();
    let older = task_with("older", Some(vec![artifact("a", 1)]));
    let newer = task_with("newer", None);
    store.save(&older).await.unwrap();
    store.save(&newer).await.unwrap();

    let before: Vec<_> = store
        .list(&ListTasksParams::default())
        .await
        .unwrap()
        .tasks
        .iter()
        .map(|t| t.id.clone())
        .collect();

    let mut grown = older.clone();
    grown.artifacts.as_mut().unwrap()[0]
        .parts
        .push(Part::text("more"));
    store
        .save_artifact_delta(&grown, ArtifactDelta::AppendedParts { index: 0, count: 1 })
        .await
        .unwrap();

    let after: Vec<_> = store
        .list(&ListTasksParams::default())
        .await
        .unwrap()
        .tasks
        .iter()
        .map(|t| t.id.clone())
        .collect();

    assert_eq!(before, after, "appending an artifact reordered the list");
}

/// An artifact delta paces the TTL sweep exactly as a save does.
///
/// `should_evict` advances a write counter, and the TTL pass fires every
/// `eviction_interval` writes. The comment this test retired reasoned that
/// an in-place delta adds no entry, so eviction has nothing to reconsider.
/// That holds for the capacity bound and not for the TTL one: expiry is
/// driven by elapsed time, not by growth, so a stream that only appends
/// parts to tasks already in the store still ages every other task in it.
#[tokio::test]
async fn an_artifact_delta_still_paces_the_eviction_sweep() {
    use std::time::Duration;

    let store = InMemoryTaskStore::with_config(TaskStoreConfig {
        max_capacity: None,
        task_ttl: Some(Duration::from_millis(1)),
        parked_task_ttl: None,
        eviction_interval: 1,
        max_page_size: 100,
        max_events_per_task: Some(8),
        idempotency_key_ttl: None,
        max_idempotency_keys: None,
        max_held_events_factor: None,
    });

    let mut expired = task_with("expired", None);
    expired.status = TaskStatus::new(TaskState::Completed);
    store
        .save(&expired)
        .await
        .expect("seed the task that should be swept");
    let streaming = task_with("streaming", Some(vec![artifact("a", 2)]));
    store
        .save(&streaming)
        .await
        .expect("seed the task the stream appends to");

    tokio::time::sleep(Duration::from_millis(10)).await;

    // The only write from here on is an artifact delta. If it does not
    // pace the sweep, nothing ever collects the expired task.
    let grown = task_with("streaming", Some(vec![artifact("a", 3)]));
    store
        .save_artifact_delta(&grown, ArtifactDelta::AppendedParts { index: 0, count: 1 })
        .await
        .expect("delta");
    // The sweep runs outside the write lock, so give it a turn.
    tokio::time::sleep(Duration::from_millis(50)).await;

    assert!(
        store
            .get(&TaskId::new("expired"))
            .await
            .expect("get")
            .is_none(),
        "an artifact delta must advance the eviction counter as a save \
         does; the expired terminal task is still here, so it did not"
    );
    assert!(
        store
            .get(&TaskId::new("streaming"))
            .await
            .expect("get")
            .is_some(),
        "the sweep must take the expired task and leave the one the \
         stream is still appending to"
    );
}
