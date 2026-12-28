<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Graceful Shutdown

How to stop a replica, during a rolling deploy or a scale-down, without cutting
the streams it is serving or leaving delegated work running. The SDK does the
ordering for you if you let it; this page says what that order is, how long
each step may take, and what your executor has to do for it to work.

A graceful shutdown has to end in-flight work before it waits for sockets.
An open SSE stream is a connection that does not close until its task ends,
so a drain that runs first just waits out its timeout on tasks nobody has
cancelled — and whatever an executor delegated to other agents is still
running when the process exits. `Server::serve_with_shutdown` does it in the
order that works:

0. mark `/ready` as `503 draining` (`begin_draining`) and keep accepting and
   serving traffic for `drain_delay` (`ServeConfig::with_drain_delay`, default
   `0 s`; set e.g. `5 s` on Kubernetes) so load balancers and kube-proxy remove
   the pod from service endpoints before the socket closes;
1. stop accepting;
2. let in-flight tasks finish on their own for up to `completion_grace`
   (default 5 s), then cancel the rest and wait up to `task_grace` (default
   10 s) for the executors to act on it — cancel what they delegated,
   return. An executor that returns without a terminal state has its `cancel`
   hook called, for what it releases, and its task ends `failed` with
   failure class `transient`, so its open streams end with a terminal event
   that tells the caller it may send again; one still running when the grace
   ends is counted in `still_running` and cut off when the process exits;
3. drain connections, for up to `drain_timeout` (default 15 s).

From the start of step 2 a send (`SendMessage`, `SendStreamingMessage`) is
refused before any work begins: HTTP `503` with `Retry-After`, gRPC
`UNAVAILABLE`, and a `RetryInfo` detail on every binding. This SDK's client
repeats a send only on such a refusal, which proves nothing ran, so with a
retry policy its next attempt reaches another replica. Reads, cancels and
subscriptions are still served.

A task stopped by shutdown is not `canceled`: nobody cancelled it, and a
client does not repeat a cancelled task. A `canceled` that the `cancel` hook
writes during shutdown is written as the transient failure instead. A halt
([operator oversight](../../compliance/oversight.md)) still ends tasks `canceled`.

### Handing a long turn back to its caller

A turn longer than the completion window loses its work on every deploy:
it ends `failed`/`transient` and is sent again as a new task. An executor
for which running a turn twice is safe (its tool calls carry idempotency
keys, its other side effects are checked before they are made) can say so,
and on a store that hands out turn claims (the SQLite and PostgreSQL stores)
shutdown then hands the turn back instead (ADR 0054):

```rust
# use std::future::Future;
# use std::pin::Pin;
# use a2a_protocol_sdk::prelude::*;
# struct MyAgent;
impl AgentExecutor for MyAgent {
    // `execute` as usual: it returns when its cancellation token fires.
#   fn execute<'a>(&'a self, ctx: &'a RequestContext, _: &'a dyn EventQueueWriter)
#       -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
#       Box::pin(async move { ctx.cancellation_token.cancelled().await; Ok(()) })
#   }
    fn resumes_after_hand_off(&self) -> bool {
        true
    }
}
```

The task stays `working`. Its status message says it was handed back and
carries `{"a2a-rust.com/hand-off": true}` in its metadata
(`HAND_OFF_METADATA_KEY`); the cancel hook is not run and the claim is
released. The caller sends the turn's message again, with a new message id,
to the same task id; whichever replica receives it runs the turn with the
caller's own credentials and the stored task in `ctx.stored_task`. A task
nobody continues is ended `failed`/`transient` by the reaper once
`HandlerLimits::hand_off_window` (ten minutes by default) has passed. A crash
hands nothing back: the reaper ends the task as before. This SDK's
`Delegation` continues a handed-back child by itself, at most three times by
default (`HandOffPolicy`, [delegation](../../client/delegation.md)).

<figure class="diagram">
<a href="../../images/diagrams/dep-shutdown-drain.light.svg"><img class="diagram-light" src="../../images/diagrams/dep-shutdown-drain.light.svg" alt="In-server drain phases on SIGTERM or Ctrl-C: stop accepting connections, let in-flight tasks finish for up to completion_grace (5 s), cancel remaining tasks for up to task_grace (10 s), and drain HTTP or gRPC connections for up to drain_timeout (15 s)."></a>
<a href="../../images/diagrams/dep-shutdown-drain.dark.svg"><img class="diagram-dark" src="../../images/diagrams/dep-shutdown-drain.dark.svg" alt=""></a>
<figcaption>Phase 1: <code>Server::serve_with_shutdown</code> drains tasks and connections with its default bounds.</figcaption>
</figure>

<figure class="diagram">
<a href="../../images/diagrams/dep-shutdown-exit.light.svg"><img class="diagram-light" src="../../images/diagrams/dep-shutdown-exit.light.svg" alt="Post-server teardown after serve_with_shutdown returns: handler.shutdown releases claims and runs on_shutdown hooks (up to 10 s), telemetry flushes OTLP buffers as main returns, and the process exits before Kubernetes terminationGracePeriodSeconds SIGKILL."></a>
<a href="../../images/diagrams/dep-shutdown-exit.dark.svg"><img class="diagram-dark" src="../../images/diagrams/dep-shutdown-exit.dark.svg" alt=""></a>
<figcaption>Phase 2: what <code>main</code> runs after <code>serve_with_shutdown</code> returns, before Kubernetes sends <code>SIGKILL</code>.</figcaption>
</figure>

