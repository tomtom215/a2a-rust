// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Shared helper for `artifact_append_metadata` across in-memory, SQLite, and
//! PostgreSQL stores.

use std::sync::Arc;

use a2a_protocol_server::builder::RequestHandlerBuilder;
use a2a_protocol_server::handler::{RequestHandler, SendMessageResult};
use a2a_protocol_server::store::TaskStore;
use a2a_protocol_server::streaming::EventQueueReader;
use a2a_protocol_server::{EventEmitter, agent_executor};
use a2a_protocol_types::artifact::Artifact;
use a2a_protocol_types::events::{StreamResponse, TaskArtifactUpdateEvent};
use a2a_protocol_types::message::{Message, Part};
use a2a_protocol_types::params::{MessageSendParams, TaskQueryParams};
use a2a_protocol_types::responses::SendMessageResponse;
use a2a_protocol_types::task::TaskState;
use serde_json::json;

/// One artifact in two chunks, each carrying metadata: the first `{"a": 1,
/// "b": 1}`, the second, appended, `{"b": 2, "c": 3}`.
struct Chunked;
agent_executor!(Chunked, |ctx, queue| async {
    let chunk = |parts: &str, metadata: serde_json::Value, append: Option<bool>, last: bool| {
        let mut artifact = Artifact::new("report", vec![Part::text(parts)]);
        artifact.metadata = Some(metadata);
        StreamResponse::ArtifactUpdate({
            let mut built =
                TaskArtifactUpdateEvent::new(ctx.task_id.clone(), ctx.context_id.clone(), artifact)
                    .with_last_chunk(last);
            built.append = append;
            built
        })
    };
    queue
        .write(chunk("one", json!({"a": 1, "b": 1}), None, false))
        .await?;
    queue
        .write(chunk("two", json!({"b": 2, "c": 3}), Some(true), true))
        .await?;
    EventEmitter::new(ctx, queue)
        .status(TaskState::Completed)
        .await
});

fn handler(store: Arc<dyn TaskStore>) -> RequestHandler {
    RequestHandlerBuilder::new(Chunked)
        .without_agent_card()
        .with_task_store_arc(store)
        .build()
        .expect("handler")
}

/// Sends one message, blocking (the sync collector stores the events) or
/// streaming (the background processor does), and returns the task id.
async fn send(handler: &RequestHandler, streaming: bool) -> String {
    let params = MessageSendParams::new(Message::user_text("m-1", "go"));
    match handler.on_send_message(params, streaming, None).await {
        Ok(SendMessageResult::Response(SendMessageResponse::Task(task))) => task.id.0,
        Ok(SendMessageResult::Stream(mut reader)) => {
            let mut id = None;
            while let Some(frame) = reader.read().await {
                match frame.expect("a frame").event {
                    StreamResponse::Task(t) => id = Some(t.id.0),
                    StreamResponse::ArtifactUpdate(u) => id = Some(u.task_id.0),
                    _ => {}
                }
            }
            id.expect("the stream names its task")
        }
        other => panic!("unexpected {:?}", other.map(|_| ())),
    }
}

/// The artifact as `GetTask` reads it back, after the background processor
/// has stored the last event.
async fn stored(handler: &RequestHandler, id: &str) -> Artifact {
    for _ in 0..200 {
        let task = handler
            .on_get_task(TaskQueryParams::new(id.to_owned()), None)
            .await
            .expect("get");
        if task.status.state == TaskState::Completed {
            return task.artifacts.expect("artifacts").remove(0);
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the task never completed in the store");
}

pub async fn keeps_appended_metadata(store: Arc<dyn TaskStore>) {
    for streaming in [false, true] {
        let h = handler(Arc::clone(&store));
        let id = send(&h, streaming).await;
        let artifact = stored(&h, &id).await;
        assert_eq!(artifact.parts.len(), 2, "streaming={streaming}");
        assert_eq!(
            artifact.metadata,
            Some(json!({"a": 1, "b": 2, "c": 3})),
            "streaming={streaming}: the second chunk's metadata is merged and kept"
        );
    }
}
