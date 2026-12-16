<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# multi-lang-team

Rust coordinator agent delegating to Python, JavaScript, Go, Java, and Rust worker agents over A2A, plus a 44-cell surface sweep reporting worker reachability per language.

## Run

```bash
cargo run -p multi-lang-team --bin rust-worker &   # Optional local Rust worker
cargo run -p multi-lang-team
```

## Key Environment

- `RUST_WORKER_ADDR`, `A2A_BIND_ADDR` (server-only mode), `A2A_PUBLIC_URL`.

Full walkthrough: [Multi-Language Team](https://a2a-rust.com/examples/multi-lang-team.html).
