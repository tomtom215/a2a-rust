<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Spans reference

Every span the SDK records, what it is named, its kind, where it sits in the
tree and the attributes it carries. With the `tracing` feature — on by
default — they are `tracing` spans; with `otel` and `Telemetry`'s layer
installed they become OpenTelemetry spans and are exported. How a trace
crosses from one agent to the next is [Distributed tracing across
agents](#distributed-tracing-across-agents).

<figure class="diagram">
<a href="../../images/diagrams/obs-span-tree.light.svg"><img class="diagram-light" src="../../images/diagrams/obs-span-tree.light.svg" alt="The spans of one delegated request: the caller's CLIENT span is the parent, by traceparent, of the orchestrator's SERVER span; under it invoke_agent holds a chat span, an execute_tool span and a CLIENT call whose traceparent makes the worker's SERVER span and its invoke_agent part of the same tree."></a>
<a href="../../images/diagrams/obs-span-tree.dark.svg"><img class="diagram-dark" src="../../images/diagrams/obs-span-tree.dark.svg" alt=""></a>
<figcaption>The span tree of one request an orchestrator delegates to a worker, across three processes (method names without their <code>lf.a2a.v1.A2AService/</code> prefix; store, event-processing and webhook spans left out).</figcaption>
</figure>

| Span | Kind | Parent | Section |
|---|---|---|---|
| `lf.a2a.v1.A2AService/{Method}` | `SERVER` | The caller's span, by `traceparent` | [The call](#the-call) |
| `invoke_agent {card name}` (or `a2a.execute`) | `INTERNAL` | The call | [The executor's run](#the-executors-run) |
| `a2a.process_events`, `a2a.deliver_push`, `a2a.sse` | `INTERNAL` | The call | [Work spawned for the call](#work-spawned-for-the-call) |
| `chat {model}` | `CLIENT` | `invoke_agent` | [The tool loop](#the-tool-loop) |
| `execute_tool {tool}` | `INTERNAL` | `invoke_agent` | [The tool loop](#the-tool-loop) |
| `POST` | `CLIENT` | `a2a.deliver_push` or `a2a.process_events` | [Push notifications](#push-notifications) |
| `{db.operation.name} {db.namespace}` | `CLIENT` | Whatever called the store | [Task-store operations](#task-store-operations) |
| `GET /.well-known/agent-card.json` | `SERVER` | The caller's span, by `traceparent` | [Agent-card requests](#agent-card-requests) |
| `lf.a2a.v1.A2AService/{Method}` | `CLIENT` | The current span | [Client calls](#client-calls) |
| `GET` | `CLIENT` | The current span | [Fetching a card](#fetching-a-card) |
| `a2a.webhook.receive` | `INTERNAL` | The integrator's HTTP span, or the sender's `traceparent` | [Receiving a push notification](#receiving-a-push-notification) |

## The call

Every inbound call, on every binding, runs in one span of kind `SERVER`, named
for the method as the gRPC service spells it:
`lf.a2a.v1.A2AService/SendMessage`. A method the server does not serve is
named for its binding (`jsonrpc`), with `rpc.method` `_OTHER`; the v0.3
`message/stream` is one of them.

| Attribute | Value |
|---|---|
| `rpc.system.name` | `jsonrpc`, `a2a_http_json`, `grpc`, or a custom binding's |
| `rpc.method` | `lf.a2a.v1.A2AService/SendMessage`, or `_OTHER` |
| `rpc.method_original` | The name the peer sent, cut to 128 bytes, for `_OTHER`; on JSON-RPC, the method as sent (`SendMessage`) |
| `rpc.status_code` | When the binding sent one: the JSON-RPC code, HTTP status or gRPC status name |
| `error.type` | When the call failed by its binding's rule ([Metrics reference](./metrics.md#rpcservercallduration)); the span's status is then error |
| `jsonrpc.protocol.version` | `2.0`, on JSON-RPC over HTTP or WebSocket |
| `jsonrpc.request.id` | The request's id, on JSON-RPC (not for a notification or a `null` id) |
| `http.request.method`, `http.route` | On HTTP+JSON/REST calls: the HTTP method and route template (for example `/tasks/{id}`) |
| `network.peer.address`, `network.peer.port` | The connection the call arrived on, when the binding knows it (what `CallContext::peer_addr` returns) |
| `server.address`, `server.port` | The address the client used: the request's `Host`, with the port only when `Host` names one. Unset on gRPC, whose metadata does not carry `:authority`, and for a `Host` that is not a valid authority |

The first five are the same values as `rpc.server.call.duration`. The address
attributes follow `docs/rpc/rpc-spans.md`
(`open-telemetry/semantic-conventions@55c98cf`), and JSON-RPC's follow
`docs/rpc/json-rpc.md`. None of the four address attributes is on the metric:
`Host` is the caller's to choose, and a metric attribute it chose is
unbounded.

It also carries the attributes of the **draft OpenTelemetry A2A
conventions** — `open-telemetry/semantic-conventions-genai` pull request
#195, read at `842a839`; open, and every attribute `development`, so these
names may still change:

| Attribute | Value |
|---|---|
| `a2a.method.name` | `SendMessage`, `GetTask`, … |
| `a2a.protocol.version` | The negotiated `ProtocolVersion` (`1.0`, `1.1`, …; client spans currently record `1.0`) |
| `a2a.tenant` | The request's `tenant`, when set |
| `a2a.message.id` | The request's message, when it carries one |
| `a2a.message.reference_task_ids` | Its `referenceTaskIds` (string array; `otel` feature) |
| `a2a.task.id` | The task the call ran or named |
| `a2a.task.state` | `TASK_STATE_COMPLETED` …, when the response carries a task |
| `gen_ai.conversation.id` | The A2A `contextId` |
| `gen_ai.agent.name`, `.description`, `.version` | From the handler's agent card |

The draft asks HTTP server spans to be renamed `{a2a.method.name}`; this SDK
keeps one name per call on every binding (ADR 0013), as its gRPC rule does.

The span's parent is the caller's `traceparent` under the default
`InboundTracePolicy::Continue`; `Restart` makes it a new root and `Drop`
records no span at all (the call's metric is still recorded). On WebSocket, if
a JSON-RPC frame carries W3C `traceparent`/`tracestate` in `params._meta` (or
`params.metadata`), the `SERVER` span parents on that frame's trace (subject to
`InboundTracePolicy`) and adds a span link to the upgrade request's trace; a
frame with no trace metadata starts a root span linked to the upgrade's trace
([Distributed tracing across agents](#websocket)). Similarly,
in a JSON-RPC 2.0 batch request, individual items carrying per-item
`params._meta` (or `params.metadata`) trace context parent on that item's trace
and add a span link back to the outer HTTP batch trace when distinct.

**A binding outside `a2a-protocol-server`** records the same span and metric
through `BindingSpan`: it names itself with a `CustomBinding` — its own
`rpc.system.name` and the function that turns a `ServerError` into the status
it sends — and runs each `RequestHandler` call inside
`BindingSpan::open(..).run(..)`.

## The executor's run

The executor's span follows the OpenTelemetry GenAI agent conventions
(`docs/gen-ai/gen-ai-agent-spans.md` in
`open-telemetry/semantic-conventions-genai`, also `development`). It is named
`invoke_agent {card name}`, an `INTERNAL` child of the call.

| Attribute | Value |
|---|---|
| `gen_ai.operation.name` | `invoke_agent` |
| `gen_ai.agent.name`, `.description`, `.version` | From the agent card |
| `gen_ai.conversation.id` | The A2A `contextId` |
| `a2a.task.id`, `a2a.context.id` | The task and context |
| `a2a.task.state` | The task's final state |
| `a2a.lineage.root`, `a2a.lineage.depth` | The job the task belongs to and its depth in the job's tree (ADR 0034); a task sent without a lineage is the root of its own job, named by its `contextId`, at depth 0. Never a metric label |
| `error.type` | For a run that ends `Failed`: `internal`, `invalid-request`, `transient`, `policy-refusal`, or `budget-exhausted` (which a timeout is); the span's status is then error |
| `gen_ai.response.finish_reasons` | `["stop"]` for a completed turn, `["error"]` for a failed one (string array) |
| `gen_ai.input.messages`, `gen_ai.output.messages` | Only with content capture ([below](#message-content)) |

That is what an agent-aware backend keys on: Langfuse shows the run as an
agent and groups a context's runs into one session ([Langfuse](./telemetry.md#what-you-see)).
A run that ends `Failed` is the executor's own status, or the one written for
an executor that returned `Err` or ran past its timeout. If an agent framework
inside your executor reports its own `invoke_agent` span, turn this one off
with `RequestHandlerBuilder::with_agent_span_conventions(false)`; the span is
then `a2a.execute`, as in 0.14, with `a2a.task.id` and `a2a.context.id`.

### Message content

Message content is opt-in. With
`RequestHandlerBuilder::with_span_content_capture(true)`, the executor's span
records the request's message as `gen_ai.input.messages` and the agent's
replies and artifacts as `gen_ai.output.messages`, in the conventions' JSON
message format. That copies what users and agents say into your traces and
wherever they are exported, which is why it is off. Each attribute holds at
most 64 KiB of text and data, cut with a marker beyond that; raw file bytes
are never recorded, only their media type, file name and length. The finish
reason is not content and is recorded either way.

## Work spawned for the call

Work spawned for the call runs in `INTERNAL` children of its span:
`a2a.process_events` (the background event processor), `a2a.deliver_push`
(push delivery for a blocking send), `a2a.sse` (an SSE stream's forwarder),
and the executor's run. Events and spans you emit from inside an executor
inherit that context.

## The tool loop

An executor built on `server::tool_loop` (feature `tool-loop`) records one
span per model turn and one per tool call, as the OpenTelemetry GenAI
conventions name them (`client-inference.md` and `gen-ai-spans.md` at
`9ffc7e0`, all `development`). Both open inside whatever span is current,
which for `ToolLoopExecutor` is `invoke_agent`.

**A model turn** is a `CLIENT` span named `chat {gen_ai.request.model}`:

| Attribute | Value |
|---|---|
| `gen_ai.operation.name` | `chat` |
| `gen_ai.provider.name` | The model's provider |
| `gen_ai.request.model` | The model asked for |
| `server.address`, `server.port` | When the model says where it is served (`ToolModel::server`) |
| `gen_ai.response.model` | The model that answered, when reported |
| `gen_ai.response.id` | The provider's id for the completion, when reported |
| `gen_ai.usage.input_tokens`, `gen_ai.usage.output_tokens` | The token counts, when reported |
| `gen_ai.response.finish_reasons` | Why the model stopped; `["error"]` for a turn that ends without a reply |
| `error.type` | On failure, `ModelError::error_type`; `cancelled` when abandoned |

**A tool call** is an `INTERNAL` span named `execute_tool {gen_ai.tool.name}`
(or `execute_tool _OTHER` for an unknown tool outside the agent's catalogue,
keeping span-name cardinality bounded while preserving the raw name in
`gen_ai.tool.name`):

| Attribute | Value |
|---|---|
| `gen_ai.operation.name` | `execute_tool` |
| `gen_ai.tool.name` | The tool |
| `gen_ai.tool.call.id` | The model's id for the call |
| `gen_ai.tool.type` | `function` |
| `gen_ai.tool.description` | The tool's description, when it has one |
| `error.type` | On failure: `unknown_tool`, `invalid_arguments`, `tool_error`, `tool_fatal`; `cancelled` when abandoned |

Both get `Error` status when they fail, and `error.type` `cancelled` when they
are abandoned unfinished — the loop's cancellation token fired or its future
was dropped. **Neither records content**: the prompt, the tool arguments and
the tool result are opt-in in the conventions, and
`with_span_content_capture` is the handler's and reaches no executor. Each
also records its [metrics](./metrics.md#the-tool-loop).

## Push notifications

Each push-notification POST is an HTTP `CLIENT` span, named `POST`, a child of
`a2a.deliver_push` or `a2a.process_events`:

| Attribute | Value |
|---|---|
| `http.request.method` | `POST` |
| `url.full` | The webhook's origin and `/REDACTED`, since a webhook's path or query is often its secret |
| `server.address`, `server.port` | The webhook's host and port |
| `http.response.status_code` | When a response came back |
| `http.request.resend_count` | On a retry |
| `error.type` | For a failed attempt: the status, `timeout` or `transport` |

With the `otel` feature the POST carries that span as its `traceparent` (and
`tracestate`), so a receiver that continues the trace is a child of a span
your backend has; when no span is recorded — no OpenTelemetry layer, or
`InboundTracePolicy::Drop` — none is sent.

## Task-store operations

A task store that names its database through `TaskStore::database` gets a
`CLIENT` span around each of its operations (`docs/db/database-spans.md`,
`open-telemetry/semantic-conventions@55c98cf`). The SQLite and PostgreSQL
stores, their tenant-aware forms, and the encrypted and audited wrappers
around them name theirs; the in-memory stores run against no database and
record no span. A custom store opts in by returning a `StoreDatabase`.

One span is one `TaskStore` operation as the handler called it, whatever
queries the store ran for it, as the conventions recommend for a
higher-level API:

| Attribute | Value |
|---|---|
| span name | `{db.operation.name} {db.namespace}`, or `{db.operation.name} {server.address}[:{server.port}]` without a namespace, or the operation alone |
| `db.system.name` | `postgresql`, `sqlite`, or the custom store's |
| `db.operation.name` | The trait method: `get`, `save_status_delta`, `append_event`, … |
| `db.namespace` | PostgreSQL: the database name |
| `server.address`, `server.port` | PostgreSQL: the host or socket path in the pool's options; the port only when it is not 5432 |
| `error.type` | On failure: `unavailable` for a temporary one (a pool with no free connection, a locked SQLite file, a PostgreSQL connection error), otherwise the A2A error code the store answered (`-32603` internal); the span's status is set to error |

`error.type` is not the database's SQLSTATE or result code, which the
conventions prefer: the stores turn a database error into an `A2aError`
before it reaches the trait, and whether it was temporary, and its A2A
code, are what survive. An operation whose future is dropped before it
finishes ends its span without a status. The statements inside an operation
have no span of their own ([What is not measured](./metrics.md#what-is-not-measured)).

## Agent-card requests

A request for the card at `/.well-known/agent-card.json`, on any listener that
serves it (JSON-RPC, HTTP+JSON, the axum router, WebSocket, gRPC), is an HTTP
`SERVER` span named `GET /.well-known/agent-card.json` (or `HTTP` and the
route for a method the conventions do not know, with
`http.request.method_original`):

| Attribute | Value |
|---|---|
| `http.request.method` | `GET`, … |
| `url.path`, `url.scheme`, `http.route` | The path; `https` when this server's TLS ended the connection; the route |
| `url.query` | `REDACTED`, when there is a query |
| `http.response.status_code` | The status |
| `network.protocol.version` | The HTTP version |
| `network.peer.*` | When the listener knows the connection |
| `server.address`, `server.port` | From `Host` |
| `user_agent.original` | The `User-Agent` |
| `error.type` | For a 5xx, the status, with the error status; a 4xx, as the conventions require of a server span, sets neither |

The span follows `InboundTracePolicy` as a call's does, and the request is
measured in `http.server.request.duration` ([Metrics
reference](./metrics.md#agent-card-and-webhooks)).

## Client calls

Each call through the client is a `CLIENT` span with the same name as the
server span it causes (for a method outside the A2A service, `_OTHER`, it is
named for its `rpc.system.name` and carries `rpc.method_original`), the same
A2A attributes as far as the request and response show them, the agent's
name, description and version when the client was built from its card, and
`server.address` and `server.port`. A JSON-RPC call's span, over HTTP or
WebSocket, carries what the server's does: `jsonrpc.protocol.version`
(`2.0`), the method as sent as `rpc.method_original`, and the request's id as
`jsonrpc.request.id` — after a retry, the id of the request the response
answered. A streaming call's span covers consuming the stream, and is exported
when the stream is dropped; it carries `rpc.status_code` as the client's
metric does, and the error a stream ended on. As the draft conventions require
of A2A instrumentation, the client reports no `invoke_agent` span of its own.

A `Delegation`'s lease renewals and the cancel it sends when dropped run on
spawned tasks, in the span and ambient trace current when the delegation
started, so their calls are in the delegating task's trace.

## Fetching a card

Fetching a card is a `GET` span, the HTTP conventions' `CLIENT` span for a
plain HTTP request: `http.request.method`, `url.full` (scheme, host, port and
path; userinfo and the query are dropped), `server.address`, `server.port`,
`http.response.status_code` (`304` for a revalidated card), and on failure
`error.type` — the status, or `invalid_response` for a card a2a.proto's field
rules refuse. The fetch sends no `traceparent`, so on the agent's side it is a
trace of its own.

## Receiving a push notification

Checking a push notification (`WebhookReceiver::receive`) is an `INTERNAL`
span, `a2a.webhook.receive`, under whatever span the integrator's HTTP server
recorded; when none is recorded it continues the `traceparent` the agent's
push sender sent, so a notification is found under the task that caused it.
It records `a2a.webhook.outcome` (`accepted`, `duplicate`, `rejected`), the
task once the request authenticated, and for a rejection its kind as
`error.type` (`unknown_token`, `bad_authorization`, …) — never the token, the
credentials or the body.

## When a span is exported, and what it costs

A span is exported when it closes, and `tracing` holds a span open until its
children close, so a call's span reaches your backend once the work it
spawned has finished — with its own end time, the call's, not theirs; a
streaming call's is its stream's. Every attribute is recorded once:
`tracing-opentelemetry` 0.34.0 exports a field recorded twice as two
attributes with one key, and the SDK's observability gate fails on any span
that carries one.

Recording is not free. On a loopback JSON-RPC round trip with a trivial
executor, a `tracing-opentelemetry` layer recording every span adds roughly
65 µs per call (ADR 0013). With no exporter layer installed and default
`tracing` + `otel` enabled, a blocking send uses roughly 4.6–6.6% more CPU
than a build with `default-features = false`.


## Distributed tracing across agents

One request often crosses several agents: a caller asks an orchestrator,
which delegates to a worker. This page explains how the SDK keeps all of them
in one trace, what you write to make it happen (usually nothing), when to
refuse the caller's trace, and where propagation stops.

**Logs alone do not join a delegation chain.** Two processes produce two span
trees, and correlating by task id does not rescue it because each agent mints
its own. What joins them is the trace id.

The SDK carries [W3C Trace Context](https://www.w3.org/TR/trace-context/)
across an A2A hop. It is propagation: it works whether or not anything records
spans. What it guarantees is that, under the default `Continue` policy and
with propagation on, every agent in a chain sees the same trace id, so
whatever does record spans can stitch them together.

<figure class="diagram">
<a href="../../images/diagrams/obs-trace-propagation.light.svg"><img class="diagram-light" src="../../images/diagrams/obs-trace-propagation.light.svg" alt="The caller sends SendMessage with a traceparent naming trace T and its client span C1; the orchestrator's server span S1 continues trace T, and the traceparent it sends the worker names its own client span C2, so the spans all three export form one trace."></a>
<a href="../../images/diagrams/obs-trace-propagation.dark.svg"><img class="diagram-dark" src="../../images/diagrams/obs-trace-propagation.dark.svg" alt=""></a>
<figcaption>Each hop's traceparent names the sender's own CLIENT span, so every agent's spans land in one trace.</figcaption>
</figure>

### With `Telemetry`: nothing to write

With the `otel` feature and a `tracing-opentelemetry` layer recording — what
`Telemetry` installs — a well-formed inbound `traceparent` is the `SERVER`
span's remote parent, and every outgoing call's `traceparent` names the call's
own `CLIENT` span, so the agent called becomes its child: from inside an
executor, under the executor's span; from anywhere else, under whatever span
is current. A downstream agent's trace therefore points at a parent your
backend has. No propagation code is needed in either agent: the
[Langfuse](./telemetry.md#what-you-see) measurement shows a seven-span chain
across two agents built this way.

`ClientBuilder::with_trace_propagation(false)` turns sending off for a client
calling agents that should not learn your trace ids. It applies to the built-in
transports for JSON-RPC, HTTP+JSON, and gRPC, as well as any custom transport
supplied through `with_custom_transport` whose
`Transport::propagates_trace_context()` returns `true` (including
`WebSocketTransport`). Custom transports that leave
`propagates_trace_context()` at its default `false` do not receive automatic
trace context. A custom transport names the `rpc.system.name` its calls' spans
carry through `Transport::rpc_system` (for example, `jsonrpc` for
`WebSocketTransport`); the span keeps the agent from the card
either way.

### Without a recording layer

Without the `otel` feature the spans are ordinary `tracing` spans, and the id
sent onward is minted for the hop. The server parses an inbound
`traceparent`, advances the span, and hands it to the executor, which can
send it on explicitly:

```rust
# use a2a_protocol_client::{A2aClient, ClientResult, CurrentTrace};
# use a2a_protocol_server::RequestContext;
# use a2a_protocol_types::params::MessageSendParams;
# async fn delegate(
#     ctx: &RequestContext,
#     downstream: &A2aClient,
#     params: MessageSendParams,
# ) -> ClientResult<()> {
// `ctx.trace_context()` names *this* hop's span, so sending it verbatim
// makes the callee a child of this agent.
if let Some(trace) = ctx.trace_context().cloned() {
    CurrentTrace::scope(trace, async {
        downstream.send_message(params).await
    })
    .await?;
}
# Ok(())
# }
```

Without a recording `tracing-opentelemetry` layer, `None` means the caller
sent no `traceparent`, or sent one the SDK refused; under
`InboundTracePolicy::Drop` it is `None` for every call, even one with a valid
header. With a recording layer the value names this server's own recorded
span, a new root when the caller sent no `traceparent`. The SDK never repairs
a header: a malformed one is dropped, because attaching work to a guessed-at
trace is a wrong answer where a missing trace is only an absent one.

On the calling side, add `TracePropagationInterceptor` to the client and it
writes the ambient `CurrentTrace` onto every request over JSON-RPC, REST or
gRPC. An agent that is the first hop starts one with
`CurrentTrace::start_root()`. With both a recording layer and the interceptor,
a `CurrentTrace` scope is the client span's parent when no recorded span is
current.

### WebSocket

A WebSocket connection carries HTTP headers only on the initial upgrade
handshake, so pinning every call to that header would report every request on
the connection as one span (which W3C §3.4 forbids). Instead, the `websocket`
transport propagates per-request W3C `traceparent` and `tracestate` in-band
inside each JSON-RPC frame's `params._meta` object:

* **Client side.** `WebSocketTransport` overrides
  `Transport::propagates_trace_context()` to return `true`, so both automatic
  OpenTelemetry `CallSpan` propagation and `TracePropagationInterceptor` inject
  the call's advancing `traceparent` / `tracestate` into `params._meta`. If a
  frame carries trace headers that cannot be attached (for example, a malformed
  `traceparent` or non-object `params`), the transport logs a one-shot warning
  per connection.
* **Server side.** `WebSocketDispatcher` extracts per-frame `traceparent` and
  `tracestate` from `params._meta` (or `params.metadata`), parenting the call's
  `SERVER` span on that trace (subject to `InboundTracePolicy`) while keeping a
  span link to the HTTP upgrade request's trace (`:upgrade-traceparent` /
  `:upgrade-tracestate`). When a frame carries no trace metadata, the call
  falls back to a root span linked to the upgrade trace (under `Continue`).
* **Baggage.** W3C Baggage still requires per-request HTTP or gRPC headers and
  does not cross WebSocket.

### JSON-RPC batches

A JSON-RPC 2.0 batch sends several independent logical calls inside a single
HTTP `POST`. When an individual batch item carries W3C `traceparent` /
`tracestate` in `params._meta` (or `params.metadata`), the JSON-RPC dispatcher
parents that item's `SERVER` span on the item's own trace (subject to
`InboundTracePolicy`) and adds a span link back to the outer HTTP batch trace
(`:batch-traceparent` / `:batch-tracestate`) whenever the two traces differ.
Items without per-item trace metadata inherit the outer HTTP request's trace
with zero extra allocation.

### Trusting the caller's trace

The inbound `traceparent` is read while the `CallContext` is built, which is
before your interceptors run — so on a public endpoint the peer choosing the
`trace-id` and the sampling bit has not been authenticated yet. W3C §7.2 names
what that allows: forged `trace-id` collisions that make the data unusable,
and an anonymous caller deciding what your tracing vendor bills you for. A
front gate sets
`RequestHandlerBuilder::with_inbound_trace_policy(InboundTracePolicy::Restart)`
to mint its own ids (§3.4's "Restart trace"), or `Drop` to refuse to trace an
unauthenticated request at all.

| `InboundTracePolicy` | The `SERVER` span | Use it for |
|---|---|---|
| `Continue` (default) | Joins the caller's trace: same `trace-id`, a fresh span | A trusted mesh; the reason A2A delegation chains are readable end to end |
| `Restart` | A new root: new `trace-id` and `parent-id`, `trace-flags` reset, `tracestate` dropped | A front gate: this hop and everything below it stay correlated, but the caller chooses nothing |
| `Drop` | No span at all, and `ctx.trace_context()` is `None`; the call's metric is still recorded | A front gate where the tracing bill is what is being protected |

The agent card's span follows the same policy.

### Baggage, opt-in by key

W3C Baggage crosses the A2A wire only where an operator says so, on each side
separately. Baggage is a data channel to whoever the next hop is,
and an A2A peer is often another organisation's agent: forwarding every entry
would hand it whatever an upstream service put there (`user.id`, `tenant`, a
session id). So both sides default to `BaggagePolicy::Off`, and name the keys
that may cross:

```rust,no_run
use a2a_protocol_client::{BaggagePolicy, ClientBuilder};
use a2a_protocol_server::RequestHandlerBuilder;
# struct Agent;
# a2a_protocol_server::agent_executor!(Agent, |_ctx, _queue| async { Ok(()) });
# fn main() -> Result<(), Box<dyn std::error::Error>> {
# let (url, executor) = ("http://agent.example:9000", Agent);

// Sending: the call span's baggage, only these keys.
let client = ClientBuilder::new(url)
    .with_baggage_propagation(BaggagePolicy::keys(["deploy", "experiment"]))
    .build()?;

// Receiving: the caller's baggage joins the call's context (and so the
// executor's, and the calls it makes), only these keys, under `Continue`.
let handler = RequestHandlerBuilder::new(executor)
    .with_baggage_propagation(BaggagePolicy::keys(["deploy"]))
    .build()?;
# drop((client, handler));
# Ok(())
# }
```

`BaggagePolicy::All` forwards every entry, for a chain wholly inside one trust
boundary. Either way the W3C limits apply (§3.3.2): at most 64 whole members
and 8192 bytes; a received header over 8192 bytes is dropped whole, a
malformed member is skipped. Received baggage is read only under
`InboundTracePolicy::Continue` (`Restart` and `Drop` discard it with the
caller's trace), and is never made a metric attribute. Values are
percent-decoded on the way in and encoded on the way out; a member's
properties (`;ttl=30`) are kept. A `baggage` header the caller set on the
request itself is never replaced. Sending needs the `otel` feature, a
recording `tracing-opentelemetry` layer, and a binding with per-request
headers (JSON-RPC, HTTP+JSON, gRPC); WebSocket carries none.

`OTEL_PROPAGATORS` decides which of the two is carried, on the client when
its `ClientConfig` is made and on the server when the handler is built
(default `tracecontext,baggage`): without `tracecontext` a client writes no
`traceparent` of its own and a server does not continue the caller's trace
(`Continue` acts as `Restart`); without `baggage` neither reads nor writes
baggage; `none` turns off both. A name neither carries (`b3`, `jaeger`,
`xray`) is warned about and ignored, and a list of only such names gets the
default. `with_propagators(Propagators)` sets it in code, on either side.

### What is not done

Nothing *interprets* `tracestate` — the SDK adds no vendor entry of its own
and reads nobody else's; it only truncates whole entries when a list exceeds
the documented 4096-character or 32-member cap (W3C §3.3.1.5). The SDK adds no
sampler of its own: with `Telemetry`, sampling is the OpenTelemetry SDK's
(`OTEL_TRACES_SAMPLER`, default `parentbased_always_on`), and under that
parent-based default and `Continue` the caller's sampled flag decides, which
is why a front gate uses `Restart` or `Drop`. Each hop's `a2a.task.id` is on
its own `invoke_agent` span; nothing links one hop's task id to the next
hop's. The agent-card fetch sends no `traceparent`, so on each side it is a
trace of its own.

### Across languages

Because `traceparent` is a wire format rather than a Rust type, agents in
other languages should join the same trace; that has not been run against the
Python, JavaScript, Go and Java agents under `itk/` (the Integration Test
Kit). Between this repository's own processes, the
`a2a-rust-cli` client's `SendMessage` span and the server's spans carry one trace id.


## Logs

The SDK logs through the `tracing` crate: warnings when something degrades
(a store retrying, a push delivery failing, a stream lagging), errors when
work is lost, and debug detail of each call. This page covers how those
events become exported log records, how that differs from what the process
prints, how to filter each, and how the shipped stack links a log line to its
trace and back.

### Where the events go

With the `tracing` feature (on by default) the SDK emits events and spans and
leaves where they go to your subscriber. Without `tracing`
(`default-features = false`) the logging calls compile to nothing. A process
can send them two places, independently:

| Destination | Set up by | Filtered by | Default |
|---|---|---|---|
| Exported as OpenTelemetry log records | `Telemetry::layer()` (and so `install_subscriber`) | `TelemetryBuilder::with_log_level` | `INFO` and above |
| Printed on standard error | `install_subscriber`'s printing layer | `RUST_LOG`, in `target=level` form | `WARN` and above everywhere, plus the telemetry startup line and `INFO` from the application's crate (`with_default_service_name`) |
| Printed by a subscriber of your own | You (`tracing_subscriber::fmt`, …) | Whatever you install, usually `EnvFilter` | Yours |

### What is exported

`telemetry.layer()` turns each `tracing` event at or above the log level into
an OpenTelemetry log record — the event's message as the body, its level as
the severity, its fields as attributes — and exports it with the logs signal
(`OTEL_LOGS_EXPORTER`, `otlp` by default; [Environment
variables](./telemetry.md#environment-variables)). An event emitted inside a recorded span carries
that span's trace and span ids, so a backend can show the log lines of one
span: on the compose stack, Loki received `trace_id` and `span_id` on every
line written inside a call. Events from the exporter's own stack
(`opentelemetry*`, `hyper`, `h2`, `tonic`, `tower`, `rustls`,
`a2a_protocol_telemetry`, and `a2a_protocol_server::otel::telemetry`) are never
exported, so an export failure cannot log a record whose export fails.

`TelemetryBuilder::with_log_level(level)` sets the least severe event
exported (default `INFO`; `tracing::Level::DEBUG` exports debug events too).
It filters log records only; `with_span_level(level)` does the same for spans
(default `INFO`, the level of every span this SDK makes), and for the events
recorded on them. A subscriber-wide filter, such as an `EnvFilter` added to the
registry as a layer of its own, applies to both — see [below](#rust_log-and-your-own-subscriber).

Task and context identifiers are on the executor's span (`a2a.task.id`,
`a2a.context.id`), and an event inherits its span's context, so one request
can be followed through this process by its trace. Events you emit from inside
an executor inherit it too.

### What is exported and what is printed

`install_subscriber` installs the export layer and a printing layer on
standard error. With `RUST_LOG` unset, the printing layer shows warnings and
errors from everywhere, the startup line (`info` for `a2a_protocol_telemetry`
and `a2a_protocol_server::otel::telemetry`), and `INFO` lines from your
application's own crate (derived from `with_default_service_name` with `-`
replaced by `_`). `RUST_LOG`
changes what it prints, in the `target=level` form (not the full `EnvFilter`
syntax), and a value that is not understood is said, not ignored:

```bash
RUST_LOG=my_agent=debug,warn my-agent
```

That changes nothing about what is exported: with `install_subscriber`, spans
at `with_span_level` (default `INFO`) and above are exported and events at the
log level and above become log records, whatever `RUST_LOG` says. To see
`DEBUG` spans in an incident, raise `with_span_level`; `RUST_LOG` will not. With the console log exporter on
(`OTEL_LOGS_EXPORTER=console`), events are not printed a second time on
standard error. Colour is used only when standard error is a terminal, and
never when `NO_COLOR` is set to a non-empty value.

### `RUST_LOG` and your own subscriber

`RUST_LOG` takes effect in your own subscriber only through an `EnvFilter` you
install (`tracing_subscriber::EnvFilter`, with `tracing-subscriber`'s
`env-filter` feature). The usual first move when debugging the SDK itself:

```bash
RUST_LOG=a2a_protocol_server=debug,a2a_protocol_client=debug cargo run
```

Where you put the filter decides what it filters. Added to the registry as a
layer of its own, it filters every layer, the export included — and
`EnvFilter::from_default_env()` with `RUST_LOG` unset enables only `ERROR`,
which would leave no `INFO` span to export. Attached to the printing layer alone, it filters only what is printed (enable
`a2a-protocol-sdk = { version = "0.17", features = ["otlp"] }`, or use
`a2a-protocol-telemetry = "0.17"` directly):

```rust,no_run
use a2a_protocol_sdk::server::otel::Telemetry;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;
use tracing_subscriber::{EnvFilter, Layer as _};

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let telemetry = Telemetry::builder()
    .with_default_service_name("my-agent")
    .with_export_where_configured()
    .build()?;
// RUST_LOG for the console only; `info` when it is unset.
let printed = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
tracing_subscriber::registry()
    .with(telemetry.layer())
    .with(tracing_subscriber::fmt::layer().with_filter(printed))
    .init();
# Ok(())
# }
```

A process with a subscriber of its own does not get `install_subscriber`'s
startup line and warnings about lost exports unless it prints them:
`telemetry.describe()` returns the line and `telemetry.notices()` the
settings it went on without ([Debugging telemetry](./alerts.md#debugging-telemetry)).

### Logs without OTLP

To ship logs through a log collector that reads standard output rather than
OTLP, keep the export off (`OTEL_LOGS_EXPORTER=none`) and print JSON lines
from your own subscriber: `tracing_subscriber::fmt::layer().json()`, with
`tracing-subscriber`'s `json` feature, beside `telemetry.layer()` as above.
Each line then carries the event's fields and its span's fields, including
`a2a.task.id` from the executor's span; it does not carry the OpenTelemetry
trace id, so linking a line to its trace needs the OTLP path below.

### JSON lines with the trace context

`install_subscriber` prints `tracing`'s text by default. With
`A2A_LOG_FORMAT=json`, or `TelemetryBuilder::with_console_format(ConsoleFormat::Json)`
in code (which wins), it prints one JSON object per line on standard error, for
a log shipper that parses JSON:

```json
{"timestamp":"2026-11-05T10:12:03.418Z","level":"INFO","target":"deploy_agent","message":"handled","task":"t-1","trace_id":"0638744fb64c3d489f5a84e6f8a0c745","span_id":"9f5a84e6f8a0c745","trace_flags":"01"}
```

The event's own fields follow `message`; a field named `timestamp`, `level`,
`target` or `message` does not replace the line's own. `trace_id`, `span_id`
and `trace_flags` are the names and hex forms of the OpenTelemetry
compatibility note "Trace Context in non-OTLP Log Formats", written inside a
span that has an OpenTelemetry context (a span the tracer records) and left out
elsewhere. Any other value of `A2A_LOG_FORMAT` is noted at `WARN` and the text
format used. `RUST_LOG` chooses what is printed in either format.

The `console` log exporter (`OTEL_LOGS_EXPORTER=console`) writes the same
context as `trace_id=` and `span_id=`; until 0.16.0 its keys were `trace=` and
`span=`.

### Logs in Loki, linked to traces

The compose stack (`deploy/observability/docker-compose.yml`) sends logs over
OTLP to the Collector, whose `otlphttp/loki` exporter forwards them to Loki's
OTLP endpoint (`http://loki:3100/otlp`). Loki is configured with
`allow_structured_metadata: true`, which OTLP ingestion needs.
`grafana/provisioning/traces-and-logs.yml` provisions the Tempo and Loki data
sources and links them both ways:

* **From a span to its logs.** Tempo's `tracesToLogsV2` points at Loki with
  `filterByTraceID: true`, searching five minutes either side of the span, so
  a span in Tempo opens the log lines written inside its trace. The trace id
  is structured metadata in Loki, not part of the line, so a plain line filter
  (`|= "<trace id>"`) finds nothing; Grafana 13.2.4's link filters on the
  metadata as well. In Grafana 13.2+, the span's *Links*
  menu, *Logs for this trace*, opens Loki with
  `{service_name="hello-agent"} | label_format log_line_contains_trace_id=… |
  log_line_contains_trace_id="true" or trace_id="<trace id>"` and matches the
  trace's structured metadata, whereas a plain line filter (`|= "<trace id>"`)
  returns nothing.
* **From a log line to its trace.** Loki's derived field `trace_id` points at
  Tempo, so a log line that carries a trace id opens its trace.

[Walkthrough: the local stack](./quick-start.md#6-follow-a-trace-to-its-logs)
does this end to end.

### The SDK's own log lines worth knowing

* **Statement-level SQL.** sqlx reports each statement as a `tracing` event
  at `DEBUG`, or at `WARN` when it takes a second or more (target
  `sqlx::query`, with the SQL as `db.statement` — placeholders, not the bound
  values). Under `Telemetry` the slow ones are log records at the default
  level, every one with `with_log_level(Level::DEBUG)`.
* **Store retries.** "task store unavailable; writing the event again" is
  logged at `WARN` at most once every ten seconds, the rest at `DEBUG`; the
  `a2a.server.store_retries` counter, not the log, is the measure.
* **A failed executor** is logged at `ERROR` with its task and cause.
