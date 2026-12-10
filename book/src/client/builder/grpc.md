<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# gRPC client

A client for an agent that serves the gRPC binding, built from the same `ClientBuilder` with `build_grpc()`, or from a `GrpcTransport` you construct yourself.

> Requires the `grpc` feature: `a2a-protocol-client = { version = "0.17", features = ["grpc"] }`
>
> An `https://` endpoint, or a card's bare `host:port` on a host other than
> loopback (dialled with TLS by default), also needs the `grpc-tls` feature
> (`features = ["grpc-tls"]` includes `grpc`); without it `build_grpc` fails with
> "gRPC over TLS needs the `grpc-tls` feature".

`ClientBuilder::new(url).build_grpc().await?` (or
`ClientBuilder::from_card(&card)?.build_grpc().await?` /
`ClientBuilder::connect(url).await?.build_grpc().await?`) builds a gRPC client
that inherits this builder's timeouts, limits, bare-address policy, keep-alive
settings, and TLS configuration. Unlike `build()`, `build_grpc()` is `async`
because it dials the HTTP/2 channel at build time. A transport passed to
`with_custom_transport` keeps only its own `GrpcTransportConfig`.

> **Message-size default difference:** `ClientBuilder::build_grpc()` sets gRPC's
> inbound `max_message_size` to `ClientConfig::max_response_size` (**32 MiB** by
> default, controlled via `with_max_response_size`) so payload caps match the
> HTTP bindings. Constructing `GrpcTransportConfig::default()` directly uses
> tonic's **4 MiB** default until you raise it with `with_max_message_size`.

## Building with `ClientBuilder::build_grpc`

```rust,no_run
# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
use a2a_protocol_client::{ClientBuilder, GrpcBareAddressScheme};
use std::time::Duration;

let client = ClientBuilder::connect("https://agent.example.com")
    .await?
    .with_timeout(Duration::from_secs(30))
    .with_send_timeout(Duration::from_secs(300))
    .with_grpc_bare_address_scheme(GrpcBareAddressScheme::HttpsExceptLoopback)
    .with_grpc_keep_alive(Duration::from_secs(60), Duration::from_secs(20))
    .build_grpc()
    .await?;
# drop(client);
# Ok(())
# }
```

## Keep-alive

By default, gRPC connections send no HTTP/2 `PING` frames. When a client sits
behind an L4 load balancer or NAT gateway with a short idle timeout, enable
periodic keep-alive pings so long, silent streams are not dropped and vanished
peers are detected promptly:

- On `ClientBuilder`: `with_grpc_keep_alive(interval, timeout)`
- On `GrpcTransportConfig`: `with_http2_keep_alive(interval, timeout)`

Keep-alive `PING`s are hop-by-hop (they refresh only the hop to the nearest
proxy). Some servers — notably `grpc-go`, which defaults to a 5-minute minimum
ping interval — send `GOAWAY` (`ENHANCE_YOUR_CALM`) if a client pings too
frequently, so choose an `interval` compatible with the strictest server or
proxy on your path.

## TLS and bare addresses

An A2A card's gRPC interface `url` is often a bare `host:port` target with no
scheme. `with_grpc_bare_address_scheme` (or
`GrpcTransportConfig::with_bare_address_scheme`) decides how bare addresses are
dialled:

- `GrpcBareAddressScheme::HttpsExceptLoopback` (**default**): TLS (`https://`)
  for all hosts except loopback (`localhost`, `127.0.0.0/8`, `::1`), which dial
  plaintext.
- `GrpcBareAddressScheme::Https`: TLS for every bare address, loopback included.
- `GrpcBareAddressScheme::Http`: plaintext for every bare address (for private
  service-mesh or local Docker networks that terminate TLS externally).

Addresses that already include `http://` or `https://` are used verbatim.

With the `grpc-tls` feature, `build_grpc()` trusts the bundled Mozilla roots
plus `SSL_CERT_FILE` / `SSL_CERT_DIR` by default. To add a private CA or a
client certificate for mutual TLS **while preserving those default roots**,
build a `ClientTlsConfig` with `transport::grpc::tls_config_from_pem` and pass
it to `ClientBuilder::with_grpc_tls_config` (or
`GrpcTransportConfig::with_tls_config`):

```rust,no_run
# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
use a2a_protocol_client::ClientBuilder;
use a2a_protocol_client::transport::grpc::tls_config_from_pem;

# let ca_pem: &[u8] = b"";
# let client_cert_pem: &[u8] = b"";
# let client_key_pem: &[u8] = b"";
let tls = tls_config_from_pem(
    Some(ca_pem),
    Some((client_cert_pem, client_key_pem)),
);

let client = ClientBuilder::new("https://agent.example.com:50051")
    .with_grpc_tls_config(tls)
    .build_grpc()
    .await?;
# drop(client);
# Ok(())
# }
```

Passing a manually constructed `tonic::transport::ClientTlsConfig` to
`with_grpc_tls_config` replaces the default root store with exactly what you
supplied.

## Constructing `GrpcTransport` directly

To manage the transport yourself, use `GrpcTransport::connect()` or
`GrpcTransport::connect_with_config()` with `with_custom_transport()`:

```rust,no_run
# use a2a_protocol_sdk::client::ClientBuilder;
# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
use a2a_protocol_client::GrpcTransport;

let transport = GrpcTransport::connect("http://127.0.0.1:50051").await?;
let client = ClientBuilder::new("http://127.0.0.1:50051")
    .with_custom_transport(transport)
    .build()?;
# drop(client);
# Ok(())
# }
```

Configure `GrpcTransportConfig` directly when you need fine-grained control over
unary timeouts, blocking send timeouts, TCP connect timeouts, keep-alives,
message limits, or stream buffering:

```rust,no_run
# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
use a2a_protocol_client::transport::grpc::{GrpcTransport, GrpcTransportConfig};
use std::time::Duration;

let config = GrpcTransportConfig::default()
    .with_timeout(Duration::from_secs(60))               // Unary calls (default: 30s)
    .with_send_timeout(Duration::from_secs(600))         // Blocking SendMessage (default: 10 min)
    .with_connect_timeout(Duration::from_secs(5))        // Connect timeout (default: 10s)
    .with_max_message_size(8 * 1024 * 1024)              // Inbound cap (default: 4 MiB direct)
    .with_stream_channel_capacity(128)                   // Stream buffer (default: 64)
    .with_http2_keep_alive(Duration::from_secs(60), Duration::from_secs(20));

let transport = GrpcTransport::connect_with_config(
    "https://agent.example.com:50051",
    config,
).await?;
# drop(transport);
# Ok(())
# }
```
