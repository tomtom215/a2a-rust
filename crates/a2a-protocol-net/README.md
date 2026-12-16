<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# a2a-protocol-net

Shared outbound-HTTP primitives for `a2a-protocol-client`, `a2a-protocol-server`, and `a2a-protocol-telemetry`: proxy rules, fail-closed `ProxyConnector`, rustls roots, post-quantum TLS policy, and SSRF guards.

Part of [a2a-rust](https://github.com/tomtom215/a2a-rust) — an independent Rust SDK for the Agent2Agent (A2A) protocol.
[crates.io](https://crates.io/crates/a2a-protocol-net) · [API Docs](https://docs.rs/a2a-protocol-net) · [Guide](https://a2a-rust.com)

## Installation

```toml
[dependencies]
a2a-protocol-net = "0.17"
```

*Preparing for first crates.io publication in `0.17`; from `main`, use `{ git = "https://github.com/tomtom215/a2a-rust" }`. Most applications use `a2a-protocol-client`, `a2a-protocol-server`, or `a2a-protocol-sdk` directly.*

## Quick Start

```rust
use std::net::Ipv4Addr;

use a2a_protocol_net::ssrf::{is_cloud_imds_v4, is_non_public_v4};

fn main() {
    assert!(is_cloud_imds_v4(Ipv4Addr::new(169, 254, 169, 254)));
    assert!(is_non_public_v4(Ipv4Addr::new(10, 0, 0, 1)));
    assert!(!is_non_public_v4(Ipv4Addr::new(93, 184, 216, 34)));
}
```

## Modules

| Module | Purpose |
|---|---|
| `proxy` | `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`, and `NO_PROXY` rules matching curl / Go `net/http` (loopback exempt unless `A2A_PROXY_LOOPBACK` is set) |
| `ssrf` | Canonical IPv4/IPv6 special-purpose range tables, cloud IMDS detection, and HTTP(S) URL structural checks |
| `connector` | Fail-closed `ProxyConnector` supporting direct, `CONNECT` tunnel, and forward-proxy routing (`tls-rustls*`) |
| `roots` | Bundled Mozilla roots plus `SSL_CERT_FILE` / `SSL_CERT_DIR` loading (`tls-rustls*`) |
| `pq_tls` | `PostQuantumTlsPolicy` (`HybridPreferred`, `HybridRequired`, `Cnsa20`), `require_fips`, and negotiation telemetry (`tls-rustls*`) |
| `compression` | Bounded HTTP wire compression and streaming decompression for `gzip`, `zstd`, and `br` (`compression`) |

## Features

| Feature | Default | Purpose |
|---|---|---|
| `tls-rustls` | Yes | `connector`, `roots`, and `pq_tls` backed by `rustls` + `aws-lc-rs` (post-quantum TLS 1.3 preferred) |
| `tracing` | Yes | Structured diagnostic tracing (`default-features = false` compiles it out) |
| `crypto-aws-lc-rs` | Yes (via `tls-rustls`) | `aws-lc-rs` cryptographic backend with `prefer-post-quantum` |
| `crypto-ring` | No | Opt-in `ring` fallback cryptographic backend |
| `tls-rustls-ring` | No | `connector`, `roots`, and `pq_tls` backed by `rustls` + `ring` |
| `tls-rustls-custom` | No | TLS primitives without selecting a default `rustls` crypto provider |
| `compression` | No | Opt-in `gzip`, `zstd`, and `br` HTTP wire compression |

## License

Apache-2.0 — see [LICENSE](https://github.com/tomtom215/a2a-rust/blob/main/LICENSE).
