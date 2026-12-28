<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# tool-loop-agent

Tool calling using only `a2a-protocol-sdk` (`tool-loop` feature): `ToolLoopExecutor` over `OpenAiChatModel` with two service-inventory tools, printing the `answer` and `tool-trace` artifacts.

## Run

```bash
TOOL_LOOP_BASE_URL=http://127.0.0.1:8080/v1 cargo run -p tool-loop-agent -- "How is the billing service doing?"
cargo test -p tool-loop-agent   # Uses a scripted ToolModel; no live model required
```

## Key Environment

- `TOOL_LOOP_BASE_URL` (default `http://127.0.0.1:8080/v1`), `TOOL_LOOP_MODEL` (default `qwen3:1.7b`), `TOOL_LOOP_API_KEY`, `TOOL_LOOP_THINKING`, `TOOL_LOOP_MODEL_TIMEOUT_SECS`, `TOOL_LOOP_EXTRA_BODY`.

Full walkthrough: [Tool-Loop Agent](https://a2a-rust.com/examples/tool-loop-agent.html).
