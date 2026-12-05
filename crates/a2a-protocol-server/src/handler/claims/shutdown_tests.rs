// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Shutdown's release against a turn that is releasing its own claim.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};

use super::super::{Held, TurnClaim};
use crate::builder::RequestHandlerBuilder;
use crate::store::InMemoryTurnClaims;
use crate::{EventEmitter, agent_executor};

struct Idle;
agent_executor!(Idle, |ctx, queue| async {
    EventEmitter::new(ctx, queue)
        .status(TaskState::Completed)
        .await
});

/// A turn whose task is stored ended drops its claim (its executor and its
/// event consumer are done), which hands the release to a spawned task, and
/// shutdown releases the handler's claims before that task has run: the
/// claim is the turn's own and is being let go, so the task is free once
/// shutdown returns. Before, shutdown still found the claim among the held
/// ones, took it for a turn that may owe its ending, and left the task
/// claimed: kept behind the ended task by a store that decides in one step,
/// or marked owed by one that cannot (this store). A process exiting after
/// `shutdown` never ran the turn's own release, so the task stayed claimed
/// for the time to live (seen in CI as
/// `sqlite_a_cancel_taken_as_its_replica_shuts_down_still_logs_the_end_and_frees_the_task`).
/// One thread, so nothing the drop spawns runs before shutdown starts.
#[tokio::test(flavor = "current_thread")]
async fn shutdown_lets_a_turn_s_own_release_finish_before_it_keeps_anything() {
    let handler = RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_turn_claims(InMemoryTurnClaims::new())
        .build()
        .expect("handler builds");
    let task = Task::new(
        TaskId::new("t"),
        ContextId::new("ctx"),
        TaskStatus::with_timestamp(TaskState::Canceled),
    );
    handler.task_store.save(&task).await.expect("save");
    let claims = Arc::clone(handler.turn_claims.as_ref().expect("claims"));
    let ttl = Duration::from_secs(15);
    assert!(
        claims
            .store
            .claim("", "t", &claims.owner, "tok", ttl)
            .await
            .expect("claim")
    );
    claims.held().insert(
        "tok".to_owned(),
        Held {
            task_id: TaskId::new("t"),
            partition: String::new(),
            cancel: None,
            turn: None,
            fresh_at: tokio::time::Instant::now(),
            lapsed: false,
        },
    );

    drop(TurnClaim {
        claims: Arc::clone(&claims),
        token: "tok".to_owned(),
        keep: AtomicBool::new(false),
    });
    handler.release_turn_claims(Duration::from_secs(5)).await;

    assert!(
        claims
            .store
            .claim("", "t", "probe", "probe-tok", ttl)
            .await
            .expect("claim"),
        "the task is still claimed once shutdown has released the handler's claims"
    );
}
