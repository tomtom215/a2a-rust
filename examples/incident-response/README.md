<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# incident-response

Three cooperating A2A agents demonstrating multi-turn `INPUT_REQUIRED`, delegation, streaming artifacts, cooperative cancellation, the 44-cell surface matrix, and 16 production-hardening checks.

## Run

```bash
cargo run --manifest-path examples/incident-response/Cargo.toml            # Full 5-act demo
cargo run --manifest-path examples/incident-response/Cargo.toml -- harden  # Act 5 hardening checks only
```

## Key Environment

- `INCIDENT_EXIT_WHEN_DONE=1` (exit after demo), `INCIDENT_MODEL` (default `qwen3.5:0.8b`; optional), `A2A_TEST_POSTGRES_URL` (enables PostgreSQL hardening leg), `INCIDENT_REQUIRE_ALL=1`.

Full walkthrough: [Incident-Response Team](https://a2a-rust.com/examples/incident-response.html).
