// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A refusal made before any work, said so on the wire (2026-11-28 review of
//! decision D-1).
//!
//! A retry hint is not that proof. A `429`, a `503` with `Retry-After` and a
//! `google.rpc.RetryInfo` detail each say "try later", and none says
//! "nothing was done": a gateway answers `503` when its upstream reset after
//! it forwarded the request, and a peer whose executor raised a rate-limit
//! error after it stored the task answers with that error's code and delay.
//!
//! This SDK's server refuses some requests before it stores or runs
//! anything: an overload, a rate limit, a throttled credential, a server
//! shutting down. Those refusals carry a `google.rpc.ErrorInfo` detail,
//! reason [`NOT_ACCEPTED_REASON`] in the `a2a-rust.com` domain, on every
//! binding, and a client reads that detail as the proof. A peer in another
//! language may send it on the same terms.

use crate::error::A2aError;
use crate::halt::A2A_RUST_ERROR_DOMAIN;

/// The `ErrorInfo` `reason` of a refusal made before any work.
pub const NOT_ACCEPTED_REASON: &str = "NOT_ACCEPTED";

const ERROR_INFO: &str = "type.googleapis.com/google.rpc.ErrorInfo";

/// The typed detail of a refusal made before any work.
#[must_use]
pub fn not_accepted_detail() -> serde_json::Value {
    serde_json::json!({
        "@type": ERROR_INFO,
        "reason": NOT_ACCEPTED_REASON,
        "domain": A2A_RUST_ERROR_DOMAIN,
    })
}

/// `error`, marked as refused before any work: [`not_accepted_detail`] in
/// its `data`, beside any detail already there.
///
/// Only for an error raised before the request stored or ran anything; a
/// client that reads the mark may send a call that is not idempotent again,
/// and returns a budget it reserved for the call.
#[must_use]
pub fn refused_before_work(mut error: A2aError) -> A2aError {
    error.data = Some(match error.data.take() {
        None => not_accepted_detail(),
        Some(serde_json::Value::Array(mut details)) => {
            details.push(not_accepted_detail());
            serde_json::Value::Array(details)
        }
        Some(other) => serde_json::Value::Array(vec![other, not_accepted_detail()]),
    });
    error
}

/// `error` without the mark [`refused_before_work`] adds, for an error that
/// may follow work after all; any other detail stays.
#[must_use]
pub fn without_mark(mut error: A2aError) -> A2aError {
    error.data = match error.data.take() {
        Some(serde_json::Value::Array(details)) => {
            let kept: Vec<_> = details
                .into_iter()
                .filter(|d| !is_not_accepted_detail(d))
                .collect();
            (!kept.is_empty()).then_some(serde_json::Value::Array(kept))
        }
        Some(detail) if is_not_accepted_detail(&detail) => None,
        other => other,
    };
    error
}

/// Whether `detail` is the typed detail of a refusal made before any work.
#[must_use]
pub fn is_not_accepted_detail(detail: &serde_json::Value) -> bool {
    detail.get("@type").and_then(serde_json::Value::as_str) == Some(ERROR_INFO)
        && detail.get("domain").and_then(serde_json::Value::as_str) == Some(A2A_RUST_ERROR_DOMAIN)
        && detail.get("reason").and_then(serde_json::Value::as_str) == Some(NOT_ACCEPTED_REASON)
}

/// Whether `error` says it was refused before any work: its `data` holds the
/// typed detail, as a list of details or as the one detail.
#[must_use]
pub fn is_not_accepted(error: &A2aError) -> bool {
    error.data.as_ref().is_some_and(holds_detail)
}

/// Whether an error body says it was refused before any work.
///
/// An AIP-193 body (`{"error": {"details": [...]}}`, the HTTP+JSON binding)
/// or a JSON-RPC response (`{"error": {"data": [...]}}`) whose details hold
/// the typed detail. Anything else, a truncated body included, is `false`.
#[must_use]
pub fn body_says_not_accepted(body: &str) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
        return false;
    };
    let Some(error) = value.get("error") else {
        return false;
    };
    ["details", "data"]
        .iter()
        .filter_map(|key| error.get(*key))
        .any(holds_detail)
}

