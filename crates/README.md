<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Crates

The `a2a-rust` workspace contains **12 library crates**: **11 publishable crates** with clean dependency boundaries plus local-network `a2a-protocol-discovery` (`publish = false`). Use the umbrella crate (`a2a-protocol-sdk`) for full applications, or depend on individual crates when you only need a subset.

## Crate Map

```text
a2a-protocol-sdk                ← umbrella re-export + prelude
  ├── a2a-protocol-types        ← pure A2A wire types (serde only, no I/O)
  ├── a2a-protocol-net          ← shared outbound proxy rules, ProxyConnector, rustls roots, SSRF
  ├── a2a-protocol-extensions   ← optional a2a-rust.com control-plane wire schemas
  ├── a2a-protocol-telemetry    ← standalone OTLP / Prometheus / Langfuse exporter (no server dep)
  ├── a2a-protocol-client       ← async hyper/tonic/WS client, catalog, balancing, delegation, admin
  ├── a2a-protocol-server       ← server framework, dispatchers, plugins, stores, auth, push, admin
  ├── a2a-swarm                 ← distributed SQLite/PG lease/halt/delegation stores & conformance
  ├── a2a-audit                 ← opt-in hash-chained audit trail, encrypted WAL, GDPR controller
  ├── a2a-tool-loop             ← opt-in bounded LLM tool loop, OpenAI chat model, step journals
  └── a2a-skills                ← opt-in Agent Skills catalog, frontmatter parser, confined reader

a2a-protocol-discovery          ← local-network mDNS / DNS-SD (publish = false)
```

`a2a-protocol-client` and `a2a-protocol-server` are siblings — neither depends on the other.

## Workspace Library Crates

| Crate | Published | Purpose | When to Use |
|---|---|---|---|
| [`a2a-protocol-types`](a2a-protocol-types/) | Yes | Pure A2A wire types, `ProtocolVersion`, optional `proto` / `signing` / `compat-v0` | You need protocol types without the HTTP stack |
| [`a2a-protocol-net`](a2a-protocol-net/) | Yes (`0.17`) | Outbound HTTP proxy rules, fail-closed `ProxyConnector`, rustls roots, PQ TLS, SSRF guards | Shared networking foundation (typically via client/server) |
| [`a2a-protocol-extensions`](a2a-protocol-extensions/) | Yes (`0.17`) | Optional `a2a-rust.com` control-plane schemas (idempotency, leases, budgets, halts, lineage, steering, provenance, approvals, admin, audit) | Integrating control-plane metadata without pulling full server/client crates |
| [`a2a-protocol-telemetry`](a2a-protocol-telemetry/) | Yes (`0.17`) | Standalone OpenTelemetry OTLP / Prometheus / Langfuse exporter (`hyper` + `rustls`) | Exporting OTLP from client-only apps or CLIs without linking `a2a-protocol-server` |
| [`a2a-protocol-client`](a2a-protocol-client/) | Yes | Async client (JSON-RPC, REST, WebSocket, gRPC), discovery, `AgentCatalog`, balancing, delegation, admin clients | Building orchestrators, gateways, CLIs, or test harnesses |
| [`a2a-protocol-server`](a2a-protocol-server/) | Yes | Server framework: `RequestHandler`, dispatchers, plugins, multi-agent router, stores, auth, push, admin | Building A2A-compliant agents |
| [`a2a-audit`](a2a-audit/) | Yes (`0.17`) | Tamper-evident hash-chained `AuditLog`, encrypted WAL, crypto-shredding, GDPR `CallerDataController`, `AuditPlugin` | Regulated/audited deployments requiring verifiable trails and GDPR workflows |
| [`a2a-swarm`](a2a-swarm/) | Yes (`0.17`) | Durable SQLite/PostgreSQL lease, halt, and fenced delegation journal stores + kill-switch conformance | Multi-agent fleets needing durable leases, halts, and crash recovery |
| [`a2a-tool-loop`](a2a-tool-loop/) | Yes (`0.17`) | Bounded LLM tool-calling loop, `OpenAiChatModel`, durable step journals, GenAI telemetry | Running tool-calling LLMs directly inside an `AgentExecutor` |
| [`a2a-skills`](a2a-skills/) | Yes (`0.17`) | Agent Skills discovery, lenient frontmatter parsing, confined resource reading, tool-loop adapters | Loading `SKILL.md` catalogs safely without executing bundled scripts |
| [`a2a-protocol-sdk`](a2a-protocol-sdk/) | Yes | Umbrella crate re-exporting core + feature-gated companion crates and `prelude` | Quick start or full-stack applications |
| [`a2a-protocol-discovery`](a2a-protocol-discovery/) | No (`publish = false`) | Local-network mDNS / DNS-SD (`_a2a._tcp.local.`) announcement and discovery | LAN discovery in local development or private networks |

## Choosing Features

Every feature is defined on its owning crate and forwarded by `a2a-protocol-sdk`. See each crate's README or the [Installation & Feature Flags guide](https://a2a-rust.com/getting-started/installation.html) for the complete matrix, and [ADR-0001](../docs/adr/0001-workspace-crate-structure.md) for the workspace layering rationale.

## License

Apache-2.0 — see [LICENSE](../LICENSE).