```rust,no_run
use std::sync::Arc;
use std::time::Duration;
use a2a_protocol_server::dispatch::JsonRpcDispatcher;
use a2a_protocol_server::serve::{ServeConfig, Server, shutdown_signal};
use a2a_protocol_server::RequestHandler;

async fn run(handler: Arc<RequestHandler>) -> std::io::Result<()> {
    let server = Server::bind("0.0.0.0:3000").await?.with_config(
        ServeConfig::new()
            .with_drain_delay(Duration::from_secs(5))
            .with_completion_grace(Duration::from_secs(5))
            .with_task_grace(Duration::from_secs(10))
            .with_drain_timeout(Duration::from_secs(15)),
    );
    let report = server
        .serve_with_shutdown(JsonRpcDispatcher::new(Arc::clone(&handler)), shutdown_signal())
        .await;
    // Last, the executor's cleanup hook.
    let handler_report = handler.shutdown().await;

    if let Some(tasks) = report.tasks.filter(|t| !t.finished) {
        eprintln!("{} task(s) ignored cancellation", tasks.still_running);
    }
    if !report.drained || !handler_report.is_graceful() {
        eprintln!("unclean shutdown: {report:?} {handler_report:?}");
    }
    Ok(())
}
```

Your executor has to take part: `execute` must watch
`ctx.cancellation_token` and, when it fires, cancel whatever it started
elsewhere and return. One that never looks at its token cannot be stopped
early; `ServeReport::tasks` counts it in `still_running`.

To serve on a socket bound elsewhere — inherited from systemd socket
activation, handed over for a restart without downtime, or built with options
such as `SO_REUSEPORT` — use `Server::from_listener(listener)` in place of
`Server::bind`. A `std::net::TcpListener` needs `set_nonblocking(true)` before
`tokio::net::TcpListener::from_std`.

## With Axum or another server

The axum router is a `Dispatcher` (ADR 0052): give `RestRouter::new(handler)`
to `Server::serve_with_shutdown` and it gets the order above. When the router
is merged into an application served by `axum::serve` (or anything else that
owns the sockets), call `handler.finish_in_flight(completion, grace)` at the end
of the future you pass to `with_graceful_shutdown`, so it runs before Axum
starts draining, and `handler.shutdown()` after `serve` returns. The gRPC and
WebSocket dispatchers have their own `serve_with_shutdown(listener, signal)`,
which runs the same three steps. The WebSocket one (called on an
`Arc<WebSocketDispatcher>`) returns a `ServeReport`; the gRPC one an
`io::Result<ServeReport>`, whose error is a TLS configuration tonic rejects or
the error the server stopped with. Both take the three durations, and the drain
delay, from the `ServeConfig` given to their `with_serve_config`, as `Server`
does. Two differences follow from the transports. gRPC connections are
sent `GOAWAY` when accepting stops, so they take no new calls during the
completion window, where HTTP and WebSocket connections still take reads and
cancels (sends are refused, as above). And a
WebSocket carries many requests on one connection, so once the tasks have
ended each connection finishes the requests it has already read and is closed
with a Close frame. `finish_in_flight` first lets tasks finish on
their own for up to `completion` — so a short call in flight during a rolling
deploy is answered rather than failed — and then does what
`cancel_in_flight(grace)` does alone: cancels the rest and waits for them.

`examples/deploy-agent` is the worked case, on `Server`: its own diagram and
the budget behind its `terminationGracePeriodSeconds: 60` are on
[its page](../../examples/deploy-agent.md).

## Fitting inside Kubernetes' grace period

Kubernetes sends `SIGKILL` `terminationGracePeriodSeconds` after `SIGTERM`
(30 seconds unless the pod sets it). After `drain_delay` (default 0 s; 5 s in
`examples/deploy-agent`), the three phases of `serve_with_shutdown` are bounded
by 30 seconds together at their defaults, and what follows them runs on top:
`handler.shutdown()` gives the turn claims and your `on_shutdown` hook up to 10
seconds between them, and the telemetry flush as `main` returns can take up to
15 seconds when the collector accepts connections and never answers (1.8 seconds
when it refuses them; measured on `hello-agent`, 2026-10-26). So either set
`terminationGracePeriodSeconds` above the full sum (for example `60`), or
shorten the phases. Each phase ends as soon as its work does, so the bound is
rarely reached; when it is, `SIGKILL` cuts the shutdown short wherever it is.

Stop the process with `shutdown_signal()`, as the snippets in this chapter
do, so that a pod stopped by `SIGTERM` flushes the telemetry it has not yet
exported.

## Cleaning up in the executor

Implement `on_shutdown` in your executor for cleanup:

```rust
# use std::future::Future;
# use std::pin::Pin;
# use a2a_protocol_sdk::prelude::*;
# struct MyAgent { db_pool: sqlx::PgPool, cancel_token: a2a_protocol_sdk::server::CancellationToken }
# impl AgentExecutor for MyAgent {
# fn execute<'a>(&'a self, _: &'a RequestContext, _: &'a dyn EventQueueWriter)
#     -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> { Box::pin(async { Ok(()) }) }
fn on_shutdown<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
    Box::pin(async move {
        self.db_pool.close().await;
        self.cancel_token.cancel();
    })
}
# }
```

If your executor delegates work to child agents through
`a2a_protocol_client::delegation::{Delegation, DelegationGroup}`, also await
`CancellationDrain::drain(timeout)` in `on_shutdown` (or right after
`serve_with_shutdown` returns). Dropping an unsettled `Delegation` submits its
`CancelTask` RPC to a bounded `CancellationDrain` (default concurrency 64,
queue cap 4,096) rather than spawning unbounded detached tasks; draining it
before process exit ensures every child cancellation lands cleanly instead of
being truncated on exit.
