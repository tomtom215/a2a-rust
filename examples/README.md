<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Examples

End-to-end runnable examples for the [a2a-rust](https://github.com/tomtom215/a2a-rust) SDK. Nine runnable examples are workspace members (`cargo run -p <pkg>`); six standalone examples (`deploy-agent`, `genai-agent`, `incident-response`, `mcp-agent`, `mcp-bridge`, `rig-agent`) keep separate manifests outside the root workspace so optional third-party dependencies do not unify into workspace builds (`--manifest-path examples/<name>/Cargo.toml`). [`harness/`](harness/) is the shared library (`a2a-example-harness`) that computes the method × binding coverage matrix and hosts `go_sdk_interop`.

Full narrative walkthroughs live in the [Examples Guide](https://a2a-rust.com/examples/overview.html).

## Start Here

```bash
cargo run -p hello-agent   # Smallest complete agent: one file, default features, JSON-RPC on 127.0.0.1:3000
cargo run -p echo-agent    # All 11 A2A methods over all 4 bindings + 5 refusal counter-tests
cargo run -p agent-team    # Full-stack dogfood suite: 100 end-to-end tests + 44-cell surface sweep
```

## All Examples

Run commands from the repository root. "Exits" runs a self-checking demonstration and exits with a status code; "Serves" runs until Ctrl-C / `SIGTERM`.

| Example | What It Shows | Run Command | Optional Requirements | Default Behavior |
|---|---|---|---|---|
| [`hello-agent`](hello-agent/) | Smallest complete agent: executor, Agent Card, and JSON-RPC listener on default SDK features | `cargo run -p hello-agent` | None | Serves |
| [`deploy-agent`](deploy-agent/) | Container/Kubernetes-ready agent: env config, `/health`, `/ready`, `SIGTERM` drain, jemalloc, OTLP/Prometheus, Dockerfile, manifest | `cargo run --manifest-path examples/deploy-agent/Cargo.toml` | PostgreSQL / Docker / Kubernetes | Serves |
| [`echo-agent`](echo-agent/) | All 4 bindings behind one handler; drives all 11 methods over each (44 cells) plus 5 refusal counter-tests | `cargo run -p echo-agent` | None | Exits (`A2A_BIND_ADDR` serves) |
| [`incident-response`](incident-response/) | Three-agent triage (`INPUT_REQUIRED`, delegation, streaming, cancel), 44-cell matrix, and 16 production-hardening checks | `cargo run --manifest-path examples/incident-response/Cargo.toml` | Local model / PostgreSQL | Serves after demo (`INCIDENT_EXIT_WHEN_DONE=1` exits) |
| [`agent-team`](agent-team/) | Five specialized agents over JSON-RPC, REST, and gRPC + 4-binding surface agent: 100 e2e tests + 44-cell matrix | `cargo run -p agent-team` | None | Exits |
| [`resilient-agent`](resilient-agent/) | SQLite restart durability, fault-injection metrics, and two-replica shared PostgreSQL replay and rate limiting | `cargo run -p resilient-agent` | PostgreSQL (`A2A_TEST_POSTGRES_URL`) | Exits |
| [`genai-agent`](genai-agent/) | Multi-provider LLM agent via `genai` over all 4 bindings + 44-cell matrix | `cargo run --manifest-path examples/genai-agent/Cargo.toml` | Model / API key | Exits (`A2A_BIND_ADDR` serves) |
| [`rig-agent`](rig-agent/) | `rig-core` agent with bounded two-tool loop over all 4 bindings + 44-cell matrix | `cargo run --manifest-path examples/rig-agent/Cargo.toml` | Model / API key | Exits (`A2A_BIND_ADDR` serves) |
| [`tool-loop-agent`](tool-loop-agent/) | SDK-native tool calling (`a2a-tool-loop`): `ToolLoopExecutor` + `OpenAiChatModel` + `tool-trace` artifact | `cargo run -p tool-loop-agent -- "How is the billing service doing?"` | OpenAI-compatible server (`TOOL_LOOP_BASE_URL`) | Exits (`cargo test` needs no model) |
| [`live-model`](live-model/) | End-to-end live-model suite: streamed tool loop on 4 bindings, signed cards, provenance, idempotency, budgets, delegation, halt, quorum | `cargo run --release -p live-model` | OpenAI-compatible server (`LIVE_BASE_URL`) | Exits |
| [`mcp-agent`](mcp-agent/) | A2A agent spawning an MCP tool server and deriving Agent Card skills from `tools/list` | `cargo build --manifest-path examples/mcp-agent/Cargo.toml && cargo run --manifest-path examples/mcp-agent/Cargo.toml --bin mcp-a2a-agent` | Model / API key | Exits (`A2A_BIND_ADDR` serves) |
| [`mcp-bridge`](mcp-bridge/) | Exposes a remote A2A agent as an MCP server (`a2a-mcp-bridge`) + `bridge-demo` | `cargo build --manifest-path examples/mcp-bridge/Cargo.toml && cargo run --manifest-path examples/mcp-bridge/Cargo.toml --bin bridge-demo` | None | Exits |
| [`langfuse-agent`](langfuse-agent/) | Two cooperating agents exporting one connected Langfuse trace via `Telemetry` | `cargo run -p langfuse-agent -- "summarise the quarterly report"` | Langfuse (`LANGFUSE_*`) | Exits (`cargo test` needs no network) |
| [`multi-lang-team`](multi-lang-team/) | Rust coordinator delegating to Python, JS, Go, Java, and Rust workers + 44-cell matrix | `cargo run -p multi-lang-team` | Worker agents | Exits (`A2A_BIND_ADDR` serves) |
| [`swarm`](swarm/) | Hierarchical coordinator → supervisor → worker swarm measuring fan-out, retry by `FailureClass`, and cascade cancel | `cargo run --release -p swarm` | Model (`SWARM_LLM_URL`) | Exits |
| [`harness`](harness/) | Shared coverage-matrix library (`a2a-example-harness`), counter-tests, card-URL & telemetry helpers, plus `go_sdk_interop` | `cargo test -p a2a-example-harness` | Go (for `scripts/go_sdk_interop.sh`) | Library + interop binary |

`mcp-agent` and `mcp-bridge` spawn their sibling binary from the build directory, so run `cargo build` before `cargo run --bin ...`.

## Prerequisites & Notes

- **Rust 1.94+** (MSRV, edition 2024). No external `protoc` is needed — protobuf bindings are generated offline in pure Rust via `tools/a2a-codegen` and committed.
- **Telemetry:** `hello-agent` uses `a2a-protocol-sdk` default features only (no `Telemetry` boilerplate) so the entry point stays minimal. Production and harness-backed examples opt into `features = ["otlp"]` and read standard `OTEL_*` variables (`OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_SERVICE_NAME`, or `OTEL_TRACES_EXPORTER=console`); leaving them unset exports nothing.
- **Coverage exit codes:** Examples using `a2a-example-harness` drive all 11 methods in `Method::ALL` across JSON-RPC, HTTP+JSON, gRPC, and custom §12 WebSocket (44 cells) plus 5 refusal counter-tests, returning `0` (complete), `1` (failure), or `2` (matrix gap). Examples with optional external dependencies (`genai-agent`, `rig-agent`, `multi-lang-team`, `resilient-agent`, `swarm`) report unexercised external legs explicitly rather than passing silently.
