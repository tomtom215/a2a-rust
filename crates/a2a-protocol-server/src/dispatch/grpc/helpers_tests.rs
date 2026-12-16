// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

use super::*;
use crate::error::ServerError;

// server_error_to_status mapping
#[test]
fn task_not_found_maps_to_not_found() {
    let status = server_error_to_status(&ServerError::TaskNotFound("t1".into()));
    assert_eq!(status.code(), tonic::Code::NotFound);
}

#[test]
fn task_not_cancelable_maps_to_failed_precondition() {
    let status = server_error_to_status(&ServerError::TaskNotCancelable("t1".into()));
    assert_eq!(status.code(), tonic::Code::FailedPrecondition);
}

#[test]
fn invalid_params_maps_to_invalid_argument() {
    let status = server_error_to_status(&ServerError::InvalidParams("bad".into()));
    assert_eq!(status.code(), tonic::Code::InvalidArgument);
}

#[test]
fn method_not_found_maps_to_unimplemented() {
    let status = server_error_to_status(&ServerError::MethodNotFound("Foo".into()));
    assert_eq!(status.code(), tonic::Code::Unimplemented);
}

#[test]
fn internal_error_maps_to_internal() {
    let status = server_error_to_status(&ServerError::Internal("oops".into()));
    assert_eq!(status.code(), tonic::Code::Internal);
}

/// §13.4: a rate-limit refusal is `RESOURCE_EXHAUSTED` with a
/// `RetryInfo` detail, not the `INTERNAL` its A2A code maps to.
#[test]
fn a_rate_limited_error_maps_to_resource_exhausted_with_retry_info() {
    use tonic_types::StatusExt as _;
    let err = ServerError::Protocol(a2a_protocol_types::error::A2aError::rate_limited(
        "slow down",
        std::time::Duration::from_secs(7),
    ));
    let status = server_error_to_status(&err);
    assert_eq!(status.code(), tonic::Code::ResourceExhausted);
    assert_eq!(grpc_status_name(&err), "RESOURCE_EXHAUSTED");
    let retry = status
        .get_error_details()
        .retry_info()
        .cloned()
        .expect("a RetryInfo detail");
    assert_eq!(retry.retry_delay, Some(std::time::Duration::from_secs(7)));
}

// ADR 0014 (N36): a refused credential answers its own gRPC codes, not the
// `INVALID_ARGUMENT` its A2A code maps to under §5.4.
#[test]
fn a_missing_credential_maps_to_unauthenticated() {
    let err = ServerError::Protocol(a2a_protocol_types::error::A2aError::unauthenticated(
        "no token", "Bearer",
    ));
    assert_eq!(
        server_error_to_status(&err).code(),
        tonic::Code::Unauthenticated
    );
    assert_eq!(grpc_status_name(&err), "UNAUTHENTICATED");
}

/// Spec §3.3.2: a refusal SHOULD carry the challenge and name the
/// scheme; gRPC carries it as `www-authenticate` metadata, as an HTTP
/// `401` does as a header.
#[test]
fn a_missing_credential_carries_its_challenge() {
    let err = ServerError::Protocol(a2a_protocol_types::error::A2aError::unauthenticated(
        "no token",
        "Bearer realm=\"a2a\"",
    ));
    let status = server_error_to_status(&err);
    assert_eq!(
        status
            .metadata()
            .get("www-authenticate")
            .and_then(|v| v.to_str().ok()),
        Some("Bearer realm=\"a2a\"")
    );

    let denied = ServerError::Protocol(a2a_protocol_types::error::A2aError::permission_denied(
        "not permitted",
    ));
    assert!(
        server_error_to_status(&denied)
            .metadata()
            .get("www-authenticate")
            .is_none(),
        "a refused permission has no challenge"
    );

    // One a metadata value cannot carry goes out as the bare scheme.
    let unsendable = ServerError::Protocol(a2a_protocol_types::error::A2aError::unauthenticated(
        "no token",
        "Bearer realm=\"a\nb\"",
    ));
    assert_eq!(
        server_error_to_status(&unsendable)
            .metadata()
            .get("www-authenticate")
            .and_then(|v| v.to_str().ok()),
        Some("Bearer")
    );
}

