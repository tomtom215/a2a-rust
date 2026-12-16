// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! An [`A2aError`](a2a_protocol_types::A2aError)'s typed details, as every
//! binding writes them. They lived in `streaming::sse` and
//! `dispatch::rest`, and each reached into the other for half of them; they
//! are one concern of the error, below both (R-037).
//! `dispatch::rest::rest_error_details` is re-exported where it was.

/// `@type` of a `google.rpc.ErrorInfo` detail.
const ERROR_INFO_TYPE: &str = "type.googleapis.com/google.rpc.ErrorInfo";

/// `@type` of a `google.protobuf.Struct` error detail.
pub const STRUCT_DETAIL_TYPE: &str = "type.googleapis.com/google.protobuf.Struct";

/// An error's typed details, shared by every binding's error body and stream
/// frame: the `ErrorInfo` an A2A error carries (and `RetryInfo` for a rate
/// limit), then `A2aError::data`. A `data` object that already names its
/// `@type` (a `google.rpc.BadRequest`, say) is a typed detail and goes as it
/// is; any other value is a `google.protobuf.Struct`, in the `ProtoJSON` form
/// of an `Any` holding one: `{"@type": …, "value": {…}}`, as §3.3.2 asks
/// ("using `ProtoJSON` `Any` representation"). `Struct` is one of `ProtoJSON`'s
/// special-cased well-known types, whose `Any` carries its JSON under
/// `value`. A non-object value is the `Struct` `{"value": …}`, the same
/// detail the gRPC binding sends (`dispatch::grpc::details`). Until
/// 2026-10-14 the fields were written beside `@type`, the form a2a-go writes
/// (audit register R19); the SDK's clients read both.
pub fn error_details(err: &a2a_protocol_types::error::A2aError) -> Vec<serde_json::Value> {
    let mut details = match err.error_info_data(None) {
        serde_json::Value::Array(items) => items,
        _ => Vec::new(),
    };
    if let Some(data) = &err.data {
        if data.get("@type").is_some_and(serde_json::Value::is_string) {
            if data.get("@type").and_then(serde_json::Value::as_str) == Some(ERROR_INFO_TYPE)
                && let Some(reason) = err.code.a2a_reason()
                && data.get("reason").and_then(serde_json::Value::as_str) == Some(reason)
                && data.get("domain").and_then(serde_json::Value::as_str)
                    == Some(a2a_protocol_types::error::A2A_ERROR_DOMAIN)
                && let Some(slot) = details.iter_mut().find(|d| {
                    d.get("@type").and_then(serde_json::Value::as_str) == Some(ERROR_INFO_TYPE)
                        && d.get("reason").and_then(serde_json::Value::as_str) == Some(reason)
                })
            {
                *slot = data.clone();
                return details;
            }
            details.push(data.clone());
            return details;
        }
        let fields = match data {
            serde_json::Value::Object(_) => data.clone(),
            other => serde_json::json!({ "value": other }),
        };
        details.push(serde_json::json!({ "@type": STRUCT_DETAIL_TYPE, "value": fields }));
    }
    details
}

/// The `google.rpc.ErrorInfo` reason of a JSON-RPC-standard error on this
/// binding: the reasons a2a-go (v2.7.0 `a2a/errors.go`) and a2a-python
/// (`a2a-sdk` 1.2.3 `a2a/utils/errors.py`) send and map by, in the
/// `a2a-protocol.org` domain. v1.0.1 §11.6 requires an `ErrorInfo` only for the
/// A2A-specific errors (§3.3.2), and names no reason for these; without one,
/// a2a-go read a `400 INVALID_ARGUMENT` as an internal error and a2a-python
/// as a bare HTTP 400 (ADR 0049). a2a-python reads no `PARSE_ERROR`; a2a-go
/// does.
const fn standard_reason(code: a2a_protocol_types::ErrorCode) -> Option<&'static str> {
    use a2a_protocol_types::ErrorCode;
    match code {
        ErrorCode::ParseError => Some("PARSE_ERROR"),
        ErrorCode::InvalidRequest => Some("INVALID_REQUEST"),
        ErrorCode::MethodNotFound => Some("METHOD_NOT_FOUND"),
        ErrorCode::InvalidParams => Some("INVALID_PARAMS"),
        ErrorCode::InternalError => Some("INTERNAL_ERROR"),
        _ => None,
    }
}

/// An HTTP+JSON error's details: [`error_details`],
/// led by the `ErrorInfo` of a JSON-RPC-standard error ([`standard_reason`]).
/// First, because a2a-python reads only the first `ErrorInfo` in `details`:
/// a halt's `HALTED` and a validation error's `BadRequest` follow it. A
/// credential refusal gets none: it answers `401`/`403` whatever its code
/// (`InvalidRequest`), and both SDKs would read a reason over that status.
/// The JSON-RPC and gRPC bindings are unchanged.
pub fn rest_error_details(err: &a2a_protocol_types::A2aError) -> Vec<serde_json::Value> {
    let mut details = error_details(err);
    if err.auth_rejection().is_some() {
        return details;
    }
    if let Some(reason) = standard_reason(err.code) {
        details.insert(
            0,
            serde_json::json!({
                "@type": "type.googleapis.com/google.rpc.ErrorInfo",
                "reason": reason,
                "domain": a2a_protocol_types::error::A2A_ERROR_DOMAIN,
            }),
        );
    }
    details
}

/// A `google.rpc.BadRequest` detail with one field violation (§9.5, §11.6).
/// `field` is the path of the offending field, `""` for the request itself.
pub fn bad_request_detail(field: &str, description: &str) -> serde_json::Value {
    serde_json::json!({
        "@type": "type.googleapis.com/google.rpc.BadRequest",
        "fieldViolations": [{ "field": field, "description": description }]
    })
}
