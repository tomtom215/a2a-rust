# Building a Client

The `ClientBuilder` creates an `A2aClient` configured for your target agent. It handles transport selection, timeouts, authentication, and interceptors. This page builds a client; the pages under it cover each group of options.

## Basic client

When pointing at an agent URL, prefer `ClientBuilder::connect`: it fetches
`/.well-known/agent-card.json` and builds from the card, which automatically
configures binding selection, optional-capability checks, security preflight,
and idempotency-key support (`peer_honours_idempotency`) so keyed
`SendMessage` retries work safely:

```rust,no_run
# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
use a2a_protocol_sdk::client::ClientBuilder;

let client = ClientBuilder::connect("https://agent.example.com")
    .await?
    .build()?;
# drop(client);
# Ok(())
# }
```

If the agent does not serve a card, or you want to target a fixed endpoint and
binding without a discovery round trip, use `ClientBuilder::new`. Without an
explicit binding it speaks JSON-RPC and does not inspect the URL to choose:

```rust,no_run
# use a2a_protocol_sdk::client::ClientBuilder;
// Default: JSON-RPC transport (no card discovery)
let client = ClientBuilder::new("https://agent.example.com")
    .build()
    .expect("build client");

// Force REST (HTTP+JSON) transport
let rest_client = ClientBuilder::new("https://agent.example.com")
    .with_protocol_binding("HTTP+JSON")
    .build()
    .expect("build client");
# drop((client, rest_client));
```

> **Use `https://` for remote agents.** By default, the client refuses to send
> credentials (`Authorization`, `Cookie`, API keys) over non-loopback `http://`
> or `ws://` endpoints (`ClientError::InsecureTransport`). Loopback addresses
> (`http://127.0.0.1:8080`, `http://localhost:8080`) remain allowed for local
> development.

If you already fetched an `AgentCard` (or want to verify a card's JWS
signatures before trusting it), pass it to `ClientBuilder::from_card(&card)`
or `ClientBuilder::from_signed_card(raw_json, jwks)` (with the `signing`
feature). The [builder reference](./builder/reference.md) describes how card
interface selection works.

## Which page do I need

| You want to | Page |
|---|---|
| Change timeouts, retry transient failures, choose output modes, or return before the task finishes | [Timeouts, retries and delivery](./builder/options.md) |
| Send a token or API key, add your own hooks around each call, or ask for extensions | [Interceptors, API keys and extensions](./builder/interceptors.md) |
| Look up a builder method and its default | [Builder reference](./builder/reference.md) |
| Call an agent over gRPC | [gRPC client](./builder/grpc.md) |
| Share one client across requests and tasks | [Reusing and sharing a client](./builder/reuse.md) |
| Share connections between many clients | [Sharing connections: `HttpPool`](./builder/pool.md) |
| Retry `SendMessage` safely without duplicating tasks | [Idempotent Sends](./idempotency.md) |
| Supervise child tasks with leases, budgets, and crash recovery | [Delegating to Another Agent](./delegation.md) |
| Inspect why a task failed (`FailureClass`) | [Why a Task Failed](./failure-classes.md) |
| Call an agent behind a load balancer | [Behind a load balancer](./load-balancers.md) |

## Next Steps

- **[Sending Messages](./sending-messages.md)** — Synchronous message send
- **[Streaming Responses](./streaming.md)** — Real-time event consumption
- **[Task Management](./task-management.md)** — Querying and canceling tasks