#[test]
fn a_refused_permission_maps_to_permission_denied() {
    let err = ServerError::Protocol(a2a_protocol_types::error::A2aError::permission_denied(
        "not permitted",
    ));
    assert_eq!(
        server_error_to_status(&err).code(),
        tonic::Code::PermissionDenied
    );
    assert_eq!(grpc_status_name(&err), "PERMISSION_DENIED");
}

// §10.6: A2A-specific errors carry google.rpc.ErrorInfo in status.details.

/// §5.1: an error's `data` travels as the JSON bindings carry it, a
/// `BadRequest` as itself alongside its `INVALID_PARAMS` `ErrorInfo`.
#[test]
fn invalid_params_carry_their_field_violations() {
    use tonic_types::StatusExt as _;
    let err = ServerError::Protocol(a2a_protocol_types::error::A2aError::with_data(
        a2a_protocol_types::error::ErrorCode::InvalidParams,
        "bad",
        crate::error::details::bad_request_detail("message.parts", "empty"),
    ));
    let status = server_error_to_status(&err);
    assert_eq!(status.code(), tonic::Code::InvalidArgument);
    let info = status
        .get_details_error_info()
        .expect("InvalidParams must carry google.rpc.ErrorInfo alongside BadRequest");
    assert_eq!(info.reason, "INVALID_PARAMS");
    assert_eq!(info.domain, a2a_protocol_types::error::A2A_ERROR_DOMAIN);
    let violations = status
        .get_details_bad_request()
        .expect("BadRequest")
        .field_violations;
    assert_eq!(violations.len(), 1);
    assert_eq!(
        (
            violations[0].field.as_str(),
            violations[0].description.as_str()
        ),
        ("message.parts", "empty")
    );
}

#[test]
fn a2a_error_status_carries_error_info_detail() {
    use tonic_types::StatusExt as _;
    let status = server_error_to_status(&ServerError::TaskNotFound("t1".into()));
    let info = status
        .get_details_error_info()
        .expect("A2A error must carry google.rpc.ErrorInfo in status.details");
    assert_eq!(info.reason, "TASK_NOT_FOUND");
    assert_eq!(info.domain, a2a_protocol_types::error::A2A_ERROR_DOMAIN);
}

#[test]
fn every_a2a_reason_maps_to_error_info_detail() {
    use tonic_types::StatusExt as _;
    let cases: Vec<(ServerError, &str)> = vec![
        (ServerError::TaskNotFound("t".into()), "TASK_NOT_FOUND"),
        (
            ServerError::TaskNotCancelable("t".into()),
            "TASK_NOT_CANCELABLE",
        ),
        (
            ServerError::PushNotSupported,
            "PUSH_NOTIFICATION_NOT_SUPPORTED",
        ),
        (
            ServerError::UnsupportedOperation("u".into()),
            "UNSUPPORTED_OPERATION",
        ),
    ];
    for (err, want_reason) in cases {
        let status = server_error_to_status(&err);
        let info = status
            .get_details_error_info()
            .unwrap_or_else(|| panic!("missing ErrorInfo for {want_reason}"));
        assert_eq!(info.reason, want_reason);
        assert_eq!(info.domain, "a2a-protocol.org");
    }
}

