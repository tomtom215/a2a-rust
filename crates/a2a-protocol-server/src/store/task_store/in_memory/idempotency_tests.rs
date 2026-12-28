// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Unit tests for in-memory idempotency claims, leases, and deduplication.

use std::future::Future;
use std::pin::Pin;

use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::responses::TaskListResponse;

use super::*;
use std::sync::Arc;

const KEY: &str = "8f14e45fceea167a5a36dedd4bea2543";
const OTHER_KEY: &str = "0123456789abcdef0123456789abcdef";

#[tokio::test]
async fn the_default_store_supports_idempotency() {
    assert!(InMemoryTaskStore::new().supports_idempotency());
}

#[tokio::test]
async fn reading_a_key_names_its_holder_and_takes_nothing() {
    let store = InMemoryTaskStore::new();
    assert_eq!(
        store.idempotency_holder(KEY).await.unwrap(),
        None,
        "a free key has no holder"
    );
    // Reading did not claim it: a claim still finds it free.
    assert_eq!(
        store
            .claim_idempotency_key(KEY, &MessageId::new("m1"), &TaskId::new("t1"))
            .await
            .unwrap(),
        IdempotencyClaim::Claimed
    );
    assert_eq!(
        store.idempotency_holder(KEY).await.unwrap(),
        Some(IdempotencyHolder::new(MessageId::new("m1"), TaskId::new("t1")).with_pending(true)),
        "the holder is pending until committed"
    );
    assert!(
        store
            .commit_idempotency_key(KEY, &TaskId::new("t1"))
            .await
            .unwrap()
    );
    assert_eq!(
        store.idempotency_holder(KEY).await.unwrap(),
        Some(IdempotencyHolder::new(
            MessageId::new("m1"),
            TaskId::new("t1")
        )),
        "the holder is committed with the message and task it named"
    );
    assert_eq!(
        store.idempotency_holder(OTHER_KEY).await.unwrap(),
        None,
        "another key is not held"
    );
    store.release_idempotency_key(KEY).await.unwrap();
    assert_eq!(
        store.idempotency_holder(KEY).await.unwrap(),
        None,
        "a released key has no holder"
    );
}

#[tokio::test]
async fn a_free_key_is_claimed() {
    let store = InMemoryTaskStore::new();
    let claim = store
        .claim_idempotency_key(KEY, &MessageId::new("m1"), &TaskId::new("t1"))
        .await
        .unwrap();
    assert_eq!(claim, IdempotencyClaim::Claimed);
}

#[tokio::test]
async fn the_same_message_replays_to_the_first_task() {
    // The case the whole feature exists for: an ambiguous failure, then a
    // retry of the identical message.
    let store = InMemoryTaskStore::new();
    let msg = MessageId::new("m1");
    store
        .claim_idempotency_key(KEY, &msg, &TaskId::new("t1"))
        .await
        .unwrap();

    // The retry proposes a *different* task id, as a fresh send would.
    let claim = store
        .claim_idempotency_key(KEY, &msg, &TaskId::new("t2"))
        .await
        .unwrap();
    assert_eq!(claim, IdempotencyClaim::Replay(TaskId::new("t1")));
}

#[tokio::test]
async fn replaying_twice_still_names_the_first_task() {
    let store = InMemoryTaskStore::new();
    let msg = MessageId::new("m1");
    store
        .claim_idempotency_key(KEY, &msg, &TaskId::new("t1"))
        .await
        .unwrap();
    for attempt in ["t2", "t3", "t4"] {
        assert_eq!(
            store
                .claim_idempotency_key(KEY, &msg, &TaskId::new(attempt))
                .await
                .unwrap(),
            IdempotencyClaim::Replay(TaskId::new("t1")),
            "attempt {attempt} did not replay to the original"
        );
    }
}

#[tokio::test]
async fn a_different_message_on_the_same_key_conflicts() {
    // A reused key. Handing back t1 here would give the caller a result
    // for a message it did not just send.
    let store = InMemoryTaskStore::new();
    store
        .claim_idempotency_key(KEY, &MessageId::new("m1"), &TaskId::new("t1"))
        .await
        .unwrap();

    let claim = store
        .claim_idempotency_key(KEY, &MessageId::new("m2"), &TaskId::new("t2"))
        .await
        .unwrap();
    assert_eq!(
        claim,
        IdempotencyClaim::Conflict {
            held_by: MessageId::new("m1")
        }
    );
}

#[tokio::test]
async fn a_conflict_does_not_take_the_key_from_its_holder() {
    // The loser of a conflict must not overwrite the index, or the
    // original sender's own retry would then conflict too.
    let store = InMemoryTaskStore::new();
    let first = MessageId::new("m1");
    store
        .claim_idempotency_key(KEY, &first, &TaskId::new("t1"))
        .await
        .unwrap();
    store
        .claim_idempotency_key(KEY, &MessageId::new("m2"), &TaskId::new("t2"))
        .await
        .unwrap();

    assert_eq!(
        store
            .claim_idempotency_key(KEY, &first, &TaskId::new("t3"))
            .await
            .unwrap(),
        IdempotencyClaim::Replay(TaskId::new("t1"))
    );
}

