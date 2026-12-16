<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Common patterns

Most executors are variations on a handful of shapes. This page covers the
standard working-artifact-completed sequence, reporting failure, holding
state, and bounding how long a run may take. Pausing for input or
authorization, and cancellation, are on
[Input, authorization and cancellation](#input-authorization-and-cancellation).

## The standard three-event pattern

Most executors follow this structure:

```rust
# use a2a_protocol_sdk::prelude::*;
# async fn do_work(_: &Message) -> A2aResult<String> { Ok(String::new()) }
struct MyAgent;

agent_executor!(MyAgent, |ctx, queue| async {
    let emit = EventEmitter::new(ctx, queue);

    // 1. Working
    emit.status(TaskState::Working).await?;

    // 2. Produce results
    let result = do_work(&ctx.message).await?;
    emit.artifact("result", vec![Part::text(result)], None, Some(true)).await?;

    // 3. Completed
    emit.status(TaskState::Completed).await?;

    Ok(())
});
```
## Error handling

If your executor encounters an error, transition to `Failed` with a descriptive message. `EventEmitter::fail` writes that status, and records a failure class a caller can branch on — `Transient` for "retry me", `Internal` for a fault here:

```rust
# use a2a_protocol_sdk::prelude::*;
# async fn do_work(_: &Message) -> Result<String, std::io::Error> { Ok(String::new()) }
use a2a_protocol_sdk::extensions::failure::FailureClass;

struct MyAgent;

agent_executor!(MyAgent, |ctx, queue| async {
    let emit = EventEmitter::new(ctx, queue);
    emit.status(TaskState::Working).await?;

    match do_work(&ctx.message).await {
        Ok(result) => {
            emit.artifact("result", vec![Part::text(result)], None, Some(true)).await?;
            emit.status(TaskState::Completed).await?;
        }
        Err(e) => {
            emit.fail(FailureClass::Internal, format!("Error: {e}")).await?;
        }
    }

    Ok(())
});
```

Returning `Err` also ends the task `Failed`; the class is then inferred from
its code, which can only say `InvalidRequest` or `Internal`, unless the error
carries one recorded with `a2a_protocol_extensions::failure::set_error_class`.

What the caller reads depends on the code. An error of any code but
`InternalError` is the executor's message to its caller, and its text is
the task's status message. An `A2aError::internal`'s text is withheld: the
caller reads `internal error (reference 3f9c0a1b2d4e)`, and the text is
logged under that reference with the task id (feature `tracing`). That text
is whatever the failure wrote, often a URL with its API key, a database's
table names or a downstream agent's address, and every later `GetTask`
returns it. What `emit.fail` writes is sent as written: it is what you chose
to tell the caller. `RequestHandlerBuilder::expose_internal_errors()` sends
internal errors' text too, for development or an agent whose callers are its
operators. The same rule holds for an internal error a store, an
interceptor or a database returns to any call; the SDK's own messages (an
executor's deadline, a refused configuration) are sent as written.

## Executor with state

Executors can hold state — database connections, model handles, configuration:

```rust
# use std::future::Future;
# use std::pin::Pin;
# use std::sync::Arc;
# use a2a_protocol_sdk::prelude::*;
# struct Model;
# impl Model { async fn generate(&self, _: &str, _: usize) -> A2aResult<String> { Ok(String::new()) } }
# struct DatabasePool;
struct LlmExecutor {
    model: Arc<Model>,
    db: Arc<DatabasePool>,
    max_tokens: usize,
}

impl AgentExecutor for LlmExecutor {
    fn execute<'a>(
        &'a self,
        ctx: &'a RequestContext,
        queue: &'a dyn EventQueueWriter,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            // Access self.model, self.db, self.max_tokens
            let input = ctx.message.text().unwrap_or_default();
            let response = self.model.generate(input, self.max_tokens).await?;
            // ...
            Ok(())
        })
    }
}
```
Because the trait requires `Send + Sync + 'static`, the executor must be safe to share across threads. Use `Arc` for shared state.

## Executor timeout

The builder can set a timeout that kills hung executors:

```rust
# fn card() -> a2a_protocol_types::agent_card::AgentCard {
#     use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
#     AgentCard::new("my-agent", "1.0.0", AgentInterface::jsonrpc("http://localhost:3000"))
#         .with_description("An example agent")
#         .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]))
#         .with_capabilities(AgentCapabilities::none().with_streaming(true))
# }
# use a2a_protocol_sdk::prelude::*;
# fn f(my_executor: impl AgentExecutor) -> ServerResult<RequestHandler> {
use std::time::Duration;

RequestHandlerBuilder::new(my_executor)
    .with_agent_card(card())
    .with_executor_timeout(Duration::from_secs(300))  // 5 minutes
    .build()
# }
```
The default is one hour. If the executor doesn't complete within the timeout, the task transitions to `Failed` automatically, with the failure class `BudgetExhausted`: the same call would hit the same bound.


## Input, authorization and cancellation

A task does not have to run straight through. This page covers the three ways
it stops part-way: asking the client for more input (`INPUT_REQUIRED`),
asking for a credential (`AUTH_REQUIRED`), and being cancelled.

### Requesting more input

When the agent needs clarification:

```rust
# use a2a_protocol_sdk::prelude::*;
# async fn f(ctx: &RequestContext, queue: &dyn EventQueueWriter) -> A2aResult<()> {
let question = Message::new(
    MessageId::new(uuid::Uuid::new_v4().to_string()),
    MessageRole::Agent,
    vec![Part::text("Which format would you like: PDF or HTML?")],
);
queue.write(StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
    ctx.task_id.clone(),
    ctx.context_id.clone(),
    TaskStatus::new(TaskState::InputRequired).with_message(question),
))).await?;
# Ok(())
# }
```

The client continues the task by sending another message with the same
`taskId` (and `contextId`). A message that names only the `contextId` starts a
new task in that context and leaves this one waiting for input.

### Asking for authorization in the task

When the agent needs a credential it does not have, spec §7.6.1 has it park
the task at `AUTH_REQUIRED` with a message saying what to authorize, and
take the credential out of band. `auth_required` handles the state transition
and explanation. From there, an executor can return immediately and resume when
the client sends its next message, **or** keep the active stream open while
awaiting an out-of-band credential callback on the same run: the stream stays
open across `AUTH_REQUIRED` until the task ends, and after a blocking send
(which answers at `AUTH_REQUIRED`) anything the executor emits next is still
persisted so a client polling `GetTask` sees the task finish.

To keep the stream open for an out-of-band credential **and** still accept a
follow-up `SendMessage` targeting the parked task (as spec §7.6.1 expects),
call `EventEmitter::wait_for_auth_or_yield(credential)` (or observe
`ctx.continuation_requested()` directly). It races the credential future
against both cancellation and incoming continuations, returning an
`AuthWaitOutcome<T>`:

- `AuthWaitOutcome::Authorized(value)` — the out-of-band credential arrived
  first; transition back to `Working` and continue on the open stream.
- `AuthWaitOutcome::ContinuationRequested` — a client sent a follow-up
  `SendMessage` while parked; return `Ok(())` without writing a terminal state
  so the handler admits the continuation turn immediately.
- `AuthWaitOutcome::Cancelled` — the task's cancellation token fired while
  waiting.

```rust
# use a2a_protocol_sdk::prelude::*;
use a2a_protocol_server::executor_helpers::{AuthWaitOutcome, EventEmitter};
# async fn wait_for_oauth_callback() -> String { String::new() }
# async fn run_with_callback(ctx: &RequestContext, queue: &dyn EventQueueWriter) -> A2aResult<()> {

let emit = EventEmitter::new(ctx, queue);
emit.auth_required("Connect your calendar at https://cal.example/connect").await?;

match emit.wait_for_auth_or_yield(wait_for_oauth_callback()).await {
    AuthWaitOutcome::Authorized(_token) => {
        emit.status(TaskState::Working).await?;
        emit.complete_with_text("Calendar synced.").await
    }
    AuthWaitOutcome::ContinuationRequested => Ok(()),
    AuthWaitOutcome::Cancelled => emit.status(TaskState::Canceled).await,
}
# }
```

If an executor stays running across `AUTH_REQUIRED` *without* observing
`continuation_requested` (or `wait_for_auth_or_yield`), a follow-up message
waits up to `HandlerLimits::executor_drain_timeout` (5 s by default) for the
run to exit and is then refused with `UnsupportedOperation` ("already being
processed"). When you do not need to hold the stream open for an out-of-band
callback, simply return after `auth_required` and handle the continuation on
the next turn:

```rust
# use a2a_protocol_sdk::prelude::*;
use a2a_protocol_server::executor_helpers::EventEmitter;

struct Calendar;

agent_executor!(Calendar, |ctx, queue| async {
    let emit = EventEmitter::new(ctx, queue);
    if ctx.http_header("x-calendar-grant").is_none() {
        return emit
            .auth_required("Connect your calendar at https://cal.example/connect, then resend")
            .await;
    }
    emit.status(TaskState::Completed).await
});
```

On the client side, `A2aClient::follow_task(id, poll_every)` follows such a
task, by subscription when the agent can stream and by polling when it cannot
(spec §7.6.2). A subscription that is cut is reopened from the last event id
under a `ResumePolicy` (five attempts by default; `TaskFollow::with_resume`
sets it), and when that does not work, or the task has ended meanwhile,
following goes on by polling, so a follow ends when the task does.

### Supporting cancellation

Every executor supports cancellation without writing anything. By the time
`cancel` runs, the handler has cancelled the running task's
`cancellation_token` (the one in `execute`'s `ctx`), which a running `execute`
should observe (`EventEmitter::is_cancelled`), and the default `cancel` emits
the terminal `Canceled` status. The `ctx` passed to `cancel` is a separate
context for the cancel call; its token is not that one.

Override `cancel` when the task holds something that must be released:

```rust
# use std::future::Future;
# use std::pin::Pin;
use std::collections::HashSet;
use std::sync::Mutex;
# use a2a_protocol_sdk::prelude::*;

struct GpuAgent {
    // Tasks holding a GPU slot.
    reserved: Mutex<HashSet<TaskId>>,
}

impl AgentExecutor for GpuAgent {
#     fn execute<'a>(&'a self, _: &'a RequestContext, _: &'a dyn EventQueueWriter)
#         -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> { Box::pin(async { Ok(()) }) }
    fn cancel<'a>(
        &'a self,
        ctx: &'a RequestContext,
        queue: &'a dyn EventQueueWriter,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            // Release what the task holds...
            if let Ok(mut reserved) = self.reserved.lock() {
                reserved.remove(&ctx.task_id);
            }
            // ...then do what the default does: tell subscribers.
            EventEmitter::new(ctx, queue).status(TaskState::Canceled).await
        })
    }
}
```

The last line is optional. After a hook that returns `Ok` without writing a
terminal state, the handler writes `Canceled` itself, so the task's open
streams end on it either way.