#[test]
fn standard_errors_carry_error_info_detail_matching_rest() {
    use a2a_protocol_types::error::{A2aError, ErrorCode};
    use tonic_types::StatusExt as _;

    let parse_err = ServerError::Serialization(
        serde_json::from_str::<serde_json::Value>("{").expect_err("invalid json"),
    );
    let cases: Vec<(ServerError, tonic::Code, &str)> = vec![
        (parse_err, tonic::Code::InvalidArgument, "PARSE_ERROR"),
        (
            ServerError::Protocol(A2aError::new(ErrorCode::InvalidRequest, "bad req")),
            tonic::Code::InvalidArgument,
            "INVALID_REQUEST",
        ),
        (
            ServerError::PayloadTooLarge("too big".into()),
            tonic::Code::InvalidArgument,
            "INVALID_REQUEST",
        ),
        (
            ServerError::MethodNotFound("Foo".into()),
            tonic::Code::Unimplemented,
            "METHOD_NOT_FOUND",
        ),
        (
            ServerError::InvalidParams("bad".into()),
            tonic::Code::InvalidArgument,
            "INVALID_PARAMS",
        ),
        (
            ServerError::InvalidField {
                field: "artifactUpdates[0].artifact.artifactId".into(),
                message: "artifact is owned by agent".into(),
            },
            tonic::Code::InvalidArgument,
            "INVALID_PARAMS",
        ),
        (
            ServerError::Internal("oops".into()),
            tonic::Code::Internal,
            "INTERNAL_ERROR",
        ),
    ];
    for (err, want_code, want_reason) in cases {
        let status = server_error_to_status(&err);
        assert_eq!(status.code(), want_code, "{err:?}");
        let info = status
            .get_details_error_info()
            .unwrap_or_else(|| panic!("missing ErrorInfo {want_reason} for {err:?}"));
        assert_eq!(info.reason, want_reason, "{err:?}");
        assert_eq!(
            info.domain,
            a2a_protocol_types::error::A2A_ERROR_DOMAIN,
            "{err:?}"
        );
    }
}

#[test]
fn auth_and_operational_overrides_omit_standard_error_info() {
    use a2a_protocol_types::error::A2aError;
    use tonic_types::StatusExt as _;

    // Credential refusals and operational/transport overrides
    // (Unauthenticated, PermissionDenied, Overloaded, rate_limited, Halted,
    // Unavailable) must not attach `INVALID_REQUEST` or `INTERNAL_ERROR`
    // ErrorInfo details that could override their transport status.
    for (err, want_code) in [
        (
            ServerError::Protocol(A2aError::unauthenticated("no token", "Bearer")),
            tonic::Code::Unauthenticated,
        ),
        (
            ServerError::Protocol(A2aError::permission_denied("forbidden")),
            tonic::Code::PermissionDenied,
        ),
        (
            ServerError::Overloaded("busy".into()),
            tonic::Code::ResourceExhausted,
        ),
        (
            ServerError::Protocol(A2aError::rate_limited(
                "slow down",
                std::time::Duration::from_secs(5),
            )),
            tonic::Code::ResourceExhausted,
        ),
        (
            ServerError::Halted("incident".into()),
            tonic::Code::Unavailable,
        ),
        (
            ServerError::Protocol(A2aError::unavailable("db down")),
            tonic::Code::Unavailable,
        ),
    ] {
        let status = server_error_to_status(&err);
        assert_eq!(status.code(), want_code, "{err:?}");
        assert!(
            status.get_details_error_info().is_none(),
            "auth/operational error unexpectedly carried ErrorInfo: {err:?}"
        );
    }

    // Retry-after overrides a standard InvalidParams into ResourceExhausted + RetryInfo
    // without attaching INVALID_PARAMS ErrorInfo; auth rejection on InvalidParams
    // likewise omits INVALID_PARAMS ErrorInfo.
    let retry_params = ServerError::Protocol(
        A2aError::invalid_params("slow down").with_retry_after(std::time::Duration::from_secs(3)),
    );
    let status = server_error_to_status(&retry_params);
    assert_eq!(status.code(), tonic::Code::ResourceExhausted);
    assert!(status.get_details_error_info().is_none());
    assert_eq!(
        status.get_details_retry_info().and_then(|r| r.retry_delay),
        Some(std::time::Duration::from_secs(3))
    );
}

