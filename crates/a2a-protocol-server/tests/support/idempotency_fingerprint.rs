// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Shared contract helpers for `idempotency_fingerprint` across in-memory,
//! SQLite, and PostgreSQL stores.

use std::sync::Arc;

use a2a_protocol_server::store::tenant::TenantContext;
use a2a_protocol_server::store::{IdempotencyClaim, RequestFingerprint, TaskStore};
use a2a_protocol_types::message::MessageId;
use a2a_protocol_types::task::TaskId;

pub const KEY: &str = "8f14e45fceea167a5a36dedd4bea2543";
pub const A: RequestFingerprint = RequestFingerprint::from_bytes([0xa; 32]);
pub const B: RequestFingerprint = RequestFingerprint::from_bytes([0xb; 32]);

pub async fn claim(
    store: &dyn TaskStore,
    message: &str,
    task: &str,
    fingerprint: &RequestFingerprint,
) -> IdempotencyClaim {
    store
        .idempotency_store()
        .expect("idempotency")
        .claim_idempotency_key_for(
            KEY,
            &MessageId::new(message),
            &TaskId::new(task),
            fingerprint,
        )
        .await
        .expect("the claim is answered")
}

/// The answers one store gives a claimed key.
pub async fn binds(store: &dyn TaskStore) {
    assert!(store.supports_idempotency() && store.binds_request_content());
    assert_eq!(
        claim(store, "m1", "t1", &A).await,
        IdempotencyClaim::Claimed
    );
    let holder = store
        .idempotency_store()
        .expect("idempotency")
        .idempotency_holder(KEY)
        .await
        .unwrap()
        .expect("held");
    assert_eq!(holder.fingerprint, Some(A), "kept with the key");
    assert_eq!(
        claim(store, "m1", "t2", &A).await,
        IdempotencyClaim::Replay(TaskId::new("t1")),
        "the same request is a retry, whatever task it proposed"
    );
    assert_eq!(
        claim(store, "m1", "t2", &B).await,
        IdempotencyClaim::Changed {
            held_by: MessageId::new("m1"),
            task: TaskId::new("t1"),
        },
        "the same message id for another request"
    );
    assert_eq!(
        claim(store, "m2", "t3", &A).await,
        IdempotencyClaim::Conflict {
            held_by: MessageId::new("m1"),
        },
        "another message id, whatever the fingerprint"
    );
    let after = store
        .idempotency_store()
        .expect("idempotency")
        .idempotency_holder(KEY)
        .await
        .unwrap()
        .expect("held");
    assert_eq!(after, holder, "no answer moved the key");
    store
        .idempotency_store()
        .expect("idempotency")
        .release_idempotency_key(KEY)
        .await
        .unwrap();
}

/// A key claimed without a fingerprint answers by message identity alone.
async fn unbound_key(store: &dyn TaskStore) {
    store
        .idempotency_store()
        .expect("idempotency")
        .claim_idempotency_key(KEY, &MessageId::new("m1"), &TaskId::new("t1"))
        .await
        .unwrap();
    let holder = store
        .idempotency_store()
        .expect("idempotency")
        .idempotency_holder(KEY)
        .await
        .unwrap()
        .expect("held");
    assert_eq!(holder.fingerprint, None);
    assert_eq!(
        claim(store, "m1", "t2", &B).await,
        IdempotencyClaim::Replay(TaskId::new("t1"))
    );
    assert_eq!(
        claim(store, "m2", "t2", &B).await,
        IdempotencyClaim::Conflict {
            held_by: MessageId::new("m1"),
        }
    );
    assert_eq!(
        store
            .idempotency_store()
            .expect("idempotency")
            .idempotency_holder(KEY)
            .await
            .unwrap()
            .expect("held"),
        holder,
        "never rebound: a later claim writes no fingerprint onto the key"
    );
    store
        .idempotency_store()
        .expect("idempotency")
        .release_idempotency_key(KEY)
        .await
        .unwrap();
}

/// Racing claims of one key by one message id, alternating two fingerprints.
async fn racing(store: Arc<dyn TaskStore>) {
    const RACERS: usize = 24;
    let start = Arc::new(tokio::sync::Barrier::new(RACERS));
    let mut racers = Vec::new();
    for i in 0..RACERS {
        let (store, start) = (Arc::clone(&store), Arc::clone(&start));
        let fingerprint = if i % 2 == 0 { A } else { B };
        racers.push(tokio::spawn(TenantContext::scope(
            TenantContext::current(),
            async move {
                start.wait().await;
                let answer = claim(&*store, "m1", &format!("t{i}"), &fingerprint).await;
                (fingerprint, answer)
            },
        )));
    }
    let mut answers = Vec::new();
    for racer in racers {
        answers.push(racer.await.expect("the racer ends"));
    }
    let winners: Vec<_> = answers
        .iter()
        .filter(|(_, a)| *a == IdempotencyClaim::Claimed)
        .collect();
    assert_eq!(winners.len(), 1, "{answers:?}");
    let won_with = winners[0].0;
    let holder = store
        .idempotency_store()
        .expect("idempotency")
        .idempotency_holder(KEY)
        .await
        .unwrap()
        .expect("held");
    assert_eq!(
        holder.fingerprint,
        Some(won_with),
        "the winner's fingerprint is kept"
    );
    for (fingerprint, answer) in &answers {
        match answer {
            IdempotencyClaim::Claimed => {}
            IdempotencyClaim::Replay(task) => {
                assert_eq!(*fingerprint, won_with, "{answers:?}");
                assert_eq!(*task, holder.task_id);
            }
            IdempotencyClaim::Changed { held_by, task } => {
                assert_ne!(*fingerprint, won_with, "{answers:?}");
                assert_eq!((held_by, task), (&holder.message_id, &holder.task_id));
            }
            other => panic!("one message id cannot be answered {other:?}"),
        }
    }
    store
        .idempotency_store()
        .expect("idempotency")
        .release_idempotency_key(KEY)
        .await
        .unwrap();
}

pub async fn contract(store: Arc<dyn TaskStore>) {
    binds(&*store).await;
    unbound_key(&*store).await;
    racing(Arc::clone(&store)).await;
}
