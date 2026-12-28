<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# swarm

Hierarchical coordinator → supervisor → worker swarm over real A2A calls measuring fan-out throughput, `FailureClass`-driven retry, and cascade cancellation (with a control arm).

## Run

```bash
cargo run --release -p swarm
```

## Key Environment

- `SWARM_JOBS`, `SWARM_WORKERS`, `SWARM_SUPERVISORS`, `SWARM_INFLIGHT`, `SWARM_LLM_URL` (optional OpenAI-compatible chat endpoint enabling the live LLM leg), `SWARM_DEBUG`.

Full walkthrough: [Swarm](https://a2a-rust.com/examples/swarm.html).