#[test]
fn standard_error_preserves_struct_and_metadata_error_info_details() {
    use a2a_protocol_types::error::{A2aError, ErrorCode};
    use prost::Message as _;
    use tonic_types::StatusExt as _;

    // Standard InvalidParams with arbitrary JSON data carries BOTH ErrorInfo and Struct.
    let with_struct = ServerError::Protocol(A2aError::with_data(
        ErrorCode::InvalidParams,
        "bad payload",
        serde_json::json!({ "field": "message.parts", "count": 0 }),
    ));
    let status = server_error_to_status(&with_struct);
    assert_eq!(status.code(), tonic::Code::InvalidArgument);
    let info = status
        .get_details_error_info()
        .expect("INVALID_PARAMS ErrorInfo");
    assert_eq!(info.reason, "INVALID_PARAMS");
    assert_eq!(info.domain, a2a_protocol_types::error::A2A_ERROR_DOMAIN);
    let carried = tonic_types::pb::Status::decode(status.details()).expect("status details");
    assert!(
        carried
            .details
            .iter()
            .any(|d| d.type_url == "type.googleapis.com/google.protobuf.Struct"),
        "Struct detail must accompany standard ErrorInfo"
    );

    // Standard InvalidParams whose data is already a matching ErrorInfo merges
    // metadata into a single ErrorInfo without duplicating a Struct detail.
    let with_meta = ServerError::Protocol(A2aError::with_data(
        ErrorCode::InvalidParams,
        "bad field",
        serde_json::json!({
            "@type": "type.googleapis.com/google.rpc.ErrorInfo",
            "reason": "INVALID_PARAMS",
            "domain": a2a_protocol_types::error::A2A_ERROR_DOMAIN,
            "metadata": { "field": "artifactUpdates[0]" },
        }),
    ));
    let status = server_error_to_status(&with_meta);
    let info = status.get_details_error_info().expect("ErrorInfo");
    assert_eq!(info.reason, "INVALID_PARAMS");
    assert_eq!(
        info.metadata.get("field").map(String::as_str),
        Some("artifactUpdates[0]")
    );
    let carried = tonic_types::pb::Status::decode(status.details()).expect("status details");
    assert_eq!(carried.details.len(), 1, "no duplicate Struct detail");
}

#[test]
fn a_halt_is_unavailable() {
    let status = server_error_to_status(&ServerError::Halted("incident".into()));
    assert_eq!(status.code(), tonic::Code::Unavailable);
    assert_eq!(status.message(), "halted: incident");
}

/// §3.3.2: a store that cannot answer for now is `UNAVAILABLE`, which a
/// client retries; an internal error stays `INTERNAL`.
#[test]
fn a_temporary_failure_is_unavailable() {
    use a2a_protocol_types::error::A2aError;
    let status = server_error_to_status(&ServerError::Protocol(A2aError::unavailable(
        "database busy",
    )));
    assert_eq!(status.code(), tonic::Code::Unavailable);
    assert_eq!(status.message(), "database busy");
    let status = server_error_to_status(&ServerError::Protocol(A2aError::internal("corrupt")));
    assert_eq!(status.code(), tonic::Code::Internal);
}

/// A temporary failure that names a delay — a server going away — is still
/// `UNAVAILABLE`, with the delay as a `RetryInfo` detail, not the
/// `RESOURCE_EXHAUSTED` of a rate limit.
#[test]
fn a_temporary_failure_with_a_delay_is_unavailable_with_retry_info() {
    use a2a_protocol_types::error::A2aError;
    use tonic_types::StatusExt as _;
    let err = ServerError::Protocol(
        A2aError::unavailable("shutting down").with_retry_after(std::time::Duration::from_secs(2)),
    );
    let status = server_error_to_status(&err);
    assert_eq!(status.code(), tonic::Code::Unavailable);
    assert_eq!(grpc_status_name(&err), "UNAVAILABLE");
    let retry = status
        .get_error_details()
        .retry_info()
        .cloned()
        .expect("a RetryInfo detail");
    assert_eq!(retry.retry_delay, Some(std::time::Duration::from_secs(2)));
}

