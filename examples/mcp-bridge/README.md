<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# mcp-bridge

Exposes a remote A2A agent as an MCP server (`a2a-mcp-bridge`) — one MCP tool per skill, bridging progress, cancellation, and errors — paired with an end-to-end `bridge-demo`.

## Run

```bash
cargo build --manifest-path examples/mcp-bridge/Cargo.toml
cargo run --manifest-path examples/mcp-bridge/Cargo.toml --bin bridge-demo
cargo test --manifest-path examples/mcp-bridge/Cargo.toml
```

## Key Environment

- `A2A_AGENT_URL` (target A2A agent URL for `a2a-mcp-bridge`), `A2A_MCP_BRIDGE_ALLOW_PLAINTEXT=1` (opt in to non-loopback `http://` targets).

Full walkthrough: [A2A → MCP Bridge](https://a2a-rust.com/examples/mcp-bridge.html).
