# Generated API Documentation

Full rustdoc for the published crates is built from `main` on every
deploy and published under [`/dev/api/`](/dev/api/). A release's API
documentation is the one docs.rs builds from the published crate: `/api/` and
`/vX.Y/api/` redirect to it, and old `/api/<crate>/...` links are sent there
by the 404 page.

**→ [Browse the API documentation](/api/)**

| Crate | Documentation |
|---|---|
| `a2a-protocol-sdk` | [/api/a2a_protocol_sdk/](/api/a2a_protocol_sdk/index.html) — umbrella re-export and prelude |
| `a2a-protocol-types` | [/api/a2a_protocol_types/](/api/a2a_protocol_types/index.html) — wire types, `serde` only |
| `a2a-protocol-extensions` | [/api/a2a_protocol_extensions/](/api/a2a_protocol_extensions/index.html) — optional `a2a-rust.com` control-plane extension types |
| `a2a-protocol-net` | [/api/a2a_protocol_net/](/api/a2a_protocol_net/index.html) — shared outbound HTTP proxy connector and TLS root store |
| `a2a-protocol-telemetry` | [/api/a2a_protocol_telemetry/](/api/a2a_protocol_telemetry/index.html) — OpenTelemetry OTLP traces, metrics, and logs exporter |
| `a2a-protocol-client` | [/api/a2a_protocol_client/](/api/a2a_protocol_client/index.html) — client, transports, and `AgentCatalog` |
| `a2a-protocol-server` | [/api/a2a_protocol_server/](/api/a2a_protocol_server/index.html) — handler, dispatchers, plugins, router, stores |
| `a2a-audit` | [/api/a2a_audit/](/api/a2a_audit/index.html) — hash-chain audit log, encrypted WAL, privacy, GDPR controller |
| `a2a-swarm` | [/api/a2a_swarm/](/api/a2a_swarm/index.html) — durable lease/halt/delegation stores and kill-switch conformance |
| `a2a-tool-loop` | [/api/a2a_tool_loop/](/api/a2a_tool_loop/index.html) — bounded LLM tool loop, OpenAI chat client, step journals |
| `a2a-skills` | [/api/a2a_skills/](/api/a2a_skills/index.html) — Agent Skills discovery, confined reader, tool-loop integration |

The `/dev/api/` build uses `--all-features`, so feature-gated items appear
with the flag that enables them; docs.rs builds each crate with all features
too.

## Why this exists

The [API Quick Reference](./api-reference.md) is a hand-curated selection —
useful as a starting point, and deliberately not exhaustive. For the exact
signature of an item, read the generated documentation: rustdoc is generated
from the code, so unlike a hand-written page it cannot drift.

The `/dev/api/` build runs with `-D warnings`, meaning a broken intra-doc link
fails the deploy rather than shipping a dead link.

## `a2a-protocol-slimrpc` (Retired)

`bindings/a2a-protocol-slimrpc` has been retired from this repository — see
[its chapter](../bindings/slimrpc.md) for details and migration to the A2A
project's first-party `a2a-slimrpc` crate.
