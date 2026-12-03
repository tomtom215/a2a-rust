<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# a2a-protocol-net

The outbound-HTTP primitives `a2a-protocol-client` and `a2a-protocol-server`
share, written once:

- `proxy`: the rules `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY` and `NO_PROXY`
  give, read as curl and Go's `net/http` read them, with loopback exempt
  unless `A2A_PROXY_LOOPBACK` says otherwise;
- `connector` (feature `tls-rustls`): the connector that sends each
  destination straight, through a `CONNECT` tunnel with TLS inside, or to a
  forward proxy, over the caller's own TCP connector and resolver;
- `roots` (feature `tls-rustls`): Mozilla's roots plus the certificates
  `SSL_CERT_FILE` and `SSL_CERT_DIR` name, and the `ring`-backed rustls
  configuration built from them.

It is a dependency of the client and server crates, not an API of its own:
use those crates' facades (`a2a_protocol_client::tls`, the server's push
sender and `Telemetry`). It is versioned and released together with them.
