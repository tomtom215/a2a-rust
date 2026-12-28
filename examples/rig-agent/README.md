<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# rig-agent

Wraps a [`rig-core`](https://github.com/0xPlaygrounds/rig) agent with a bounded two-tool calling loop behind all four A2A bindings, running against OpenAI or any local OpenAI-compatible server.

## Run

```bash
cargo run --manifest-path examples/rig-agent/Cargo.toml
OPENAI_API_KEY=sk-... RIG_MODEL=gpt-4o-mini cargo run --manifest-path examples/rig-agent/Cargo.toml
```

## Key Environment

- `OPENAI_API_KEY` (any non-empty value for local servers), `OPENAI_BASE_URL` (for local OpenAI-compatible endpoints), `RIG_MODEL` (default `qwen3:1.7b`), `A2A_BIND_ADDR` (server-only mode), `A2A_PUBLIC_URL`.

Full walkthrough: [Rig Agent](https://a2a-rust.com/examples/rig-agent.html).
