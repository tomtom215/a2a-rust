# Request Handler & Builder

The `RequestHandler` is the central orchestrator that connects your executor to the protocol. It manages task lifecycle, storage, streaming, push notifications, and interceptors. You build one using `RequestHandlerBuilder`.

## What happens to a request

A dispatcher turns the wire format into a handler call. Everything after that
is the handler's, and it is the same for every binding:

<figure class="diagram">
<a href="../images/diagrams/ba-request-lifecycle.light.svg"><img class="diagram-light" src="../images/diagrams/ba-request-lifecycle.light.svg" alt="A request flows from the dispatcher to the handler, which resolves the tenant and builds the CallContext, runs the interceptors' before hooks, commits the task and spawns the executor; the executor writes to the EventQueue, which a collector reads for a blocking send and a background processor otherwise, both storing events and sending pushes; then the after and on_complete hooks run and the task or event stream goes back."></a>
<a href="../images/diagrams/ba-request-lifecycle.dark.svg"><img class="diagram-dark" src="../images/diagrams/ba-request-lifecycle.dark.svg" alt=""></a>
<figcaption>One send through the server, from the dispatcher to the response.</figcaption>
</figure>

1. The tenant is resolved before any interceptor runs, so an interceptor
   already sees it on the `CallContext`.
2. The interceptors' `before` hooks run in the order they were added; any of
   them can refuse the call ([Interceptors & Middleware](./interceptors.md)).
3. The task is committed to the store and the executor is spawned on its own
   task, writing to an `EventQueue` ([The AgentExecutor Trait](./executor.md)).
4. A blocking `SendMessage` collects the queue's events itself and answers
   with the task once the run ends. A streaming send, or one with
   `returnImmediately`, hands the queue to a background processor that stores
   each event and sends pushes, and answers at once: with the event stream, or
   with the task as it stands.
5. The `after` hooks run once the response exists, in reverse order, and then
   every interceptor whose `before` ran is told how the call ended
   (`on_complete`). For a stream, that is when the stream is established, not
   when it closes.

## Minimal setup

```rust
# fn card() -> a2a_protocol_types::agent_card::AgentCard {
#     use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
#     AgentCard::new("my-agent", "1.0.0", AgentInterface::jsonrpc("http://localhost:3000"))
#         .with_description("An example agent")
#         .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]))
#         .with_capabilities(AgentCapabilities::none().with_streaming(true))
# }
# use a2a_protocol_sdk::prelude::*;
# struct MyExecutor;
# agent_executor!(MyExecutor, |_ctx, _queue| async { Ok(()) });
use a2a_protocol_sdk::server::RequestHandlerBuilder;

let handler = RequestHandlerBuilder::new(MyExecutor)
    .with_agent_card(card())
    .build()
    .expect("build handler");
```

This gives you sensible defaults:
- In-memory task store
- In-memory push config store
- No push sender (webhooks disabled)
- No interceptors
- 1-hour executor timeout (`without_executor_timeout()` removes it)

The agent card has no default. An A2A server must publish one (spec §8.1), so
`build()` refuses a handler without it unless you call `without_agent_card()`,
which is for a card published elsewhere or a handler that is not a public A2A
server, such as one in a test.

## Which page do I need

