# Generated API Documentation

Release API documentation is hosted directly on [docs.rs](https://docs.rs/a2a-protocol-sdk)
with all features enabled. Unreleased `main`-branch rustdoc is built on every
deploy and served under [`/dev/api/`](/dev/api/).

**→ [Browse `a2a-protocol-sdk` on docs.rs](https://docs.rs/a2a-protocol-sdk)** · **→ [Browse `main` rustdoc (`/dev/api/`)](/dev/api/)**

| Crate | Published release (docs.rs) | `main` branch (`/dev/api/`) | Role |
|---|---|---|---|
| `a2a-protocol-sdk` | [docs.rs/a2a-protocol-sdk](https://docs.rs/a2a-protocol-sdk) | [/dev/api/a2a_protocol_sdk/](/dev/api/a2a_protocol_sdk/index.html) | Umbrella re-export and prelude |
| `a2a-protocol-types` | [docs.rs/a2a-protocol-types](https://docs.rs/a2a-protocol-types) | [/dev/api/a2a_protocol_types/](/dev/api/a2a_protocol_types/index.html) | Wire types (`serde` only; optional `proto`, `signing`, `compat-v0`) |
| `a2a-protocol-extensions` | [docs.rs/a2a-protocol-extensions](https://docs.rs/a2a-protocol-extensions) | [/dev/api/a2a_protocol_extensions/](/dev/api/a2a_protocol_extensions/index.html) | Optional `a2a-rust.com` control-plane extension types |
| `a2a-protocol-net` | [docs.rs/a2a-protocol-net](https://docs.rs/a2a-protocol-net) | [/dev/api/a2a_protocol_net/](/dev/api/a2a_protocol_net/index.html) | Shared outbound HTTP proxy connector and TLS root store |
| `a2a-protocol-telemetry` | [docs.rs/a2a-protocol-telemetry](https://docs.rs/a2a-protocol-telemetry) | [/dev/api/a2a_protocol_telemetry/](/dev/api/a2a_protocol_telemetry/index.html) | Standalone OpenTelemetry OTLP, Prometheus, and Langfuse exporter |
| `a2a-protocol-client` | [docs.rs/a2a-protocol-client](https://docs.rs/a2a-protocol-client) | [/dev/api/a2a_protocol_client/](/dev/api/a2a_protocol_client/index.html) | Client, transports, balancing, delegation, and `AgentCatalog` |
| `a2a-protocol-server` | [docs.rs/a2a-protocol-server](https://docs.rs/a2a-protocol-server) | [/dev/api/a2a_protocol_server/](/dev/api/a2a_protocol_server/index.html) | Handler, dispatchers, plugins, router, stores, and admin plane |
| `a2a-audit` | [docs.rs/a2a-audit](https://docs.rs/a2a-audit) | [/dev/api/a2a_audit/](/dev/api/a2a_audit/index.html) | Hash-chain audit log, encrypted WAL, privacy, GDPR controller |
| `a2a-swarm` | [docs.rs/a2a-swarm](https://docs.rs/a2a-swarm) | [/dev/api/a2a_swarm/](/dev/api/a2a_swarm/index.html) | Durable lease/halt/delegation stores and kill-switch conformance |
| `a2a-tool-loop` | [docs.rs/a2a-tool-loop](https://docs.rs/a2a-tool-loop) | [/dev/api/a2a_tool_loop/](/dev/api/a2a_tool_loop/index.html) | Bounded LLM tool loop, OpenAI chat client, step journals |
| `a2a-skills` | [docs.rs/a2a-skills](https://docs.rs/a2a-skills) | [/dev/api/a2a_skills/](/dev/api/a2a_skills/index.html) | Agent Skills discovery, confined reader, tool-loop integration |

Legacy `/api/<crate>/...` URLs continue to redirect to the corresponding
release page on docs.rs. Both docs.rs and `/dev/api/` build with
`--all-features` and `--cfg docsrs`, so feature-gated items display the flag
that enables them.

## Why this exists

The [API Quick Reference](./api-reference.md) is a hand-curated selection —
useful as a starting point, and deliberately not exhaustive. For the exact
signature of an item, read the generated documentation: rustdoc is generated
from the code, so unlike a hand-written page it cannot drift.

The `/dev/api/` build runs with `-D warnings`, meaning a broken intra-doc link
fails the deploy rather than shipping a dead link.

## `a2a-protocol-slimrpc` (Retired)

The experimental SLIMRPC binding has been retired from this repository — see
[its chapter](../bindings/slimrpc.md) for details and migration to the A2A
project's first-party `a2a-slimrpc` crate.
