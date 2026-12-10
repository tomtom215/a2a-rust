# Streaming Responses

For long-running tasks or when you want real-time progress, use `stream_message`
to receive real-time events as the agent works (over SSE on JSON-RPC and
HTTP+JSON, server-streaming RPC on gRPC, or frames on WebSocket).

This page is the client's side: the calls, the loop that reads a stream, and how to resume and bound one. What each event means, how an agent writes them and how SSE carries them is in [Streaming with SSE](../concepts/streaming.md).

## Basic streaming

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
# async fn f(client: A2aClient, params: MessageSendParams) {
let mut stream = client
    .stream_message(params)
    .await
    .expect("connect to stream");

while let Some(event) = stream.next().await {
    match event {
        Ok(StreamResponse::StatusUpdate(ev)) => {
            println!("Status: {:?}", ev.status.state);
        }
        Ok(StreamResponse::ArtifactUpdate(ev)) => {
            for part in &ev.artifact.parts {
                if let a2a_protocol_types::message::PartContent::Text(text) = &part.content {
                    print!("{text}");
                }
            }
            if ev.last_chunk == Some(true) {
                println!(); // Newline after final chunk
            }
        }
        Ok(StreamResponse::Task(task)) => {
            println!("Final: {:?}", task.status.state);
        }
        Ok(StreamResponse::Message(msg)) => {
            println!("Message: {:?}", msg);
        }
        Ok(_) => {
            // Future event types — handle gracefully
        }
        Err(e) => {
            eprintln!("Error: {e}");
            break;
        }
    }
}
# }
```

## Stream combinators

`EventStream` is a `futures_core::Stream` of the same events `next()`
returns, read from the same state, so `StreamExt` (from `futures` or
`futures-util`), `select_all`, tokio's `StreamMap` and axum's `Sse` take it
as it is. Two tasks' events, merged as they arrive:

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
use futures_util::StreamExt;

# async fn f(client: A2aClient, first: MessageSendParams, second: MessageSendParams) -> Result<(), ClientError> {
let a = client.stream_message(first).await?;
let b = client.stream_message(second).await?;
let mut both = futures_util::stream::select_all([a, b]);
while let Some(event) = both.next().await {
    match event? {
        StreamResponse::StatusUpdate(ev) => println!("{}: {:?}", ev.task_id, ev.status.state),
        _ => {}
    }
}
# Ok(())
# }
```

With `StreamExt` in scope, `stream.next()` on an `EventStream` still calls
the inherent method (inherent methods win), and the two never disagree. The
silence bounds below are deadlines counted from the last data received, not
per-call timeouts: polling inside a `select!` whose other branch keeps winning
does not restart them.

## Event ordering

A typical stream delivers events in this order:

