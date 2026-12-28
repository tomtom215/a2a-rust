<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# deploy-agent

Container- and Kubernetes-ready A2A agent with env configuration, `/health` and `/ready` probes, `SIGTERM` graceful draining, jemalloc, OTLP/Prometheus telemetry, Dockerfile, and `deployment.yaml`.

## Run

```bash
cargo run --manifest-path examples/deploy-agent/Cargo.toml
cargo test --manifest-path examples/deploy-agent/Cargo.toml
```

## Key Environment

- `PORT` (default `8080`), `AGENT_URL` (public URL advertised in the Agent Card), `A2A_DATABASE_URL` (optional PostgreSQL URL), `DRAIN_DELAY_SECONDS`, `OTEL_EXPORTER_OTLP_ENDPOINT`.

Full walkthrough (including Docker & Kubernetes steps): [Deploy Agent](https://a2a-rust.com/examples/deploy-agent.html).
