// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A gRPC refusal keeps this SDK's mark of a refusal before any work
//! (`a2a_protocol_extensions::acceptance`) through the client's mapping, and one
//! without the mark proves nothing (2026-11-28 review).

use prost::Message as _;

use super::{GrpcTransport, STRUCT_DETAIL_TYPE};
use crate::error::ClientError;

/// A status as this SDK's gRPC dispatcher writes a refusal: a `RetryInfo`
/// of one second and, when `marked`, the mark as a `google.protobuf.Struct`
/// detail (`dispatch::grpc::details::with_struct`).
fn refusal(code: tonic::Code, marked: bool) -> tonic::Status {
    use tonic_types::StatusExt as _;
    let mut details = tonic_types::ErrorDetails::new();
    details.set_retry_info(Some(std::time::Duration::from_secs(1)));
    let status = tonic::Status::with_error_details(code, "busy", details);
    if !marked {
        return status;
    }
    let mut carried = tonic_types::pb::Status::decode(status.details()).unwrap_or_default();
    let mark = a2a_protocol_types::proto::convert::json_to_struct(
        a2a_protocol_extensions::acceptance::not_accepted_detail(),
    )
    .expect("the mark is a Struct");
    carried
        .details
        .push(a2a_protocol_types::proto::prost_types::Any {
            type_url: STRUCT_DETAIL_TYPE.to_owned(),
            value: mark.encode_to_vec(),
        });
    tonic::Status::with_details(code, "busy", carried.encode_to_vec().into())
}

/// The same status an unmarked one gets (a caller matching on `429` or `503`
/// is unaffected), proving it, with its delay.
#[test]
fn a_marked_refusal_proves_it_and_keeps_its_delay() {
    for (code, status) in [
        (tonic::Code::ResourceExhausted, 429),
        (tonic::Code::Unavailable, 503),
    ] {
        let err = GrpcTransport::status_to_error(&refusal(code, true));
        assert!(
            matches!(err, ClientError::UnexpectedStatus { status: s, .. } if s == status),
            "{code:?}: {err:?}"
        );
        assert!(err.proves_not_accepted(), "{code:?}: {err:?}");
        assert!(err.is_retryable(), "{code:?}: {err:?}");
        assert_eq!(
            err.retry_after(),
            Some(std::time::Duration::from_secs(1)),
            "{code:?}"
        );
    }
}

#[test]
fn an_unmarked_refusal_is_retryable_and_proves_nothing() {
    for (code, status) in [
        (tonic::Code::ResourceExhausted, 429),
        (tonic::Code::Unavailable, 503),
    ] {
        let err = GrpcTransport::status_to_error(&refusal(code, false));
        assert!(
            matches!(err, ClientError::UnexpectedStatus { status: s, .. } if s == status),
            "{code:?}: {err:?}"
        );
        assert!(err.is_retryable(), "{code:?}");
        assert!(!err.proves_not_accepted(), "{code:?}: {err:?}");
    }
}
