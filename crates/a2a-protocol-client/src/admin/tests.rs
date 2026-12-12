// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Unit tests for [`AdminClient`] and [`AdminGrpcClient`] secret redaction,
//! plaintext credential refusal, checked deadlines, uppercase gRPC schemes,
//! response size limits, and retryable gRPC status mapping (`AUD-P0-09`).

use std::time::Duration;

use super::*;

#[test]
fn admin_client_debug_redacts_bearer_token_and_custom_headers() {
    let secret = "root-admin-super-secret-token-777";
    let api_key = "api-key-secret-value-555";
    let client = AdminClient::new("http://127.0.0.1:9090")
        .unwrap()
        .with_bearer_token(secret)
        .with_header("X-Api-Key", api_key)
        .with_max_response_size(1024 * 1024);

    let dbg = format!("{client:?}");
    assert!(!dbg.contains(secret), "bearer token leaked in Debug: {dbg}");
    assert!(!dbg.contains(api_key), "api key leaked in Debug: {dbg}");
    assert!(dbg.contains("authorization"), "header name kept: {dbg}");
    assert!(dbg.contains("x-api-key"), "header name kept: {dbg}");
}

#[tokio::test]
async fn admin_client_refuses_plaintext_credentials_to_non_loopback_by_default() {
    let client = AdminClient::new("http://admin.example.invalid:9090")
        .unwrap()
        .with_bearer_token("secret-token");
    let err = client.list_halts().await.unwrap_err();
    assert!(
        matches!(err, ClientError::InsecureTransport(_)),
        "expected InsecureTransport, got {err:?}"
    );
}

#[tokio::test]
async fn admin_client_duration_max_timeout_does_not_panic() {
    // Non-loopback plaintext refusal happens before I/O; also verify deadline helper directly
    // and verify a refused loopback port with Duration::MAX never panics on Instant::now() + timeout.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);

    let client = AdminClient::new(format!("http://{addr}"))
        .unwrap()
        .with_timeout(Duration::MAX);
    let err = client.list_halts().await.unwrap_err();
    assert!(
        matches!(err, ClientError::HttpClient(_)),
        "expected connect error (no panic), got {err:?}"
    );
}

#[cfg(feature = "grpc")]
mod grpc_tests {
    use super::*;
    use crate::config::GrpcBareAddressScheme;

    #[test]
    fn normalize_endpoint_accepts_uppercase_http_and_https_schemes() {
        assert_eq!(
            crate::transport::grpc::normalize_endpoint(
                "HTTPS://agent.example:443",
                GrpcBareAddressScheme::HttpsExceptLoopback,
            )
            .unwrap(),
            "https://agent.example:443"
        );
        assert_eq!(
            crate::transport::grpc::normalize_endpoint(
                "HTTP://127.0.0.1:50051",
                GrpcBareAddressScheme::HttpsExceptLoopback,
            )
            .unwrap(),
            "http://127.0.0.1:50051"
        );
    }

    #[tokio::test]
    async fn admin_grpc_client_debug_redacts_and_refuses_plaintext_non_loopback() {
        let secret = "grpc-admin-root-secret-888";
        let client = AdminGrpcClient::lazy_for_test("http://admin.example.invalid:50051")
            .with_bearer_token(secret)
            .with_timeout(Duration::from_secs(10))
            .with_max_response_size(8 * 1024 * 1024);

        let dbg = format!("{client:?}");
        assert!(!dbg.contains(secret), "gRPC token leaked in Debug: {dbg}");
        assert!(dbg.contains("authorization"), "header name kept: {dbg}");

        let err = client.list_halts().await.unwrap_err();
        assert!(
            matches!(err, ClientError::InsecureTransport(_)),
            "expected InsecureTransport, got {err:?}"
        );
    }

    #[test]
    fn map_grpc_admin_status_preserves_retryable_codes_and_retry_info() {
        use tonic_types::{ErrorDetails, StatusExt as _};

        let unavailable = tonic::Status::with_error_details(
            tonic::Code::Unavailable,
            "restarting",
            ErrorDetails::with_retry_info(Some(Duration::from_secs(3))),
        );
        let mapped = super::super::grpc::map_grpc_admin_status(&unavailable);
        assert!(
            mapped.is_retryable(),
            "Unavailable must be retryable: {mapped:?}"
        );
        assert_eq!(mapped.retry_after(), Some(Duration::from_secs(3)));

        let throttled = tonic::Status::with_error_details(
            tonic::Code::ResourceExhausted,
            "rate limited",
            ErrorDetails::with_retry_info(Some(Duration::from_secs(7))),
        );
        let mapped = super::super::grpc::map_grpc_admin_status(&throttled);
        assert!(
            mapped.is_retryable(),
            "ResourceExhausted must be retryable: {mapped:?}"
        );
        assert_eq!(mapped.retry_after(), Some(Duration::from_secs(7)));
    }
}
