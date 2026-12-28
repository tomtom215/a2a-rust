<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# mcp-agent

A2A agent that spawns an MCP tool server (`mcp-tool-server`), discovers its tools at startup via `tools/list`, and derives its Agent Card skills from them.

## Run

```bash
cargo build --manifest-path examples/mcp-agent/Cargo.toml
cargo run --manifest-path examples/mcp-agent/Cargo.toml --bin mcp-a2a-agent
cargo test --manifest-path examples/mcp-agent/Cargo.toml
```

## Key Environment

- `MCP_SERVER_BIN` (override spawned server binary path), `OPENAI_API_KEY`, `OPENAI_BASE_URL`, `RIG_MODEL`, `A2A_BIND_ADDR` (server-only mode), `A2A_PUBLIC_URL`.

Full walkthrough: [MCP Agent](https://a2a-rust.com/examples/mcp-agent.html).
