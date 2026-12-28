// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Unified outbound HTTP stack for server-side requests (push delivery, JWKS
//! and OIDC discovery, model clients, and OTLP export), sharing proxy rules
//! and custom TLS roots consistently across every outbound caller:
//!
//! - [`proxy`]: the rules (`HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`,
//!   `NO_PROXY`) and the connector that tunnels or forwards by them;
//! - [`resolver`]: name resolution, with a way to fix a host to the addresses
//!   that were checked for the length of a delivery (DNS-rebinding defence for
//!   `https://` webhooks);
//! - [`roots`]: what is trusted (Mozilla's roots plus `SSL_CERT_FILE` and
//!   `SSL_CERT_DIR`) and the `rustls` configuration built from it,
//!   `a2a-protocol-net`'s, shared with the client crate;
//! - [`client`]: the pooled client, tuned for the load balancers in front of
//!   a receiver (a 50 s idle pool, a bounded connect, TCP keepalive).
//!
//! The proxy rules, resolver, and HTTP client are available in every build,
//! including builds with `tls-rustls` disabled.

// `client` is the push, JWKS and model client; OTLP builds its own on the
// connector in `proxy`. Without `tls-rustls` the push client is plaintext and
// dials through `plain` (audit NEW-b-3).
pub mod client;
// Built for tests as well: the mutation run builds with every feature,
// `tls-rustls` among them, which leaves this module out, so every mutant in it
// compiled to nothing and none could be caught (the class audit N8 names).
#[cfg(any(test, not(feature = "tls-rustls")))]
pub mod plain;
pub mod proxy;
pub mod resolver;
#[cfg(feature = "tls-rustls")]
pub use a2a_protocol_net::roots;
