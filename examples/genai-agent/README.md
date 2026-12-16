<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# genai-agent

Wraps a multi-provider [`genai`](https://crates.io/crates/genai) LLM client behind all four A2A bindings with a self-driving 44-cell surface sweep and explicit fallback reporting when no model is reachable.

## Run

```bash
cargo run --manifest-path examples/genai-agent/Cargo.toml
OPENAI_API_KEY=sk-... GENAI_MODEL=gpt-4o-mini cargo run --manifest-path examples/genai-agent/Cargo.toml
```

## Key Environment

- `GENAI_MODEL` (default local model name; set hosted model name with `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `GEMINI_API_KEY`, etc.), `A2A_BIND_ADDR` (server-only mode), `A2A_PUBLIC_URL`, `A2A_ALLOW_FALLBACK`.

Full walkthrough: [Genai Agent](https://a2a-rust.com/examples/genai-agent.html).
