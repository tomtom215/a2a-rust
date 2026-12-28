<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Helpers, RequestContext & EventQueue

Ergonomic macros, request metadata access, and event-queue emission primitives for implementing `AgentExecutor`.

## Executor helpers

Writing `AgentExecutor` by hand means a `Box::pin` around every body and a
`task_id.clone()` / `context_id.clone()` in every event. This page covers the
three shortcuts the server crate ships for that: `boxed_future`, the
`agent_executor!` macro, and `EventEmitter`.

### `boxed_future` helper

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
### `agent_executor!` macro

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

### `EventEmitter` helper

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
is on [Writing events](#writing-events).

## RequestContext

Every call to `execute` and `cancel` gets a `RequestContext`: the message, the
task it belongs to, the caller's budget and approval, and what the transport
learned about the caller. This page lists what it carries and how to read the
caller's identity and tenant from it.

### Fields and accessors

The `RequestContext` provides information about the incoming request:

| Field | Type | Description |
|-------|------|-------------|
| `task_id` | `TaskId` | Server-assigned task ID |
| `context_id` | `ContextId` | Conversation context ID |
| `message` | `Message` | The incoming message with parts |
| `stored_task` | `Option<Task>` | Previously stored task snapshot (for continuations) |
| `referenced_tasks()` | `&[Task]` | The tasks the message's `referenceTaskIds` name, read in the caller's partition (at most 16; §3.4.3) |
| `metadata` | `Option<Value>` | Arbitrary metadata from the request |
| `cancellation_token` | `CancellationToken` | Token for cooperative cancellation |
| `call_context` | `Option<CallContext>` | The call this execution belongs to (see below) |
| `budget()` | `Option<&BudgetHandle>` | The caller's budget for this turn, its deadline and meters (ADR 0023); `None` when the message carried none |
| `approval()` | `Option<&VerifiedApproval>` | The approval decision this continuation carries, once the handler's `ApprovalGate` checked it; `None` when there is none, and always on a handler built without a gate |
| `accepted_output_modes()` | `&[String]` | The media types the caller accepts in the response (`acceptedOutputModes`); empty means no preference |
| `content_check()` | `&ContentCheck` | What the server found when it checked the message's provenance signature (ADR 0027): `NotChecked`, `Unsigned` or `Verified`. A signature that does not verify is refused before the executor runs |
| `inbox()` | `Option<&Inbox>` | Mid-flight steering messages sent to this turn while it works (`Some` when built with `with_steering`, else `None`; see [Steering a Running Task](../steering.md)) |
| `lineage()` / `child_lineage()` | `&Lineage` / `A2aResult<Lineage>` | The job lineage this turn belongs to (rooted at `context_id`, depth 0 by default) and the child lineage to attach when delegating so a root halt cascades to children |
| `continuation_requested()` / `is_continuation_requested()` | `&CancellationToken` / `bool` | Cooperative yield signal fired when a client sends a follow-up message while this turn is parked in `AUTH_REQUIRED` or `INPUT_REQUIRED` (see [Input, authorization and cancellation](./patterns.md#input-authorization-and-cancellation)) |

`RequestContext` is `#[non_exhaustive]` as of 0.13 — build one with
`RequestContext::new` and the `with_*` methods, not a struct literal.

### What the caller sent

Before 0.13 an executor could see nothing about the caller. The handler built
a `CallContext` with the caller's identity, the resolved tenant, the HTTP
headers and the activated extensions, handed it to the interceptor chain, and
then dropped it. That ruled out a whole class of deployment — an executor
could not enforce "only this tenant may invoke this skill" — and left
`Message.metadata` as the only channel for anything caller-specific, which
the *caller* writes and so is not a fact about the caller at all.

Seven accessors read it; the `Option` ones return `None` rather than a
default when nobody said (`activated_extensions()` returns an empty slice, and
`protocol_version()` defaults to `ProtocolVersion::V1_0`):

| Accessor | Returns |
|----------|---------|
| `ctx.caller_identity()` | Who the caller is, once an authenticating interceptor established it, named by how it authenticated: `bearer:<label>`, `api-key:<label>`, `jwt:<issuer>:<sub>` or `mtls:<name>`. Build a value to compare with the functions in `auth::caller_id` |
| `ctx.tenant()` | The tenant this call resolved to, after any `TenantResolver` |
| `ctx.http_header(name)` | One inbound header, matched case-insensitively |
| `ctx.activated_extensions()` | The URIs from the `A2A-Extensions` header that the agent card declares, in request order (spec §14.2.2, §4.6.3); an undeclared URI is left out. With no card, the request's list unchanged |
| `ctx.protocol_version()` | The strictly parsed `ProtocolVersion` negotiated for this call (`V1_0` or `V1_1`); defaults to `ProtocolVersion::V1_0` when driven directly without a `CallContext` |
| `ctx.request_id()` | The caller's `X-Request-ID`, if they sent one |
| `ctx.trace_context()` | The W3C trace this hop continues (`Option<&TraceContext>`). With a recording `tracing-opentelemetry` layer (what `Telemetry` installs) it names this server's own span, a new root when the caller sent no `traceparent`, and the client then propagates it without any code of yours; without one, it is the caller's `traceparent` when it sent one the SDK accepted, else `None`. See [Distributed tracing across agents](../../deployment/observability/spans.md#distributed-tracing-across-agents) |

```rust
# use a2a_protocol_sdk::prelude::*;
# fn entitled(_tenant: &str, _skill: &str) -> bool { true }
/// Refuse work the caller's tenant is not entitled to.
fn check_entitlement(ctx: &RequestContext) -> A2aResult<()> {
    let Some(tenant) = ctx.tenant() else {
        return Err(A2aError::invalid_params("this skill requires a tenant"));
    };
    if !entitled(tenant, "premium-analysis") {
        return Err(A2aError::invalid_params("skill not enabled for this tenant"));
    }
    Ok(())
}
# fn main() {
#     let ctx = RequestContext::new(
#         Message::user_text("m1", "hi"), TaskId::new("t1"), "c1".to_owned());
#     assert!(check_entitlement(&ctx).is_err(), "no tenant means refusal");
# }
```

Use `ctx.tenant()` rather than `TenantContext::current()` inside an executor.
The latter is a `tokio::task_local` and the executor runs in a spawned task;
`ctx.tenant()` is an owned copy taken before the spawn. (The spawn now
re-enters the tenant scope as well, so the task-local is correct too — but
the field is the one that cannot silently become empty.)

`call_context` is `None` when the executor is driven directly, as a unit test
or a conformance harness does. That is the honest answer there rather than a
synthetic context claiming a call that never happened.

## Writing events

The `EventQueueWriter` is the executor's only output. Everything the client
sees — status changes, artifacts, the final task — is an event written here.
This page shows how to write one directly and what the queue checks before
it accepts it.

### Writing to the queue

The queue is your channel for sending events back to the client:

```rust
# use a2a_protocol_sdk::prelude::*;
# async fn f(ctx: &RequestContext, queue: &dyn EventQueueWriter) -> A2aResult<()> {
// Write a status update
queue.write(StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(ctx.task_id.clone(), ctx.context_id.clone(), TaskStatus::new(TaskState::Working)))).await?;

// Write an artifact
queue.write(StreamResponse::ArtifactUpdate(TaskArtifactUpdateEvent::new(ctx.task_id.clone(), ctx.context_id.clone(), Artifact::new("result", vec![Part::text("output")]))
    .with_last_chunk(true))).await?;
# Ok(())
# }
```
For **synchronous** clients (`SendMessage`), the handler collects all events and assembles the final `Task` response. For **streaming** clients (`SendStreamingMessage`), events are delivered as SSE in real time. Your executor doesn't need to know which mode the client used — just write events to the queue.

[`EventEmitter`](#eventemitter-helper) writes the same events with
less code.

### What the queue refuses

The queue checks what an executor writes before anything stores or sends
it, and refuses an event that leaves a field a2a.proto marks REQUIRED unset:
a message with no `messageId`, no role or no parts; an artifact with no
`artifactId` or no parts (an appended chunk included: end a streamed
artifact with `lastChunk: true` on the chunk that carries its last part, not
with an empty chunk); a status in `TASK_STATE_UNSPECIFIED`. That holds for a
message, a status update and its message, an artifact update, and a task
snapshot's status, artifacts and history. It refuses, too, what a client's
message is refused for because the gRPC binding cannot carry it: a `raw`
part that is not base64, an integer beyond ±2^53 in metadata or a `data`
part, a `metadata` that is not a JSON object. The write returns
`InvalidParams` naming the field, and `?` returns it from `execute`, which
fails the task.

A status, artifact or task event that leaves its `taskId` or `contextId`
empty is given the running task's; one that names another task or context is
refused with `InvalidParams`.

An agent message the executor puts on a status, or in a snapshot's history,
without a `contextId` or `taskId` is given the task's (a2a.proto: a server
message's `context_id` "must be provided"); ids it set are kept.
