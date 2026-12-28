// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Tests for [`ClientConfig`](super::ClientConfig) and its defaults.

use super::*;

#[test]
fn default_config_timeout() {
    let cfg = ClientConfig::default();
    assert_eq!(cfg.request_timeout, Duration::from_secs(30));
}

#[test]
fn default_http_config_is_disabled_tls() {
    let cfg = ClientConfig::default_http();
    assert!(matches!(cfg.tls, TlsConfig::Disabled));
}

#[test]
fn default_http_config_field_values() {
    let cfg = ClientConfig::default_http();
    assert_eq!(
        cfg.accepted_output_modes,
        vec!["text/plain", "application/json"]
    );
    assert!(cfg.history_length.is_none());
    assert!(!cfg.return_immediately);
    assert!(
        !cfg.blocking_over_stream,
        "opt-in: a blocking send is not a stream by default"
    );
    assert_eq!(cfg.request_timeout, Duration::from_secs(30));
    assert_eq!(cfg.stream_connect_timeout, Duration::from_secs(30));
    assert_eq!(cfg.connection_timeout, Duration::from_secs(10));
}

#[test]
fn default_config_field_values() {
    let cfg = ClientConfig::default();
    assert_eq!(
        cfg.accepted_output_modes,
        vec!["text/plain", "application/json"]
    );
    assert!(cfg.history_length.is_none());
    assert!(!cfg.return_immediately);
    assert!(
        !cfg.blocking_over_stream,
        "opt-in: a blocking send is not a stream by default"
    );
    assert_eq!(cfg.request_timeout, Duration::from_secs(30));
    assert_eq!(cfg.stream_connect_timeout, Duration::from_secs(30));
    assert_eq!(cfg.connection_timeout, Duration::from_secs(10));
    assert_eq!(cfg.stream_idle_timeout, Some(DEFAULT_STREAM_IDLE_TIMEOUT));
    assert_eq!(
        ClientConfig::default_http().stream_idle_timeout,
        Some(DEFAULT_STREAM_IDLE_TIMEOUT)
    );
    assert_eq!(DEFAULT_STREAM_IDLE_TIMEOUT, Duration::from_secs(300));
    assert_eq!(
        cfg.stream_first_event_timeout,
        DEFAULT_STREAM_FIRST_EVENT_TIMEOUT
    );
    assert_eq!(
        ClientConfig::default_http().stream_first_event_timeout,
        DEFAULT_STREAM_FIRST_EVENT_TIMEOUT
    );
    assert_eq!(DEFAULT_STREAM_FIRST_EVENT_TIMEOUT, Duration::from_secs(300));
    assert_eq!(cfg.max_event_size, 16 * 1024 * 1024);
    assert_eq!(
        ClientConfig::default_http().max_event_size,
        16 * 1024 * 1024
    );
}

#[test]
fn binding_constants_values() {
    assert_eq!(BINDING_JSONRPC, "JSONRPC");
    assert_eq!(BINDING_HTTP_JSON, "HTTP+JSON");
    assert_eq!(BINDING_REST, "REST");
    assert_eq!(BINDING_GRPC, "GRPC");
}

/// Every setter writes its own field and nothing else. One assertion per
/// field against a value that differs from the default, so a setter whose
/// body became `Default::default()` (cargo-mutants' replacement) fails
/// here; the incremental gate found three such setters unpinned on
/// 2026-09-10.
#[test]
fn every_setter_sets_its_field() {
    let cfg = ClientConfig::default()
        .with_accepted_output_modes(vec!["image/png".to_owned()])
        .with_history_length(Some(7))
        .with_return_immediately(true)
        .with_blocking_over_stream(true)
        .with_request_timeout(Duration::from_secs(1))
        .with_stream_connect_timeout(Duration::from_secs(2))
        .with_stream_first_event_timeout(Duration::from_secs(6))
        .with_connection_timeout(Duration::from_secs(3))
        .with_stream_idle_timeout(Some(Duration::from_secs(5)))
        .with_max_response_size(4)
        .with_max_event_size(9)
        .with_tls(TlsConfig::Disabled)
        .with_tenant(Some("acme".to_owned()));
    assert_eq!(cfg.accepted_output_modes, vec!["image/png".to_owned()]);
    assert_eq!(cfg.history_length, Some(7));
    assert!(cfg.return_immediately);
    assert!(cfg.blocking_over_stream);
    assert_eq!(cfg.request_timeout, Duration::from_secs(1));
    assert_eq!(cfg.stream_connect_timeout, Duration::from_secs(2));
    assert_eq!(cfg.stream_first_event_timeout, Duration::from_secs(6));
    assert_eq!(cfg.connection_timeout, Duration::from_secs(3));
    assert_eq!(cfg.stream_idle_timeout, Some(Duration::from_secs(5)));
    assert_eq!(cfg.max_response_size, 4);
    assert_eq!(cfg.max_event_size, 9);
    assert!(matches!(cfg.tls, TlsConfig::Disabled));
    assert_eq!(cfg.tenant.as_deref(), Some("acme"));
}

