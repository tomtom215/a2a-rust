<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Reusing and sharing a client

Create clients once and reuse them across requests. Each `A2aClient` holds its
underlying transport state internally — hyper's HTTP connection pool for
JSON-RPC and HTTP+JSON, tonic's multiplexed HTTP/2 `Channel` for gRPC, or a
persistent socket for WebSocket — so reuse avoids repeated DNS resolution, TCP
handshakes, and TLS negotiation on every call.

Prefer `ClientBuilder::connect(url).await?` when starting from an agent URL so
binding selection, capabilities, and idempotency support are configured from the
agent's card (or use `ClientBuilder::new(url)` if you do not want card
discovery):

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
// Good: build once, reuse across requests
struct MyOrchestrator {
    analyzer: A2aClient,
    builder: A2aClient,
}

impl MyOrchestrator {
    async fn connect(analyzer_url: &str, builder_url: &str) -> ClientResult<Self> {
        Ok(Self {
            analyzer: ClientBuilder::connect(analyzer_url).await?.build()?,
            builder: ClientBuilder::connect(builder_url).await?.build()?,
        })
    }

    async fn run(&self, params: MessageSendParams) {
        // Reuse the same client for every request
        let _ = self.analyzer.send_message(params.clone()).await;
        let _ = self.builder.send_message(params).await;
    }
}
```

When an orchestrator talks to many agents — or holds separate `A2aClient`
instances per tenant, credential, or HTTP binding — pass a shared `HttpPool` via
`ClientBuilder::with_pool(&pool)`. That avoids duplicating connection pools, DNS
caches, per-origin in-flight caps, retry budgets, and circuit breakers across
clients; see [Sharing connections: `HttpPool`](./pool.md).

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
// Avoid: rebuilding the client on every call
async fn bad_pattern(url: &str, params: MessageSendParams) {
    // This works but wastes resources — connection pool is discarded each time
    let client = ClientBuilder::new(url).build().unwrap();
    let _ = client.send_message(params).await;
}
```

## Sharing across tasks

`A2aClient` is `Send + Sync` and can be shared across tasks via `Arc`:

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
# #[tokio::main]
# async fn main() {
# let url = "https://agent.example.com";
# let params = MessageSendParams::new(Message::new("m", MessageRole::User, vec![Part::text("hi")]));
# let (params1, params2) = (params.clone(), params);
use std::sync::Arc;

let client = Arc::new(
    ClientBuilder::new(url).build().unwrap()
);

// Share across async tasks
let c1 = Arc::clone(&client);
tokio::spawn(async move { c1.send_message(params1).await });

let c2 = Arc::clone(&client);
tokio::spawn(async move { c2.send_message(params2).await });
# }
```