fn holds_detail(details: &serde_json::Value) -> bool {
    match details {
        serde_json::Value::Array(items) => items.iter().any(is_not_accepted_detail),
        detail => is_not_accepted_detail(detail),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    #[test]
    fn the_mark_is_added_beside_what_data_held_and_read_back() {
        let bare = refused_before_work(A2aError::internal("busy"));
        assert!(is_not_accepted(&bare));
        assert_eq!(bare.data, Some(not_accepted_detail()));

        let one = refused_before_work(A2aError::with_data(
            ErrorCode::InternalError,
            "x",
            serde_json::json!({ "@type": "t", "k": 1 }),
        ));
        assert!(is_not_accepted(&one));
        assert_eq!(
            one.data
                .as_ref()
                .and_then(serde_json::Value::as_array)
                .map(Vec::len),
            Some(2),
            "the detail already there is kept"
        );

        let listed = refused_before_work(A2aError::with_data(
            ErrorCode::InternalError,
            "x",
            serde_json::json!([{ "@type": "t" }]),
        ));
        assert_eq!(
            listed
                .data
                .as_ref()
                .and_then(serde_json::Value::as_array)
                .map(Vec::len),
            Some(2)
        );
        assert!(is_not_accepted(&listed));
    }

    #[test]
    fn the_mark_is_withdrawn_and_nothing_else() {
        let other = serde_json::json!({ "@type": "t" });
        assert_eq!(
            without_mark(refused_before_work(A2aError::internal("x"))).data,
            None
        );
        let kept = without_mark(refused_before_work(A2aError::with_data(
            ErrorCode::InternalError,
            "x",
            other.clone(),
        )));
        assert_eq!(kept.data, Some(serde_json::json!([other])));
        assert!(!is_not_accepted(&kept));
        let untouched = without_mark(A2aError::with_data(
            ErrorCode::InternalError,
            "x",
            other.clone(),
        ));
        assert_eq!(untouched.data, Some(other));
    }

    #[test]
    fn nothing_else_is_the_mark() {
        assert!(!is_not_accepted(&A2aError::internal("not accepted")));
        assert!(!is_not_accepted(&A2aError::rate_limited(
            "slow",
            std::time::Duration::from_secs(1)
        )));
        for (domain, reason) in [
            ("example.com", NOT_ACCEPTED_REASON),
            (A2A_RUST_ERROR_DOMAIN, "HALTED"),
        ] {
            let e = A2aError::with_data(
                ErrorCode::InternalError,
                "x",
                serde_json::json!({ "@type": ERROR_INFO, "reason": reason, "domain": domain }),
            );
            assert!(!is_not_accepted(&e), "{domain} {reason}");
        }
        let untyped = A2aError::with_data(
            ErrorCode::InternalError,
            "x",
            serde_json::json!({ "reason": NOT_ACCEPTED_REASON, "domain": A2A_RUST_ERROR_DOMAIN }),
        );
        assert!(!is_not_accepted(&untyped), "no @type");
    }

    #[test]
    fn a_body_says_it_in_either_bindings_shape() {
        let detail = not_accepted_detail();
        let rest = serde_json::json!({ "error": { "code": 503, "details": [detail] } });
        let jsonrpc = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "error": { "code": -32603, "data": [detail] } });
        let single = serde_json::json!({ "error": { "data": detail } });
        for body in [rest, jsonrpc, single] {
            assert!(body_says_not_accepted(&body.to_string()), "{body}");
        }
        let retry_only = serde_json::json!({ "error": { "details": [
            { "@type": "type.googleapis.com/google.rpc.RetryInfo", "retryDelay": "1s" }
        ] } });
        for body in [
            String::new(),
            "busy".to_owned(),
            retry_only.to_string(),
            detail.to_string(),
            r#"{"error":{"details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"NOT_ACCEPTED","domain":"a2a-rust.com"}"#.to_owned(),
        ] {
            assert!(!body_says_not_accepted(&body), "{body}");
        }
    }
}