| You want to… | Page |
|---|---|
| Set storage, push, interceptors, limits or tenancy, and know what `build()` refuses | [Configuring the handler](./handler/configuration.md) |
| Look up a default value | [Configuration Reference](../reference/configuration.md#requesthandlerbuilder) |
| Call the handler from your own HTTP framework, queue or test | [Calling the handler directly](#calling-the-handler-directly) |
| Serve the handler over JSON-RPC, REST, Axum, WebSocket, gRPC, or Admin | [Dispatchers](./dispatchers.md) |
| Back tasks with a database | [Task & Config Stores](./stores.md) |

## Calling the handler directly

The dispatchers are one way to feed a `RequestHandler`, not the only way. This
page shows how to call it from your own HTTP framework, queue consumer or
test, what you give up by skipping the dispatchers, and how one handler is
shared between several of them.

`RequestHandler` is the protocol layer, and it is transport-agnostic: no method
takes an HTTP type. Requests arrive as parsed params plus a plain
`HashMap<String, String>` of headers, which is all the interceptor chain needs
to make access-control decisions. The [dispatchers](./dispatchers.md) are one
way to feed it, not the only way.

That matters if you already own your HTTP surface. An agent framework, an
existing Axum or Actix application, a tower service, a queue consumer, or a
test harness can call these methods directly and keep its own routing,
middleware, and server lifecycle:

| Method | A2A operation |
|--------|---------------|
| `on_send_message(params, streaming, headers)` | `SendMessage`, `SendStreamingMessage` |
| `on_get_task(params, headers)` | `GetTask` |
| `on_list_tasks(params, headers)` | `ListTasks` |
| `on_cancel_task(params, headers)` | `CancelTask` |
| `on_subscribe_to_task(params, headers)` | `SubscribeToTask` |
| `on_get_extended_agent_card(headers)` | `GetExtendedAgentCard` (default tenant) |
| `on_get_extended_agent_card_for_tenant(tenant, headers)` | `GetExtendedAgentCard` scoped to `tenant` (resolves the tenant, enforces halts, and passes `ctx.tenant()` to `ExtendedCardProvider`; what every dispatcher calls) |
| `on_create_push_config(config, headers)` | `CreateTaskPushNotificationConfig` |
| `on_get_push_config(params, headers)` | `GetTaskPushNotificationConfig` |
| `on_list_push_configs_page(&params, headers)` | `ListTaskPushNotificationConfigs`, with `pageSize` and `pageToken`; what every dispatcher calls |
| `on_list_push_configs(task_id, tenant, headers)` | `ListTaskPushNotificationConfigs`, unpaged: every config of the task |
| `on_delete_push_config(params, headers)` | `DeleteTaskPushNotificationConfig` |

Those methods cover the entire eleven-operation A2A protocol surface. Everything the
dispatchers do on top is decoding the wire format and encoding the reply.

```rust
# fn card() -> a2a_protocol_types::agent_card::AgentCard {
#     use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
#     AgentCard::new("my-agent", "1.0.0", AgentInterface::jsonrpc("http://localhost:3000"))
#         .with_interface(AgentInterface::rest("http://localhost:3001"))
#         .with_description("An example agent")
#         .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]))
#         .with_capabilities(AgentCapabilities::none().with_streaming(true))
# }
use std::collections::HashMap;

use a2a_protocol_server::agent_executor;
use a2a_protocol_server::builder::RequestHandlerBuilder;
use a2a_protocol_server::handler::SendMessageResult;
use a2a_protocol_types::params::MessageSendParams;
use a2a_protocol_types::{Message, MessageId, MessageRole, Part};

// Your agent. Nothing in it knows how the request arrived.
struct EchoAgent;
agent_executor!(EchoAgent, |_ctx, _queue| async { Ok(()) });

let handler = RequestHandlerBuilder::new(EchoAgent)
    .with_agent_card(card())
    .build()
    .expect("build handler");

// Whatever your framework hands you becomes params plus a header map.
let params = MessageSendParams::new(Message::user_text("msg-1", "hello"));

let mut headers = HashMap::new();
headers.insert("authorization".into(), "Bearer token".into());

let runtime = tokio::runtime::Runtime::new().expect("runtime");
let result = runtime
    .block_on(handler.on_send_message(params, false, Some(&headers)))
    .expect("send should succeed");

// `false` for `streaming` yields a synchronous response; `true` yields a
// reader you drain to produce SSE, a WebSocket feed, or whatever your
// transport emits.
assert!(matches!(result, SendMessageResult::Response(_)));
```

Pass `None` for `headers` for an in-process call on a handler with no
authenticating interceptor. Interceptors still run; they simply see an empty
header set, so an authenticating one refuses the call for want of a
credential. A transport that has already authenticated the caller passes the
credential headers on, or the handler is built without the authenticating
interceptor (with `authenticated_upstream()` if its card demands a
credential). Pass header names in lowercase, as the handler looks them up.

What you give up by skipping the dispatchers is exactly what they implement:
JSON-RPC envelope parsing and error mapping, REST path and query binding, SSE
framing, the agent-card endpoint, `/health`, `/ready`, and `/load` probes,
`A2A-Version` negotiation and response echoing, the body-size and read-time
limits of `DispatchConfig` and the `Content-Type` check, CORS, the
`A2A-Extensions` and `endpoint-load-metrics` (`LOAD_HEADER`) response headers,
and the connection facts they add to the header map: `:path` (for
`PathSegmentTenantResolver`), `:peer-addr` (for `CallContext::peer_addr` and
`AuthFailureThrottle`), `:peer-certificate` (for mTLS client certificates), and
`:protocol-version` (for `CallContext::protocol_version`). What you keep is
every protocol guarantee — task lifecycle, idempotency, streaming, push
delivery, interceptors, multi-tenancy, and limits — because all of it lives
here, below the transport.

### Sharing the handler

The handler is wrapped in `Arc` for sharing between dispatchers:

```rust
# fn card() -> a2a_protocol_types::agent_card::AgentCard {
#     use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
#     AgentCard::new("my-agent", "1.0.0", AgentInterface::jsonrpc("http://localhost:3000"))
#         .with_description("An example agent")
#         .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]))
#         .with_capabilities(AgentCapabilities::none().with_streaming(true))
# }
# use a2a_protocol_sdk::prelude::*;
# struct MyExecutor;
# agent_executor!(MyExecutor, |_ctx, _queue| async { Ok(()) });
use std::sync::Arc;

let handler = Arc::new(
    RequestHandlerBuilder::new(MyExecutor)
        .with_agent_card(card())
        .build()
        .unwrap()
);

// Both dispatchers share the same handler
let jsonrpc = JsonRpcDispatcher::new(Arc::clone(&handler));
let rest = RestDispatcher::new(handler);
```

This means JSON-RPC and REST clients share the same task store, push configs, and executor.

## Next steps

- **[Dispatchers](./dispatchers.md)** — JSON-RPC, REST, Axum, WebSocket, gRPC, and Admin dispatchers
- **[Interceptors & Middleware](./interceptors.md)** — Request/response hooks
- **[Task & Config Stores](./stores.md)** — Custom storage backends
