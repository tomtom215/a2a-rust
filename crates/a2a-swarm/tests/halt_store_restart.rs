// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Restart persistence test for `SqliteHaltStore`: a process built again on
//! the same SQLite halt store starts halted before its first poll interval.

#![cfg(feature = "sqlite")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use std::sync::Arc;
use std::time::Duration;

use a2a_protocol_server::error::ServerError;
use a2a_protocol_server::{
    EventEmitter, HaltScope, RequestHandler, RequestHandlerBuilder, SendMessageResult,
    agent_executor,
};
use a2a_protocol_types::message::Message;
use a2a_protocol_types::params::MessageSendParams;
use a2a_protocol_types::responses::SendMessageResponse;
use a2a_protocol_types::task::TaskState;
use a2a_swarm::SqliteHaltStore;

struct Sleeper;
agent_executor!(Sleeper, |ctx, queue| async {
    EventEmitter::new(ctx, queue)
        .status(TaskState::Working)
        .await?;
    ctx.cancellation_token.cancelled().await;
    Ok(())
});

async fn start(h: &RequestHandler) -> Result<String, ServerError> {
    let mut params = MessageSendParams::new(Message::user_text(
        format!("msg-{}", uuid::Uuid::new_v4()),
        "work",
    ));
    params.configuration =
        serde_json::from_value(serde_json::json!({ "returnImmediately": true })).ok();
    match h.on_send_message(params, false, None).await? {
        SendMessageResult::Response(SendMessageResponse::Task(t)) => Ok(t.id.0),
        other => panic!("unexpected send result: {other:?}"),
    }
}

#[tokio::test]
async fn a_restarted_process_comes_back_halted() {
    let dir = std::env::temp_dir().join(format!(
        "a2a-halt-restart-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let url = format!("sqlite://{}?mode=rwc", dir.join("halts.db").display());
    let first = Arc::new(
        RequestHandlerBuilder::new(Sleeper)
            .without_agent_card()
            .with_halt_store(SqliteHaltStore::new(&url).await.unwrap())
            .with_halt_poll_interval(Duration::from_millis(50))
            .build()
            .unwrap(),
    );
    assert_eq!(
        first
            .halt(HaltScope::All, "oncall", "before restart")
            .await
            .persisted,
        Some(true)
    );
    drop(first);

    let restarted = Arc::new(
        RequestHandlerBuilder::new(Sleeper)
            .without_agent_card()
            .with_halt_store(SqliteHaltStore::new(&url).await.unwrap())
            .with_halt_poll_interval(Duration::from_secs(3600))
            .build()
            .unwrap(),
    );
    match start(&restarted).await {
        Err(ServerError::Halted(reason)) => assert!(reason.contains("before restart"), "{reason}"),
        other => panic!("expected Halted, got {other:?}"),
    }
    drop(restarted);
    let _ = std::fs::remove_dir_all(&dir);
}
