// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The HTTP bindings' transports, and the HTTP client each sends through.

use std::sync::Arc;

use super::{GRPC_NOT_SYNC, PoolHandle, WS_NOT_SYNC};
use crate::builder::selection::canonical_binding;
use crate::config::{BINDING_GRPC, BINDING_HTTP_JSON, BINDING_JSONRPC, ClientConfig};
use crate::error::{ClientError, ClientResult};
use crate::origin::OriginState;
use crate::transport::{JsonRpcTransport, RestTransport, Transport};
#[allow(deprecated)]
use a2a_protocol_types::WEBSOCKET_BINDING_URI;

/// Constructs the HTTP transport for `binding` at `endpoint`.
///
/// `binding` is matched ignoring ASCII case. `HTTP+JSON` is the spec name
/// for the REST binding and `REST` the legacy alias; a card published by an
/// official Go/Python/Java SDK advertises the spec name, so both resolve to
/// the REST transport.
pub(super) fn http_transport(
    config: &ClientConfig,
    pool: Option<&PoolHandle>,
    http2_keep_alive: Option<(std::time::Duration, std::time::Duration)>,
    binding: &str,
    endpoint: &str,
) -> ClientResult<Box<dyn Transport>> {
    build_http_transport(config, binding, endpoint, None, || {
        http_client(config, pool, http2_keep_alive, endpoint)
    })
}

/// [`http_transport`] with the HTTP client `client` makes, asked for only
/// once the binding is known to be one this builds.
pub(super) fn build_http_transport(
    config: &ClientConfig,
    binding: &str,
    endpoint: &str,
    load_origin: Option<Arc<OriginState>>,
    client: impl FnOnce() -> ClientResult<crate::transport::HttpClient>,
) -> ClientResult<Box<dyn Transport>> {
    crate::builder::selection::validate_binding_protocol_version(binding, config.protocol_version)?;
    match canonical_binding(binding) {
        Some(BINDING_JSONRPC) => {
            let transport = JsonRpcTransport::from_client(
                endpoint,
                client()?,
                config.request_timeout,
                config.stream_connect_timeout,
            )?
            .with_max_response_size(config.max_response_size)
            .with_send_timeout(config.send_timeout)
            .with_protocol_version(config.protocol_version)
            .with_load_origin(load_origin);
            #[cfg(feature = "compression")]
            let transport = match &config.http_compression {
                Some(comp) => transport.with_compression(comp.clone()),
                None => transport,
            };
            Ok(Box::new(transport))
        }
        Some(BINDING_HTTP_JSON) => {
            let mut transport = RestTransport::from_client(
                endpoint,
                client()?,
                config.request_timeout,
                config.stream_connect_timeout,
            )?
            .with_max_response_size(config.max_response_size)
            .with_send_timeout(config.send_timeout)
            .with_protocol_version(config.protocol_version)
            .with_load_origin(load_origin);
            if config.subscribe_method_explicit {
                transport = transport.with_subscribe_method(config.subscribe_method);
            }
            #[cfg(feature = "compression")]
            let transport = match &config.http_compression {
                Some(comp) => transport.with_compression(comp.clone()),
                None => transport,
            };
            Ok(Box::new(transport))
        }
        Some(BINDING_GRPC) => Err(ClientError::Config(GRPC_NOT_SYNC.into())),
        #[allow(deprecated)]
        Some(ws) if ws == WEBSOCKET_BINDING_URI => Err(ClientError::Config(WS_NOT_SYNC.into())),
        _ => Err(ClientError::Config(format!(
            "unknown protocol binding: {binding}"
        ))),
    }
}

/// The HTTP client for a transport to `endpoint`: the pool's, when the
/// builder was given one, and otherwise one of its own as `config.tls` asks.
pub(super) fn http_client(
    config: &ClientConfig,
    pool: Option<&PoolHandle>,
    http2_keep_alive: Option<(std::time::Duration, std::time::Duration)>,
    endpoint: &str,
) -> ClientResult<crate::transport::HttpClient> {
    use crate::config::TlsConfig;

    #[cfg(feature = "tls-rustls")]
    if let Some(pool) = pool {
        return Ok(pool.client());
    }
    // Without `tls-rustls` a pool cannot exist.
    #[cfg(not(feature = "tls-rustls"))]
    let _ = pool;

    let https = endpoint
        .get(..8)
        .is_some_and(|s| s.eq_ignore_ascii_case("https://"));
    if matches!(config.tls, TlsConfig::Disabled) && https {
        return Err(ClientError::InvalidEndpoint(format!(
            "{endpoint} is https:// and TLS is disabled (ClientBuilder::without_tls)"
        )));
    }
    #[cfg(feature = "tls-rustls")]
    {
        let tls = match &config.tls {
            TlsConfig::Custom(tls) => (**tls).clone(),
            _ => crate::tls::default_tls_config(),
        };
        Ok(crate::https_client::build_https_client_with_options(
            tls,
            config.connection_timeout,
            http2_keep_alive,
        ))
    }
    #[cfg(not(feature = "tls-rustls"))]
    Ok(crate::transport::plain_http_client_with_keep_alive(
        config.connection_timeout,
        http2_keep_alive,
    ))
}