#[tokio::test]
async fn distinct_keys_do_not_interfere() {
    let store = InMemoryTaskStore::new();
    assert_eq!(
        store
            .claim_idempotency_key(KEY, &MessageId::new("m1"), &TaskId::new("t1"))
            .await
            .unwrap(),
        IdempotencyClaim::Claimed
    );
    assert_eq!(
        store
            .claim_idempotency_key(OTHER_KEY, &MessageId::new("m2"), &TaskId::new("t2"))
            .await
            .unwrap(),
        IdempotencyClaim::Claimed
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn concurrent_claims_of_one_key_produce_exactly_one_winner() {
    // The guarantee the trait asks for, and the one that actually matters:
    // if two racing claims both saw the key free, the send would execute
    // twice and the feature would be worse than useless. 64 racers, one
    // key, distinct task ids.
    let store = Arc::new(InMemoryTaskStore::new());
    let msg = MessageId::new("m1");

    let mut handles = Vec::new();
    for i in 0..64 {
        let store = Arc::clone(&store);
        let msg = msg.clone();
        handles.push(tokio::spawn(async move {
            store
                .claim_idempotency_key(KEY, &msg, &TaskId::new(format!("t{i}")))
                .await
                .unwrap()
        }));
    }

    let mut claimed = Vec::new();
    let mut replays = 0;
    for h in handles {
        match h.await.unwrap() {
            IdempotencyClaim::Claimed => claimed.push(()),
            IdempotencyClaim::Replay(_) => replays += 1,
            IdempotencyClaim::Conflict { held_by } => {
                panic!("same message must never conflict with itself (held_by {held_by})")
            }
            other => panic!("one request cannot be answered {other:?}"),
        }
    }
    assert_eq!(claimed.len(), 1, "exactly one racer may claim the key");
    assert_eq!(replays, 63, "every other racer must observe a replay");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn concurrent_distinct_messages_leave_one_winner_and_the_rest_conflicting() {
    let store = Arc::new(InMemoryTaskStore::new());

    let mut handles = Vec::new();
    for i in 0..32 {
        let store = Arc::clone(&store);
        handles.push(tokio::spawn(async move {
            store
                .claim_idempotency_key(
                    KEY,
                    &MessageId::new(format!("m{i}")),
                    &TaskId::new(format!("t{i}")),
                )
                .await
                .unwrap()
        }));
    }

    let mut claimed = 0;
    let mut conflicts = 0;
    for h in handles {
        match h.await.unwrap() {
            IdempotencyClaim::Claimed => claimed += 1,
            IdempotencyClaim::Conflict { .. } => conflicts += 1,
            IdempotencyClaim::Replay(t) => {
                panic!("distinct messages must never replay each other (got {t})")
            }
            other => panic!("distinct messages cannot be answered {other:?}"),
        }
    }
    assert_eq!(claimed, 1);
    assert_eq!(conflicts, 31);
}

#[tokio::test]
async fn a_store_that_has_not_implemented_it_says_so_rather_than_allowing_the_send() {
    // The default trait bodies. A store that forgets to implement this
    // must not look like one that deduped.
    struct Unsupported;

    #[allow(clippy::manual_async_fn)]
    impl crate::store::TaskRepository for Unsupported {
        fn save<'a>(
            &'a self,
            _t: &'a Task,
        ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
            Box::pin(async { Ok(()) })
        }
        fn get<'a>(
            &'a self,
            _id: &'a TaskId,
        ) -> Pin<Box<dyn Future<Output = A2aResult<Option<Task>>> + Send + 'a>> {
            Box::pin(async { Ok(None) })
        }
        fn list<'a>(
            &'a self,
            _p: &'a ListTasksParams,
        ) -> Pin<Box<dyn Future<Output = A2aResult<TaskListResponse>> + Send + 'a>> {
            Box::pin(async { Ok(TaskListResponse::new(Vec::new())) })
        }
        fn insert_if_absent<'a>(
            &'a self,
            _t: &'a Task,
        ) -> Pin<Box<dyn Future<Output = A2aResult<bool>> + Send + 'a>> {
            Box::pin(async { Ok(true) })
        }
        fn delete<'a>(
            &'a self,
            _id: &'a TaskId,
        ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
            Box::pin(async { Ok(()) })
        }
    }

    impl TaskStore for Unsupported {}

    let store: &dyn TaskStore = &Unsupported;
    assert!(!store.supports_idempotency());
    assert!(store.idempotency_store().is_none());
}

/// Regression test for `AUD-P1-28`: `with_idempotency_pending_lease(Duration::MAX)`
/// must not let `now.checked_add(Duration::MAX)` evaluate to `None` (the
/// committed sentinel) and falsely mark an uncommitted claim as committed.
#[tokio::test]
async fn pending_lease_duration_max_remains_pending_not_committed() {
    let store = InMemoryTaskStore::new().with_idempotency_pending_lease(std::time::Duration::MAX);
    let key = "max-lease-key";
    let msg = MessageId::new("m1");
    let task = TaskId::new("t1");
    assert_eq!(
        store
            .claim_idempotency_key(key, &msg, &task)
            .await
            .expect("initial claim"),
        IdempotencyClaim::Claimed
    );
    let holder = store
        .idempotency_holder(key)
        .await
        .expect("lookup")
        .expect("holder present");
    assert!(
        holder.pending,
        "Duration::MAX pending lease must stay pending=true, not fall back to committed (None)"
    );
}