// extract_metadata
#[test]
fn extract_metadata_ascii_keys() {
    let mut meta = tonic::metadata::MetadataMap::new();
    meta.insert("authorization", "Bearer token".parse().unwrap());
    let map = extract_metadata(&meta);
    assert_eq!(
        map.get("authorization").map(String::as_str),
        Some("Bearer token")
    );
}

/// Repeated ASCII entries are one field (RFC 9110 §5.3); binary ones
/// are not text and are left out.
#[test]
fn extract_metadata_joins_repeated_entries_and_skips_binary_ones() {
    let mut meta = tonic::metadata::MetadataMap::new();
    meta.append("a2a-extensions", "urn:a".parse().unwrap());
    meta.append("a2a-extensions", "urn:b".parse().unwrap());
    meta.insert_bin(
        "trace-bin",
        tonic::metadata::MetadataValue::from_bytes(b"\x00\x01"),
    );
    let map = extract_metadata(&meta);
    assert_eq!(
        map.get("a2a-extensions").map(String::as_str),
        Some("urn:a, urn:b")
    );
    assert_eq!(map.len(), 1, "{map:?}");
}

#[test]
fn extract_metadata_empty() {
    let meta = tonic::metadata::MetadataMap::new();
    let map = extract_metadata(&meta);
    assert!(map.is_empty());
}

// ── validated_metadata (§3.6.2 / §10.2 version negotiation) ──────────

#[test]
fn validated_metadata_accepts_1_0_with_any_patch() {
    for version in ["1.0", "1.0.3"] {
        let mut meta = tonic::metadata::MetadataMap::new();
        meta.insert("a2a-version", version.parse().unwrap());
        assert!(
            validated_metadata(&meta, true).is_ok(),
            "version {version:?} must be accepted"
        );
    }
}

#[test]
fn validated_metadata_rejects_absent_version_by_default() {
    // Absent or empty is interpreted as protocol 0.3 (§3.6.2), which this
    // 1.0 server does not support, so the strict default rejects it — the
    // same negotiation the JSON-RPC, REST and WebSocket bindings enforce.
    // Regression guard: this used to be accepted, letting a gRPC caller
    // skip the version check the other bindings apply.
    use tonic_types::StatusExt as _;
    for version in [Some(""), None] {
        let mut meta = tonic::metadata::MetadataMap::new();
        if let Some(v) = version {
            meta.insert("a2a-version", v.parse().unwrap());
        }
        let status = validated_metadata(&meta, true)
            .expect_err("absent/empty version must be rejected under the strict default");
        // FAILED_PRECONDITION, not UNIMPLEMENTED: §5.4 moved
        // `VersionNotSupportedError` off UNIMPLEMENTED, which is now
        // reserved for a method the server does not serve at all.
        assert_eq!(status.code(), tonic::Code::FailedPrecondition);
        let info = status
            .get_details_error_info()
            .expect("version rejection must carry ErrorInfo");
        assert_eq!(info.reason, "VERSION_NOT_SUPPORTED");
        // The escape hatch the other bindings also offer: when the version
        // is not required, a versionless legacy client is admitted.
        assert!(
            validated_metadata(&meta, false).is_ok(),
            "version {version:?} must be accepted when require_version is false"
        );
    }
}

#[test]
fn validated_metadata_rejects_unsupported_versions() {
    use tonic_types::StatusExt as _;
    for version in ["0.3", "1.5", "2.0", "not-a-version"] {
        let mut meta = tonic::metadata::MetadataMap::new();
        meta.insert("a2a-version", version.parse().unwrap());
        let status =
            validated_metadata(&meta, true).expect_err("unsupported version must be rejected");
        // FAILED_PRECONDITION, not UNIMPLEMENTED: §5.4 moved
        // `VersionNotSupportedError` off UNIMPLEMENTED, which is now
        // reserved for a method the server does not serve at all.
        assert_eq!(status.code(), tonic::Code::FailedPrecondition);
        let info = status
            .get_details_error_info()
            .expect("version rejection must carry ErrorInfo");
        assert_eq!(info.reason, "VERSION_NOT_SUPPORTED");
    }
}
