<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# a2a-tool-loop

Bounded LLM tool-calling loop, OpenAI-compatible chat model client, durable step journals, approval/audit tool policies, and OpenTelemetry GenAI instrumentation for A2A agents.

Part of [a2a-rust](https://github.com/tomtom215/a2a-rust) — an independent Rust SDK for the Agent2Agent (A2A) protocol.
[crates.io](https://crates.io/crates/a2a-tool-loop) · [API Docs](https://docs.rs/a2a-tool-loop) · [Guide](https://a2a-rust.com/building-agents/tool-loop.html)

## Installation

```toml
[dependencies]
a2a-tool-loop = "0.17"
```

*Preparing for first crates.io publication in `0.17`; from `main`, use `{ git = "https://github.com/tomtom215/a2a-rust" }`. Also re-exported at `a2a_protocol_sdk::tool_loop` (`tool-loop` feature).*

## Quick Start

```rust,no_run
use a2a_tool_loop::{OpenAiChatModel, ToolLoop, ToolLoopExecutor, ToolSet};

fn build_executor() -> Result<ToolLoopExecutor, Box<dyn std::error::Error>> {
    let model = OpenAiChatModel::new("http://127.0.0.1:8080/v1", "qwen3:1.7b")?;
    let executor = ToolLoopExecutor::new(ToolLoop::new(model, ToolSet::new()));
    Ok(executor)
}
```

## Modules

| Module | Purpose |
|---|---|
| `tool_loop` | `ToolLoop`, `ToolLoopExecutor`, `Tool`, `ToolSet`, `ToolModel`, `OpenAiChatModel`, `StepJournal` (in-memory, SQLite, PostgreSQL, encrypted), `ToolPolicy`, `AuditedPolicy` (`audit`), `GdprStepJournal` (`audit`) |

## Features

| Feature | Default | Purpose |
|---|---|---|
| `crypto-aws-lc-rs` | Yes | Default `aws-lc-rs` cryptographic backend |
| `tls-rustls` | Yes | HTTPS delivery to OpenAI-compatible chat-completion endpoints via `rustls` |
| `tracing` | Yes | Structured logging via `tracing` |
| `otel` | Yes | OpenTelemetry GenAI semantic-convention spans and metrics (implies `tracing`) |
| `crypto-ring` | No | Opt-in `ring` fallback cryptographic backend (zero `aws-lc-rs` dependency) |
| `encryption` | No | Encryption at rest for persisted step-journal checkpoints |
| `audit` | No | `AuditedPolicy` and GDPR `GdprStepJournal` adapter via `a2a-audit` (`aws-lc-rs`) |
| `audit-ring` | No | Same audit integration backed by `ring` (`crypto-ring`, zero `aws-lc-rs`) |
| `sqlite` | No | SQLite-backed `SqliteStepJournal` (links SQLite driver only) |
| `postgres` | No | PostgreSQL-backed `PostgresStepJournal` (links PostgreSQL driver only) |

## License

Apache-2.0 — see [LICENSE](https://github.com/tomtom215/a2a-rust/blob/main/LICENSE).