1. `Task` snapshot (first on every `SubscribeToTask` stream, and on every `SendStreamingMessage` stream except a direct reply: when the executor's first event is a `Message`, the stream is that one `Message` and closes, spec §3.1.2)
2. `StatusUpdate` → `Working`
3. `ArtifactUpdate` (one or more, potentially chunked)
4. `StatusUpdate` → `Completed` (or `Failed`)
5. Optionally, a final `Task` snapshot with accumulated artifacts

> **Note:** This repository's server decides a `SendStreamingMessage` stream by
> the executor's first event. A `Message` is a direct reply and the whole
> stream; anything else is preceded by a `Task` snapshot that gives the initial
> task state before execution events begin. `subscribe_to_task()` always begins
> with a `Task` snapshot, which lets a reconnecting client recover the current
> state. Write the consumer to accept a `Message` first.

## Chunked artifacts

Artifacts can be delivered in multiple chunks. [Streaming with SSE](../concepts/streaming.md) gives the server's rules for `append` and `last_chunk`; a client that rebuilds the artifact follows them:

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
# fn extract_text(a: &Artifact) -> String { a.parts.iter().filter_map(Part::text_content).collect() }
# async fn f(mut stream: EventStream) {
# let mut buffer = String::new();
# while let Some(event) = stream.next().await {
# match event {
Ok(StreamResponse::ArtifactUpdate(ev)) => {
    let is_append = ev.append.unwrap_or(false);
    let is_last = ev.last_chunk.unwrap_or(false);

    if is_append {
        // Append parts to existing artifact. The server also
        // merges the new event's metadata into the existing artifact's,
        // key by key at the top level (new keys override existing).
        buffer.push_str(&extract_text(&ev.artifact));
    } else {
        // New artifact or first chunk
        buffer = extract_text(&ev.artifact);
    }

    if is_last {
        println!("Complete artifact: {buffer}");
    }
}
# _ => {}
# }
# }
# }
```

## Re-subscribing

If a stream disconnects, re-subscribe to get the latest state:

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
# async fn f(client: A2aClient) -> Result<(), ClientError> {
let mut stream = client
    .subscribe_to_task("task-abc")
    .await?;

// Continue processing events...
while let Some(event) = stream.next().await {
    // ...
}
# Ok(())
# }
```

On the REST (`HTTP+JSON`) binding, `subscribe_to_task` defaults to
`SubscribeMethod::PostWithGetFallback`: it sends `POST /tasks/{id}:subscribe`
per spec §11.3.2 prose and automatically retries once with `GET` on HTTP `405
Method Not Allowed` so grpc-gateway and `a2a.proto`-generated peers work out of
the box. Override this strategy with `ClientBuilder::with_subscribe_method`
([Timeouts, retries and delivery](./builder/options.md)).

### High-level resilient following (`follow_task`)

If you do not want to manage reconnection loops or streaming-vs-polling fallback
by hand, use `A2aClient::follow_task(task_id, poll_every)`. It opens
`SubscribeToTask` when the agent declares streaming, automatically reopens from
`last_event_id` on transient disconnects (configurable via
`TaskFollow::with_resume`), and transparently falls back to polling `GetTask`
every `poll_every` when the agent cannot stream or the subscription cannot be
re-established:

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
# use std::time::Duration;
# async fn f(client: A2aClient) -> ClientResult<()> {
let mut follow = client
    .follow_task("task-abc", Duration::from_secs(2))
    .await?;

while let Some(event) = follow.next().await {
    match event? {
        StreamResponse::StatusUpdate(ev) => println!("Status: {:?}", ev.status.state),
        StreamResponse::Task(task) => println!("Task snapshot: {:?}", task.status.state),
        _ => {}
    }
}
# Ok(())
# }
```

## How a Stream Ends

`next()` returns `None` only when the stream has finished: after a `Message`,
or a task or status update in a terminal or interrupted state. A body that
ends anywhere else — the server went away, a proxy cut the connection — yields
`ClientError::IncompleteStream` first, carrying the last SSE `id:` so you can
resume without losing events:

```rust,no_run
# use a2a_protocol_client::{A2aClient, ClientError};
# use a2a_protocol_types::events::StreamResponse;
# fn handle(_event: StreamResponse) {}
# async fn follow(client: &A2aClient, task_id: &str) -> Result<(), ClientError> {
let mut stream = client.subscribe_to_task(task_id).await?;
loop {
    match stream.next().await {
        Some(Ok(event)) => handle(event),
        Some(Err(ClientError::IncompleteStream { last_event_id: Some(id), .. })) => {
            stream = client.subscribe_to_task_from(task_id, id).await?;
        }
        Some(Err(e)) => return Err(e),
        None => break,
    }
}
# Ok(())
# }
```

`EventStream::last_event_id()` exposes the same id at any point: the `id:` of
the last event the stream accepted. A frame `next()` returns as an error does
not move it, so a resume from it replays that frame. Two errors report one
event and leave the stream going, `ClientError::Serialization` (the event is
not JSON or does not decode) and `ClientError::UnrecognizedValue` (it holds a
value this client does not know): stop and resume from the id to have the
event again, or call `next()` again to skip it, and the id moves past it with
the next event. gRPC and WebSocket streams carry no ids, so there it is always
`None` and a resubscribe starts from the `Task` snapshot.

### Forward compatibility

When a newer peer adds a future `StreamResponse` event kind that this build
does not recognize (a JSON object containing none of `task`, `message`,
`statusUpdate`/`status_update`, `artifactUpdate`/`artifact_update`, or `error`),
`EventStream` **fails open**:

- The unrecognized frame is skipped and logged at `debug` level rather than
  terminating the stream.
- `stream.last_event_id()` advances past the skipped frame so a later reconnect
  does not stall on it.
- `stream.skipped_frames()` increments by one so callers can monitor or alert
  on protocol drift.

By contrast, an unrecognized enum variant inside a *known* payload (such as a
future `TaskState` or `MessageRole`) still surfaces as
`ClientError::UnrecognizedValue`, and malformed JSON still surfaces as
`ClientError::Serialization` — neither advances `last_event_id()`.

A reader that falls too far behind is cut off: over SSE when it lags the
server's broadcast queue further than the task's event log can make up, and
over WebSocket once 64 frames are waiting unread.
The error answers `e.is_stream_lagged()` (with `e.dropped_event_count()`). The
task is unaffected; resubscribe (`subscribe_to_task_from` with
`stream.last_event_id()` over SSE, or `subscribe_to_task` over WebSocket) to
continue.

## Stream timeouts

A stream has three bounds, one per phase:

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
# fn main() -> Result<(), ClientError> {
# let url = "https://agent.example.com";
use std::time::Duration;

let client = ClientBuilder::new(url)
    .with_stream_connect_timeout(Duration::from_secs(15))        // headers
    .with_stream_first_event_timeout(Duration::from_secs(120))   // first data
    .with_stream_idle_timeout(Some(Duration::from_secs(300)))    // between data
    .build()?;
# drop(client);
# Ok(())
# }
```

The **connect timeout** (default 30 seconds) bounds establishing the stream: until the response headers arrive (for gRPC, until the call is accepted), and reading the error body when the answer is not a stream.

The **first-event timeout** (default 5 minutes) bounds the wait for the stream's first data once it is established; a keep-alive comment counts. The specification asks a server to open with its `Task` or `Message`. For `SubscribeToTask` this repository's server does so at once; for `SendStreamingMessage` the executor's first event decides whether the stream is a `Message` or begins with the `Task`, so an executor that works silently first leaves the stream without data until the server's `: keep-alive` comment (every 30 seconds by default). a2a-go likewise writes nothing until its agent emits an event, so an agent that makes a slow model call first is silent until the call returns. Do not set `with_stream_first_event_timeout` below the longest silent start you expect from the agent.

> **Migrating from 0.13 or earlier:** the connect timeout used to bound the first event too, so an agent that flushed its headers and thought for longer than 30 seconds was cut off. If you shortened `with_stream_connect_timeout` in order to fail fast on a silent agent, set `with_stream_first_event_timeout` to the same value to keep that behaviour. `GrpcTransport::with_stream_connect_timeout` likewise now bounds opening the call rather than the first event.

After the first frame, the **idle timeout** (`with_stream_idle_timeout`, default 5 minutes) bounds the silence between chunks. Any bytes reset it, including the `: keep-alive` comments this repository's server writes every 30 seconds, so a healthy stream from it runs for as long as the task does. A stream that receives nothing for the whole bound ends with `ClientError::Timeout` ("stream idle timeout: …"); the task on the server is not cancelled, so resubscribe with `subscribe_to_task` to continue. Set `None` to disable it.

The default is five minutes because a healthy peer is never that quiet on the wire: this repository's server heartbeats every 30 seconds; a2a-go v2.5.0 sends no keep-alives unless the server opts in, but its own client gives a whole request 3 minutes; and common proxies close a connection that is silent for about 60 seconds. gRPC and WebSocket streams carry no heartbeat the stream can see, so on those bindings the bound is on the gap between *events* — raise it for agents that think silently for longer.

## Safety limits

The SSE parser protects against resource exhaustion:

| Limit | Value | Purpose |
|-------|-------|---------|
| Event size | 16 MiB (`with_max_event_size`) | Refuses an oversized event with an error and skips it; a line with no end is refused once it outgrows the limit, so memory stays bounded |
| Stream connect timeout | 30s (default) | Bounds waiting for the stream's response headers (TCP connect itself is `with_connection_timeout`, 10s) |
| Idle timeout | 5 min (default) | Ends a stream whose server stopped sending, keep-alives included |

## Next Steps

- **[Task Management](./task-management.md)** — Querying tasks after streaming
- **[Error Handling](./error-handling.md)** — Handling stream failures
