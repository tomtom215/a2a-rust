<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# a2a-example-harness

Shared library (`publish = false`) providing the method × binding coverage matrix, capability counter-tests, card-URL resolution, and OTLP telemetry wiring used across the workspace examples, plus the `go_sdk_interop` client binary.

## Helpers & Modules

- **`Matrix`, `Binding`, `Excuse`, `run_surface`:** Drives all 11 A2A methods (`Method::ALL`) across JSON-RPC, HTTP+JSON, gRPC, and custom §12 WebSocket, computes coverage without gaps, and returns exit code `0` (complete), `1` (call/counter-test failure), or `2` (missing matrix cell).
- **`sweep` & `counter`:** Executes the 11-method sweep per binding and 5 specification refusal counter-tests (`TaskNotFound`, undeclared `pushNotifications`, `extendedAgentCard`, and `streaming`).
- **`endpoints` (`Endpoints`, `interfaces`):** Builds canonical `AgentInterface` lists from listening endpoints without hand-typed binding strings.
- **`card_url::card_url`:** Resolves `A2A_PUBLIC_URL` (falling back to `http://localhost:<port>` for wildcard binds so cards never advertise `0.0.0.0` or `[::]`).
- **`telemetry::init`:** Initializes `Telemetry` from standard `OTEL_*` environment variables and installs the tracing subscriber.
- **`src/bin/go_sdk_interop.rs`:** Drives the sweep and interop assertions against an `a2a-go` agent (`scripts/go_sdk_interop.sh`).

## Consumers

Consumed by `examples/echo-agent`, `examples/genai-agent`, `examples/incident-response`, `examples/mcp-agent` (`card_url`), `examples/multi-lang-team`, `examples/rig-agent`, and `tck/sut` (`telemetry`).

## Run & Test

```bash
cargo test -p a2a-example-harness
cargo run -p a2a-example-harness --bin go_sdk_interop -- http://127.0.0.1:19312
```

Full walkthrough: [Example Harness and Go Interop](https://a2a-rust.com/examples/harness.html).
