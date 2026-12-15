// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The outbound-HTTP primitives `a2a-protocol-client` and
//! `a2a-protocol-server` share: one implementation of each, where until
//! 0.16.0 each crate held a copy and `scripts/check_net_copies.py` held the
//! copies equal (audit N-B-1: the server's push sender, JWKS and model client
//! went without proxy and root-store support for two days after the client
//! had both, because a fix in one copy did not reach the other).
//!
//! - [`proxy`]: the rules `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY` and
//!   `NO_PROXY` give, from an injected environment;
//! - [`connector`] (feature `tls-rustls`): the connector that sends each
//!   destination straight, through a `CONNECT` tunnel with TLS inside, or to a
//!   forward proxy, generic over the caller's resolver, so the server keeps
//!   its pinning resolver (audit D-13, SEC-13) and the client its bounded one;
//! - [`roots`] (feature `tls-rustls`): Mozilla's roots plus the certificates
//!   `SSL_CERT_FILE` and `SSL_CERT_DIR` name;
//! - [`ssrf`]: canonical IP, host, and URL SSRF classification shared by the
//!   client, server, and discovery crates.
//!
//! What differs between the two crates stays in them: the server's explicit
//! proxy setting for OTLP and its DNS pins, the client's WebSocket and gRPC
//! tunnels and its public TLS builders.

#![deny(missing_docs)]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(clippy::all, clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
#![cfg_attr(test, allow(clippy::too_many_lines, clippy::unreachable))]

// The README's code blocks compile as doctests, as every published crate's do
// (`scripts/check_readme_doctests.py`).
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

#[macro_use]
mod trace;

#[cfg(feature = "compression")]
pub mod compression;
#[cfg(any(
    feature = "tls-rustls",
    feature = "tls-rustls-ring",
    feature = "tls-rustls-custom"
))]
pub mod connector;
#[cfg(any(
    feature = "tls-rustls",
    feature = "tls-rustls-ring",
    feature = "tls-rustls-custom"
))]
pub mod pq_tls;
pub mod proxy;
#[cfg(any(
    feature = "tls-rustls",
    feature = "tls-rustls-ring",
    feature = "tls-rustls-custom"
))]
pub mod roots;
pub mod ssrf;

#[cfg(any(
    feature = "tls-rustls",
    feature = "tls-rustls-ring",
    feature = "tls-rustls-custom"
))]
pub use pq_tls::{
    PostQuantumTlsPolicy, TlsNegotiationReport, TlsPolicyError, is_post_quantum_kx_group,
    observe_tls_negotiation, protocol_versions_for_policy, provider_for_policy, require_fips,
};

#[cfg(test)]
mod test_tracing;
