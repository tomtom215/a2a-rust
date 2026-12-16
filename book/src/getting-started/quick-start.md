# Quick Start

Build and run a working A2A agent from crates.io in under two minutes — no repository clone required.

## 1. Create a New Project

```bash
cargo new hello-a2a
cd hello-a2a
```

Add `a2a-protocol-sdk` and a minimal `tokio` runtime to `Cargo.toml`:

```toml
[dependencies]
a2a-protocol-sdk = "0.17"
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
```

*(Everything below compiles on `a2a-protocol-sdk`'s default features alone — no extra feature flags, external `protoc`, or telemetry boilerplate.)*

## 2. Write the Agent

Replace `src/main.rs` with:

```rust,no_run
use std::sync::Arc;

use a2a_protocol_sdk::prelude::*;

struct HelloAgent;

agent_executor!(HelloAgent, |ctx, queue| async {
    let who = ctx.message.text().unwrap_or("world");
    EventEmitter::new(ctx, queue)
        .complete_with_text(format!("Hello, {who}!"))
        .await
});

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // What clients discover at /.well-known/agent-card.json. An A2A server
    // must publish one, so build() refuses a handler without it.
    let card = AgentCard::new("hello-agent", "1.0.0", AgentInterface::jsonrpc("http://127.0.0.1:3000"))
        .with_description("Greets whoever sends it a message")
        .with_skill(
            AgentSkill::new("hello", "Hello", "Greets whoever sends it a message")
                .with_tags(["greeting"]),
        );
    let handler = Arc::new(
        RequestHandlerBuilder::new(HelloAgent)
            .with_agent_card(card)
            .build()?,
    );
    Server::bind("127.0.0.1:3000")
        .await?
        .serve_with_shutdown(JsonRpcDispatcher::new(handler), shutdown_signal())
        .await
        .into_result()?;
    Ok(())
}
```

## 3. Run and Send a Message

Start the agent:

```bash
cargo run
```

In a second terminal, fetch its Agent Card and send a message:

```bash
curl http://127.0.0.1:3000/.well-known/agent-card.json

curl -X POST http://127.0.0.1:3000 \
  -H 'content-type: application/json' \
  -H 'A2A-Version: 1.0' \
  -d '{"jsonrpc":"2.0","id":1,"method":"SendMessage","params":{
        "message":{"messageId":"m1","role":"ROLE_USER","parts":[{"text":"Tom"}]}}}'
```

```json
{"jsonrpc":"2.0","id":1,"result":{"task":{
  "artifacts":[{"artifactId":"9b1f2c4e-...","parts":[{"text":"Hello, Tom!"}]}],
  "status":{"state":"TASK_STATE_COMPLETED","timestamp":"2026-...Z"}, ...}}}
```

(Abridged: the task also carries its `id` and `contextId`, among other fields.)

The `A2A-Version: 1.0` header is required — the server refuses requests that
omit it with `VERSION_NOT_SUPPORTED`, rather than guessing which spec revision
you meant.

Three helpers carry the weight:

- **`agent_executor!`** writes the `AgentExecutor` impl for you. The trait
  returns `Pin<Box<dyn Future>>` for object safety; the macro hides that.
- **`EventEmitter`** caches `task_id` and `context_id` off the context, turning
  each event into a one-liner instead of a struct literal.
  `complete_with_text` emits the result artifact (under a fresh UUID) followed
  by the terminal `Completed` status in the order the protocol requires.
- **`ctx.message.text()`** returns the first text part, skipping any file or
  URL parts before it. No `PartContent` match needed for the common case.

See [Hello Agent](../examples/hello-agent.md) for a line-by-line walkthrough.

## Optional: Full-Surface Demo from the Repository

If you want to watch all eleven A2A methods run across all four bindings
(JSON-RPC, HTTP+JSON, gRPC, and WebSocket) in one command, clone the repository
and run `echo-agent`:

```bash
git clone --depth 1 https://github.com/tomtom215/a2a-rust.git
cd a2a-rust
cargo run -p echo-agent
```

What it prints, in order (ports are assigned by the OS, so they differ per run):

1. **The endpoints** — `=== A2A Echo Agent — full-surface demo ===`, then one
   line each for JSON-RPC, HTTP+JSON, gRPC and WebSocket, and the local
   webhook sink that push configs point at.
2. **Discovery, once** — `resolve_agent_card()` fetches
   `/.well-known/agent-card.json` and prints the agent's name, version,
   interface count and its streaming, push and extended-card capabilities.
   One card describes every binding.
3. **A sweep per binding** — under `--- JSONRPC ---`, `--- HTTP+JSON ---`,
   `--- GRPC ---` and `--- WEBSOCKET ---`, every A2A method is driven over
   that binding: send and stream, get, list, cancel and subscribe, the four
   push-config methods, and the extended card.
4. **Counter-tests** — `--- counter-tests (calls that must be refused) ---`:
   calls a second agent, advertising no optional capabilities, must refuse
   as the specification requires.
5. **The matrix** — `=== Coverage: every A2A method over every binding ===`,
   one row per method and one column per binding, each cell `ok`, `n/a`
   (with the reason printed beneath the grid) or `MISSING`.

The exit code is the verdict: `0` no cell is missing and every counter-test was
refused, `1` a call or counter-test failed, `2` a matrix cell never ran.

## What Just Happened?

The matrix is computed, not asserted: each call records itself, and the
rows come from `a2a_protocol_types::method::Method::ALL` — the
specification's eleven methods, not a list this example chose. A gap is an
exit code, so the example cannot quietly shrink and still print a
full-looking report.

## The Code in Brief

The echo executor is the hello agent plus one wrinkle — a deliberate pause, so
a caller can observe a task that is still running (`examples/echo-agent/src/agent.rs`):

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
# const SLOW_PREFIX: &str = "slow:";
# struct EchoExecutor;
agent_executor!(EchoExecutor, |ctx, queue| async {
    let emit = EventEmitter::new(ctx, queue);
    emit.status(TaskState::Working).await?;

    let input_text = ctx.message.text().unwrap_or("<no text>");

    // Without a slow path, every echo task is terminal by the time its id is
    // known, and `SubscribeToTask` could only ever be observed being refused.
    if input_text.starts_with(SLOW_PREFIX) {
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    }

    emit.text_artifact("echo-artifact", format!("Echo: {input_text}"))
        .await?;

    emit.status(TaskState::Completed).await?;
    Ok(())
});
```

The common pattern is: write status updates and artifacts to the event queue, then return `Ok(())`.

## With Tracing

Enable structured logging to see the protocol internals:

```bash
cargo run -p echo-agent --features echo-agent/tracing
RUST_LOG=debug cargo run -p echo-agent --features echo-agent/tracing
```

## Next Steps

- **[Your First Agent](./first-agent.md)** — Build your own agent from scratch
- **[Project Structure](./project-structure.md)** — Understand how the crates fit together
- **[Examples](../examples/overview.md)** — Browse all examples with LLM integrations, multi-agent teams, and more
- **[The AgentExecutor Trait](../building-agents/executor.md)** — Deep dive into the executor API
