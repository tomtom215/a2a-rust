<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# agent-team

Full-stack SDK dogfood suite: deploys five specialized A2A agents over JSON-RPC, REST, and gRPC, runs 100 end-to-end tests, and sweeps all 11 methods over all 4 bindings (exit `0` complete, `1` failure, `2` gap).

## Run

```bash
cargo run -p agent-team
RUST_LOG=debug cargo run -p agent-team --features tracing
```

## Features

- Default features enable `websocket`, `grpc`, `axum`, `sqlite`, `signing`, and `otel` (`--all-features` adds `tracing`).

Full walkthrough: [Agent Team](https://a2a-rust.com/examples/agent-team.html).
