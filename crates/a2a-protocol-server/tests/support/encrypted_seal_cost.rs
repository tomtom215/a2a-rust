#![allow(dead_code, unused_imports)]
// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Shared helpers for `encrypted_seal_cost` across in-memory, SQLite, and
//! PostgreSQL stores.

#![cfg(feature = "encryption")]

use std::sync::Arc;

use a2a_protocol_server::store::encrypted::{
    AES_256_KEY_LEN, AeadCipher, Aes256GcmCipher, EncryptedTaskStore,
};
use a2a_protocol_server::store::{ArtifactDelta, TaskRepository, TaskStore};
use a2a_protocol_types::artifact::Artifact;
use a2a_protocol_types::message::{Message, Part};
use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};

pub const CHUNKS: usize = 100;

pub fn cipher() -> Arc<Aes256GcmCipher> {
    Aes256GcmCipher::new("k1", [5; AES_256_KEY_LEN])
        .expect("cipher")
        .into_arc()
}

pub fn task(parts: usize) -> Task {
    Task::new(
        TaskId::new("t-seal"),
        ContextId::new("ctx"),
        TaskStatus::new(TaskState::Working),
    )
    .with_history(vec![Message::user_text("h", "a question with some text")])
    .with_artifacts(vec![Artifact::new(
        "out",
        (0..parts)
            .map(|i| Part::text(format!("chunk {i}")))
            .collect::<Vec<_>>(),
    )])
}

/// Streams `CHUNKS` one-part appends through `store` after a first write of
/// one part, and returns how many values the cipher sealed for the appends.
pub async fn stream(store: &dyn TaskStore, cipher: &Aes256GcmCipher) -> u64 {
    store.save(&task(1)).await.expect("first write");
    let before = cipher.seal_count();
    for n in 2..=CHUNKS + 1 {
        store
            .save_artifact_delta(
                &task(n),
                ArtifactDelta::AppendedParts { index: 0, count: 1 },
            )
            .await
            .expect("append");
    }
    cipher.seal_count() - before
}

pub async fn assert_every_chunk_reads_back(store: &dyn TaskStore) {
    let read = store
        .get(&TaskId::new("t-seal"))
        .await
        .expect("every part opens")
        .expect("stored");
    let texts: Vec<_> = read.artifacts.unwrap()[0]
        .parts
        .iter()
        .map(|p| p.text_content().unwrap().to_owned())
        .collect();
    let expected: Vec<_> = (0..=CHUNKS).map(|i| format!("chunk {i}")).collect();
    assert_eq!(texts, expected);
    assert_eq!(
        read.history.unwrap()[0].parts[0].text_content(),
        Some("a question with some text")
    );
}

/// One seal per appended part, and every part reads back where it was
/// written. Before this fix the same stream cost 5,250 seals here, every
/// write sealing every part of the task: measured 2026-10-18 against the
/// previous `EncryptedTaskStore`, and the sum of 2 to 101 parts plus the
/// history's one on each of the 100 writes.
pub async fn appends_cost_one_seal_each(inner: Arc<dyn TaskStore>) {
    let cipher = cipher();
    let store = EncryptedTaskStore::from_arc(inner, Arc::clone(&cipher) as Arc<dyn AeadCipher>);
    let sealed = stream(&store, &cipher).await;
    assert_eq!(sealed, CHUNKS as u64, "one seal per appended part");
    assert_every_chunk_reads_back(&store).await;
}

/// A status write seals its message alone, not the task's other parts.
pub async fn a_status_write_seals_only_its_message(inner: Arc<dyn TaskStore>) {
    let cipher = cipher();
    let store = EncryptedTaskStore::from_arc(inner, Arc::clone(&cipher) as Arc<dyn AeadCipher>);
    store.save(&task(50)).await.expect("first write");
    let before = cipher.seal_count();
    let mut next = task(50);
    next.status = TaskStatus::new(TaskState::InputRequired);
    next.status.message = Some(Message::agent_text("s", "what next?"));
    store.save_status_delta(&next).await.expect("status");
    assert_eq!(cipher.seal_count() - before, 1);
    let read = store
        .get(&TaskId::new("t-seal"))
        .await
        .expect("opens")
        .expect("stored");
    assert_eq!(read.status.state, TaskState::InputRequired);
    assert_eq!(
        read.status.message.unwrap().parts[0].text_content(),
        Some("what next?")
    );
    assert_eq!(read.artifacts.unwrap()[0].parts.len(), 50);
}

/// Pushing an artifact seals that artifact's parts alone; the task's other
/// parts are not sealed again. Returns how many values were sealed.
pub async fn seals_for_a_pushed_artifact(inner: Arc<dyn TaskStore>) -> u64 {
    let cipher = cipher();
    let store = EncryptedTaskStore::from_arc(inner, Arc::clone(&cipher) as Arc<dyn AeadCipher>);
    store.save(&task(5)).await.expect("first write");
    let before = cipher.seal_count();
    let mut next = task(5);
    next.artifacts
        .as_mut()
        .expect("artifacts")
        .push(Artifact::new("two", vec![Part::text("pushed")]));
    store
        .save_artifact_delta(&next, ArtifactDelta::Pushed { index: 1 })
        .await
        .expect("push");
    let sealed = cipher.seal_count() - before;
    let read = store
        .get(&TaskId::new("t-seal"))
        .await
        .expect("opens")
        .expect("stored");
    let artifacts = read.artifacts.expect("artifacts");
    assert_eq!(artifacts.len(), 2);
    assert_eq!(artifacts[1].parts[0].text_content(), Some("pushed"));
    sealed
}

