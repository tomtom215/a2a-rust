<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# hello-agent

Smallest complete A2A agent: one file, `a2a_protocol_sdk::prelude::*` on default features alone, serving JSON-RPC and `/.well-known/agent-card.json` on `127.0.0.1:3000`.

## Run

```bash
cargo run -p hello-agent
cargo test -p hello-agent
```

Send a message from another terminal:

```bash
cargo run -p a2a-cli -- send http://127.0.0.1:3000 "Ada"
```

Full walkthrough: [Hello Agent](https://a2a-rust.com/examples/hello-agent.html).
