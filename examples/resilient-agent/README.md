<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# resilient-agent

Demonstrates durability across handler restarts (SQLite), fault injection metrics, and two-replica shared state (in-memory and PostgreSQL replay + rate limiting) with explicit assertions on SDK boundaries.

## Run

```bash
cargo run -p resilient-agent
cargo test -p resilient-agent --all-features
```

## Key Environment

- `A2A_TEST_POSTGRES_URL` (runs Act 3 PostgreSQL multi-replica checks; otherwise reported `[NOT RUN]`), `RESILIENT_REQUIRE_ALL=1` (fails if any leg is skipped).

Full walkthrough: [Resilient Agent](https://a2a-rust.com/examples/resilient-agent.html).
