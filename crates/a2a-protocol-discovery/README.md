<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# a2a-protocol-discovery

Local-network A2A agent announcement and discovery over multicast DNS / DNS-SD (`_a2a._tcp.local.`, RFC 6762 / RFC 6763).

Part of [a2a-rust](https://github.com/tomtom215/a2a-rust) — an independent Rust SDK for the Agent2Agent (A2A) protocol.
**Status: unpublished (`publish = false`)** — built from source via the workspace or git.
[Repository](https://github.com/tomtom215/a2a-rust/tree/main/crates/a2a-protocol-discovery) · [Guide](https://a2a-rust.com/concepts/agent-cards/local-discovery.html) · [ADR 0029](https://github.com/tomtom215/a2a-rust/blob/main/docs/adr/0029-local-network-discovery.md)

## Installation

```toml
[dependencies]
a2a-protocol-discovery = { git = "https://github.com/tomtom215/a2a-rust" }
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
```

## Quick Start

```rust,no_run
use std::time::Duration;

use a2a_protocol_discovery::{Advertisement, Announcer, discover};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let _announcer = Announcer::announce(&Advertisement::new("echo", 8080))?;

    for agent in discover(Duration::from_secs(2)).await? {
        let card = agent.fetch_card(Default::default()).await?;
        println!("{} at {:?}", card.name, agent.card_urls());
    }
    Ok(())
}
```

Run the bundled browser example from a workspace checkout:

```bash
cargo run -p a2a-protocol-discovery --example browse
```

## Public API

| Item | Purpose |
|---|---|
| `Announcer` / `Advertisement` / `Scheme` | Announces an agent's `_a2a._tcp.local.` service instance with `path=` and `scheme=` TXT records |
| `Browser` / `DiscoveryEvent` / `DiscoveryOptions` | Streams live local-network announcements with configurable multicast port, IPv4-only mode, and agent cap |
| `DiscoveredAgent` / `discover` / `discover_with_options` | Bounded one-shot discovery and Agent Card resolution via `a2a-protocol-client` |
| `txt` | TXT record key/value parsing and formatting helpers |

## Features

| Feature | Default | Purpose |
|---|---|---|
| `tls-rustls` | Yes | Enables HTTPS card fetching via `a2a-protocol-client/tls-rustls` |

## Security Note

mDNS is unauthenticated: any host on the local link can announce any name or URL. Require signed Agent Cards (`CardFetchOptions::with_signature_keys`) whenever discovered endpoints govern trust decisions.

## License

Apache-2.0 — see [LICENSE](https://github.com/tomtom215/a2a-rust/blob/main/LICENSE).
