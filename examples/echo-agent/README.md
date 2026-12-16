<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# echo-agent

Serves JSON-RPC, HTTP+JSON, gRPC, and WebSocket behind one `RequestHandler`, drives all 11 A2A methods over each binding (44 cells) plus 5 refusal counter-tests, and exits non-zero on any gap.

## Run

```bash
cargo run -p echo-agent                                   # Self-driving 44-cell sweep + counter-tests
A2A_BIND_ADDR=127.0.0.1:8080 cargo run -p echo-agent      # Server-only mode
```

## Key Environment

- `A2A_BIND_ADDR`, `A2A_GRPC_BIND_ADDR`, `A2A_WS_BIND_ADDR`, `A2A_PUBLIC_URL`, `A2A_INTEROP_CARD=1`.

Full walkthrough: [Echo Agent](https://a2a-rust.com/examples/echo-agent.html).
