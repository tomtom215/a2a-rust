<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Executor helpers

Writing `AgentExecutor` by hand means a `Box::pin` around every body and a
`task_id.clone()` / `context_id.clone()` in every event. This page covers the
three shortcuts the server crate ships for that: `boxed_future`, the
`agent_executor!` macro, and `EventEmitter`.

## `boxed_future` helper

Wraps an async block into the required `Pin<Box<dyn Future>>`:

```rust
# use std::future::Future;
# use std::pin::Pin;
# use a2a_protocol_sdk::prelude::*;
use a2a_protocol_server::executor_helpers::boxed_future;
# struct MyAgent;
# impl AgentExecutor for MyAgent {

fn execute<'a>(&'a self, ctx: &'a RequestContext, queue: &'a dyn EventQueueWriter)
    -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>>
{
    boxed_future(async move {
        // Your logic here — no Box::pin wrapper needed!
        Ok(())
    })
}
# }
```
## `agent_executor!` macro

Generates the full `AgentExecutor` impl from a closure-like syntax:

```rust
use a2a_protocol_server::agent_executor;

struct EchoAgent;
struct CancelableAgent;

// Simple form (execute only)
agent_executor!(EchoAgent, |ctx, queue| async {
    Ok(())
});

// With cancel handler
agent_executor!(CancelableAgent,
    execute: |ctx, queue| async { Ok(()) },
    cancel: |ctx, queue| async { Ok(()) }
);
```

## `EventEmitter` helper

Eliminates the repetitive `task_id.clone()` / `context_id.clone()` in every event:

```rust
# use a2a_protocol_sdk::prelude::*;
use a2a_protocol_server::executor_helpers::EventEmitter;

struct MyAgent;

agent_executor!(MyAgent, |ctx, queue| async {
    let emit = EventEmitter::new(ctx, queue);

    emit.status(TaskState::Working).await?;
    emit.text_artifact("result", "done").await?;

    if emit.is_cancelled() {
        emit.status(TaskState::Canceled).await?;
        return Ok(());
    }

    emit.status(TaskState::Completed).await?;
    Ok(())
});
```

For a one-shot agent that answers in a single call, `complete_with_text` emits a
complete text artifact (with a fresh UUID) followed by `Completed`. For streamed
multi-chunk artifacts, `artifact_chunk` pairs parts with a named
`ArtifactChunk` (`whole`, `first`, `append`, or `last`) instead of two
positional `Option<bool>` arguments:

```rust
# use a2a_protocol_sdk::prelude::*;
use a2a_protocol_server::executor_helpers::{ArtifactChunk, EventEmitter};

# async fn stream_reply(ctx: &RequestContext, queue: &dyn EventQueueWriter) -> A2aResult<()> {
let emit = EventEmitter::new(ctx, queue);
emit.status(TaskState::Working).await?;
emit.artifact_chunk("story", vec![Part::text("Once upon")], ArtifactChunk::first()).await?;
emit.artifact_chunk("story", vec![Part::text(" a time.")], ArtifactChunk::last()).await?;
emit.status(TaskState::Completed).await
# }
```

| Method | Description |
|--------|-------------|
| `status(TaskState)` | Emit a status update event |
| `complete_with_text(text)` | Emit one complete text artifact (fresh UUID) and the terminal `Completed` status |
| `complete_with(parts)` | Emit one complete artifact carrying `parts` and the terminal `Completed` status |
| `text_artifact(id, text)` | Emit a complete single-text-part artifact under `id` |
| `artifact_chunk(id, parts, ArtifactChunk)` | Emit a chunked artifact update using `ArtifactChunk::{whole, first, append, last}` |
| `artifact(id, parts, append, last_chunk)` | Wire-faithful form when you need an explicit `append: Some(false)` or omitted `lastChunk` |
| `fail(FailureClass, reason)` | Emit the terminal `Failed` status, with the reason and a failure class a caller can branch on |
| `auth_required(explanation)` | Park the task at `AUTH_REQUIRED` with the explanation as its status message (spec §7.6.1) |
| `wait_for_auth_or_yield(credential)` | Wait on an out-of-band credential while remaining open to follow-up `SendMessage` continuations or cancellation; returns `AuthWaitOutcome::{Authorized(T), ContinuationRequested, Cancelled}` |
| `relay_auth_required(&status)` | Pass a downstream agent's `AUTH_REQUIRED` on as this task's own, with its explanation (§7.6.2) |
| `request_approval(request, question)` | Park the task at `INPUT_REQUIRED` asking a person to approve an action |
| `is_cancelled()` | Check if the task was cancelled |

What the queue does with each event the emitter writes, and what it refuses,
is on [Writing events](./event-queue.md).