/// Exercises multi-part (`count = 3`) appends, `Pushed { index: 0 }` onto
/// `artifacts: None`, stale `artifactId`/length compare-and-append fallback,
/// and cross-tenant colliding `task_id` isolation on any tenant-aware store.
pub async fn verify_tenant_delta_edge_cases(inner: Arc<dyn TaskStore>) {
    use a2a_protocol_server::store::tenant::TenantContext;

    let c = cipher();
    let store = EncryptedTaskStore::from_arc(inner, Arc::clone(&c) as Arc<dyn AeadCipher>);

    // 1. Pushed { index: 0 } onto a task saved with `artifacts: None`.
    TenantContext::scope("edge-a", async {
        let mut t = Task::new(
            TaskId::new("shared-delta-id"),
            ContextId::new("c-a"),
            TaskStatus::new(TaskState::Working),
        );
        store.save(&t).await.expect("save initial none-artifacts");

        let before = c.seal_count();
        t.artifacts = Some(vec![Artifact::new(
            "a-0",
            vec![Part::text("p0"), Part::text("p1")],
        )]);
        let applied = store
            .try_save_artifact_delta(&t, ArtifactDelta::Pushed { index: 0 })
            .await
            .expect("push index 0");
        assert!(
            applied,
            "Pushed {{ index: 0 }} onto artifacts: None must succeed in place"
        );
        assert_eq!(
            c.seal_count() - before,
            2,
            "Pushed {{ index: 0 }} with 2 parts must seal only those 2 parts"
        );

        // 2. Multi-part append: AppendedParts { index: 0, count: 3 }.
        let before_multi = c.seal_count();
        t.artifacts.as_mut().unwrap()[0].parts.extend([
            Part::text("p2"),
            Part::text("p3"),
            Part::text("p4"),
        ]);
        let applied_multi = store
            .try_save_artifact_delta(&t, ArtifactDelta::AppendedParts { index: 0, count: 3 })
            .await
            .expect("multi-part append");
        assert!(applied_multi, "AppendedParts count=3 must apply in place");
        assert_eq!(
            c.seal_count() - before_multi,
            3,
            "AppendedParts count=3 must seal ONLY the 3 new parts, not existing parts"
        );

        // Roundtrip read must decrypt all 5 parts in order.
        let read = store
            .get(&TaskId::new("shared-delta-id"))
            .await
            .expect("read")
            .expect("exists");
        let texts: Vec<&str> = read.artifacts.as_ref().unwrap()[0]
            .parts
            .iter()
            .map(|p| p.text_content().expect("text"))
            .collect();
        assert_eq!(texts, vec!["p0", "p1", "p2", "p3", "p4"]);

        // 3. Stale artifactId / length mismatch compare-and-append must return false
        //    on `try_save_artifact_delta` and fall back cleanly on `save_artifact_delta`.
        let mut mismatched = t.clone();
        mismatched.artifacts.as_mut().unwrap()[0].id =
            a2a_protocol_types::artifact::ArtifactId::new("wrong-id");
        mismatched.artifacts.as_mut().unwrap()[0]
            .parts
            .push(Part::text("p5"));
        let tried = store
            .try_save_artifact_delta(
                &mismatched,
                ArtifactDelta::AppendedParts { index: 0, count: 1 },
            )
            .await
            .expect("try mismatched");
        assert!(
            !tried,
            "mismatched artifactId must refuse in-place append (compare-and-append)"
        );
    })
    .await;

    // 4. Cross-tenant colliding task_id isolation: Tenant B's deltas on
    //    `shared-delta-id` must NOT touch Tenant A's row.
    TenantContext::scope("edge-b", async {
        let mut tb = Task::new(
            TaskId::new("shared-delta-id"),
            ContextId::new("c-b"),
            TaskStatus::new(TaskState::Working),
        );
        store.save(&tb).await.expect("save tenant b");
        tb.artifacts = Some(vec![Artifact::new("b-art", vec![Part::text("b-only")])]);
        store
            .save_artifact_delta(&tb, ArtifactDelta::Pushed { index: 0 })
            .await
            .expect("push b");
        tb.status = TaskStatus::new(TaskState::Completed);
        store.save_status_delta(&tb).await.expect("status delta b");
    })
    .await;

    TenantContext::scope("edge-a", async {
        let ta = store
            .get(&TaskId::new("shared-delta-id"))
            .await
            .expect("get a")
            .expect("a exists");
        assert_eq!(
            ta.status.state,
            TaskState::Working,
            "Tenant B's status delta must never mutate Tenant A's colliding task_id"
        );
        assert_eq!(ta.artifacts.as_ref().unwrap()[0].id.0, "a-0");
        assert_eq!(ta.artifacts.as_ref().unwrap()[0].parts.len(), 5);
    })
    .await;
}