#[test]
fn timeouts_defaults_match_client_config_and_apply_cleanly() {
    let default_cfg = ClientConfig::default();
    assert_eq!(default_cfg.timeouts(), Timeouts::default());

    let custom = Timeouts::new()
        .with_request_timeout(Duration::from_secs(7))
        .with_send_timeout(Duration::from_secs(90))
        .with_connection_timeout(Duration::from_secs(4))
        .with_stream_connect_timeout(Duration::from_secs(11))
        .with_stream_first_event_timeout(Duration::from_secs(45))
        .with_stream_idle_timeout(None);
    let client = crate::ClientBuilder::new("http://127.0.0.1:8080")
        .with_timeouts(custom)
        .build()
        .expect("build client with Timeouts");
    assert_eq!(client.config().timeouts(), custom);
}

#[test]
fn timeouts_reject_zero_durations_at_build() {
    let err = crate::ClientBuilder::new("http://127.0.0.1:8080")
        .with_timeouts(Timeouts::new().with_request_timeout(Duration::ZERO))
        .build()
        .expect_err("zero request_timeout must fail");
    assert!(matches!(err, crate::ClientError::Config(_)), "{err:?}");

    let err = crate::ClientBuilder::new("http://127.0.0.1:8080")
        .with_timeouts(Timeouts::new().with_connection_timeout(Duration::ZERO))
        .build()
        .expect_err("zero connection_timeout must fail");
    assert!(matches!(err, crate::ClientError::Config(_)), "{err:?}");
}

#[cfg(feature = "tls-rustls")]
#[test]
fn timeouts_with_default_connection_timeout_compatible_with_pool() {
    let pool = crate::HttpPool::builder().build().expect("pool");
    // Customizing request/stream timeouts without changing connection_timeout
    // must coexist cleanly with a shared HttpPool.
    crate::ClientBuilder::new("http://127.0.0.1:8080")
        .with_pool(&pool)
        .with_timeouts(Timeouts::new().with_request_timeout(Duration::from_secs(12)))
        .build()
        .expect("pool + non-connect Timeouts");

    // Changing connection_timeout must still report the pool conflict.
    let err = crate::ClientBuilder::new("http://127.0.0.1:8080")
        .with_pool(&pool)
        .with_timeouts(Timeouts::new().with_connection_timeout(Duration::from_secs(3)))
        .build()
        .expect_err("pool + custom connection_timeout must conflict");
    assert!(matches!(err, crate::ClientError::Config(_)), "{err:?}");
}

#[test]
fn tls_options_disabled_refuses_https_and_sets_webhook_policy() {
    let opts = TlsOptions::disabled()
        .require_https_webhooks(true)
        .require_https_credentials();
    assert_eq!(opts.https_webhooks_required(), Some(true));
    assert!(format!("{opts:?}").contains("disabled"));

    let err = crate::ClientBuilder::new("https://agent.example")
        .with_tls_options(opts.clone())
        .build()
        .expect_err("disabled TLS must reject https://");
    assert!(
        matches!(err, crate::ClientError::InvalidEndpoint(_)),
        "{err:?}"
    );

    let client = crate::ClientBuilder::new("http://127.0.0.1:8080")
        .with_tls_options(opts)
        .build()
        .expect("http client with disabled TLS");
    assert!(matches!(client.config().tls, TlsConfig::Disabled));
    assert!(client.config().require_https_webhooks);
}

#[cfg(feature = "tls-rustls")]
#[test]
fn tls_options_pem_validation_redacts_keys_and_conflicts_with_pool() {
    let opts = TlsOptions::new()
        .with_extra_roots_pem(b"not-valid-pem".to_vec())
        .with_client_identity_pem(b"cert-pem".to_vec(), b"SUPER-SECRET-PRIVATE-KEY".to_vec());
    let dbg = format!("{opts:?}");
    assert!(
        !dbg.contains("SUPER-SECRET-PRIVATE-KEY"),
        "Debug must never leak private key bytes: {dbg}"
    );

    let err = crate::ClientBuilder::new("https://agent.example")
        .with_tls_options(opts.clone())
        .build()
        .expect_err("malformed PEM must fail at build()");
    assert!(matches!(err, crate::ClientError::Transport(_)), "{err:?}");

    let pool = crate::HttpPool::builder().build().expect("pool");
    let err = crate::ClientBuilder::new("http://127.0.0.1:8080")
        .with_pool(&pool)
        .with_tls_options(opts)
        .build()
        .expect_err("pool + custom TlsOptions must conflict");
    assert!(matches!(err, crate::ClientError::Config(_)), "{err:?}");
}

