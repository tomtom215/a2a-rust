<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Maintainer Handoff

> Historical session notes live in `git log` and [`docs/handoff-history.md`](handoff-history.md).
> Authoritative machine-verified state lives in executable gates, not prose:

## Now

- **Open / closed findings**: [`docs/backlog/register.json`](backlog/register.json) (`python3 scripts/check_backlog.py`)
- **A2A v1.0.1 spec conformance ledger**: [`docs/compliance/spec-ledger.json`](compliance/spec-ledger.json) (`python3 scripts/check_spec_ledger.py`)
- **RFC compliance ledger**: [`docs/compliance/rfc-ledger.json`](compliance/rfc-ledger.json) (`python3 scripts/check_rfc_ledger.py`)
- **Regulatory control map**: [`docs/compliance/controls.toml`](compliance/controls.toml) (`python3 scripts/check_compliance_map.py --check`)
- **CI gate runner**: `scripts/preflight.sh --quick` / `scripts/preflight.sh`
- **Workspace crates**:
  - `crates/a2a-protocol-types` — pure A2A v1.0 wire types (`signing`, `proto`)
  - `crates/a2a-protocol-extensions` — optional `a2a-rust.com` control-plane extensions (`signing`, `audit`)
  - `crates/a2a-protocol-net` — shared proxy rules, connector, TLS root store
  - `crates/a2a-protocol-telemetry` — standalone OTLP traces/metrics/logs exporter (`prometheus`, `otlp-json`)
  - `crates/a2a-protocol-client` — A2A HTTP/WebSocket/gRPC client (`testing`)
  - `crates/a2a-protocol-server` — A2A server framework (`conformance`, `sqlite`, `postgres`, `axum`, `grpc`, `websocket`, `otlp`, `tool-loop`, `skills`, `auth-jwt`, `encryption`, `audit`)
  - `crates/a2a-protocol-sdk` — slim umbrella facade (`default = ["tls-rustls", "tracing", "otel", "webhook"]`; opt-in `otlp`, `proto`, `testing`, `conformance`)
  - `tools/a2a-cli` — CLI client depending on `a2a-protocol-client` + `a2a-protocol-telemetry` (no server dependency)
  - Standalone out-of-workspace examples: `examples/deploy-agent`, `examples/genai-agent`, `examples/incident-response`
