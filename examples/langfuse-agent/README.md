<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# langfuse-agent

Two cooperating A2A agents exporting one connected distributed trace into Langfuse via `Telemetry::builder().with_langfuse(Langfuse::from_env()?)` with no manual span boilerplate in either executor.

## Run

```bash
cargo run -p langfuse-agent -- "summarise the quarterly report"
cargo test -p langfuse-agent   # Verifies trace structure offline with no Langfuse server
```

## Key Environment

- `LANGFUSE_BASE_URL`, `LANGFUSE_PUBLIC_KEY`, `LANGFUSE_SECRET_KEY` (or `OTEL_SDK_DISABLED=true` to run without exporting).

Full walkthrough: [Langfuse Agent](https://a2a-rust.com/examples/langfuse-agent.html).