#[cfg(feature = "grpc")]
#[tokio::test]
async fn grpc_options_validates_zero_limits_and_keep_alive() {
    let err = crate::ClientBuilder::new("http://127.0.0.1:50051")
        .with_grpc_options(GrpcOptions::new().with_max_message_size(0))
        .build_grpc()
        .await
        .expect_err("zero max_message_size must fail");
    assert!(matches!(err, crate::ClientError::Config(_)), "{err:?}");

    let err = crate::ClientBuilder::new("http://127.0.0.1:50051")
        .with_grpc_options(
            GrpcOptions::new().with_keep_alive(Duration::ZERO, Duration::from_secs(5)),
        )
        .build_grpc()
        .await
        .expect_err("zero keep_alive interval must fail");
    assert!(matches!(err, crate::ClientError::Config(_)), "{err:?}");
}

#[cfg(feature = "tls-rustls")]
#[test]
fn timeouts_explicit_default_connect_timeout_conflicts_with_pool_and_names_setter() {
    let explicit_default = Timeouts::new().with_connection_timeout(Duration::from_secs(10));
    // Equality and Debug reflect only the 6 public duration fields.
    assert_eq!(explicit_default, Timeouts::new());
    assert!(!format!("{explicit_default:?}").contains("connection_timeout_set"));

    let pool = crate::HttpPool::builder().build().expect("pool");
    let err = crate::ClientBuilder::new("http://127.0.0.1:8080")
        .with_pool(&pool)
        .with_timeouts(explicit_default)
        .build()
        .expect_err("explicit 10s connection_timeout via Timeouts must still conflict with pool");
    let msg = err.to_string();
    assert!(
        matches!(err, crate::ClientError::Config(_)) && msg.contains("with_timeouts"),
        "expected Config naming with_timeouts, got {err:?}"
    );
}

#[cfg(feature = "tls-rustls")]
#[test]
fn tls_options_default_mode_policies_coexist_with_pool_and_pq_policy_matches_backend() {
    let pool = crate::HttpPool::builder().build().expect("pool");
    let client = crate::ClientBuilder::new("http://127.0.0.1:8080")
        .with_pool(&pool)
        .with_tls_options(
            TlsOptions::new()
                .require_https_credentials()
                .require_https_webhooks(true),
        )
        .build()
        .expect("policy-only TlsOptions must coexist with HttpPool");
    assert!(client.config().require_https_webhooks);

    let pq = TlsOptions::new()
        .with_post_quantum_policy(crate::tls::PostQuantumTlsPolicy::Cnsa20)
        .build_rustls_config();
    #[cfg(feature = "crypto-aws-lc-rs")]
    {
        let cfg = pq.expect("CNSA 2.0 supported on aws-lc-rs").expect("some");
        assert_eq!(
            cfg.crypto_provider().kx_groups[0].name(),
            rustls::NamedGroup::MLKEM1024
        );
    }
    #[cfg(all(feature = "crypto-ring", not(feature = "crypto-aws-lc-rs")))]
    {
        let err = pq.expect_err("CNSA 2.0 must fail closed on ring");
        assert!(matches!(err, crate::ClientError::Transport(_)), "{err:?}");
    }
}

#[cfg(feature = "grpc")]
#[tokio::test]
async fn grpc_options_invalid_config_fails_closed_on_build_async_instead_of_falling_back() {
    use a2a_protocol_types::{AgentCard, AgentInterface};

    // Invalid GrpcOptions on a multi-interface card must fail closed with
    // ClientError::Config in build_async(), never silently fall back to HTTP.
    let mut card = AgentCard::new(
        "multi-binding",
        "1.0.0",
        AgentInterface::grpc("http://127.0.0.1:50051"),
    );
    card.supported_interfaces
        .push(AgentInterface::jsonrpc("http://127.0.0.1:8080"));
    let err = crate::ClientBuilder::from_card(&card)
        .expect("from_card")
        .with_grpc_options(GrpcOptions::new().with_max_message_size(0))
        .build_async()
        .await
        .expect_err("zero max_message_size must fail closed rather than falling back to HTTP");
    assert!(matches!(err, crate::ClientError::Config(_)), "{err:?}");
}
