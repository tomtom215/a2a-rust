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
//!
//! # The peer contract
//!
//! The mark is a peer's assertion, trusted as such: not universal and not
//! cryptographic proof. By sending it a peer asserts that it stored nothing
//! and ran nothing for the request it refuses, and a client acting on it
//! resends a call that is not idempotent and returns a budget reserved for
//! it. So:
//!
//! * Send it only from a point before any work: this SDK's server marks its
//!   overload, rate-limit, failed-authentication throttle and shutdown
//!   refusals, and never an executor's failure (an executor runs after the
//!   task exists; a marked error an executor returns, such as a delegated
//!   peer's refusal passed on with `?`, does not reach the caller marked).
//! * Trust it only as far as the peer is trusted, and only from the peer: an
//!   intermediary that forwards the peer's error forwards the peer's
//!   assertion; one that writes the mark itself makes an assertion of its
//!   own, which a deployment must not configure it to make.
//! * It is exact: the typed detail ([`not_accepted_detail`]) in an error's
//!   details, as a list or alone. Anything near it (another domain or reason,
//!   no `@type`, inside a `Struct` or another field, in a success body) is not
//!   it, and proves nothing.
//!
//! Each binding carries it as it carries details: JSON-RPC and WebSocket in
//! `error.data`; HTTP+JSON in the AIP-193 body's `error.details`, which a
//! client keeps in the body of its status error; gRPC as a
//! `google.protobuf.Struct` detail, which this SDK's client turns back into
//! the same body under the same `429` or `503`.

use crate::halt::A2A_RUST_ERROR_DOMAIN;
use a2a_protocol_types::error::A2aError;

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

/// `error` without any detail a client reads as proof of no acceptance.
///
/// Those are the mark [`refused_before_work`] adds, a halt's
/// ([`crate::halt::is_halted`]) and a refusal of idempotency keys
/// ([`crate::idempotency::refuses_keys`]). Any other detail stays.
///
/// For an error raised once the request was accepted (R-012): one an
/// interceptor's `after` hook, an executor's cancel hook, or the response
/// phase of a send returns, which may carry a signal it took from another
/// peer and which no longer says what this request did.
#[must_use]
pub fn without_refusal_signals(mut error: A2aError) -> A2aError {
    let signal = |d: &serde_json::Value| {
        d.get("@type").and_then(serde_json::Value::as_str) == Some(ERROR_INFO)
            && d.get("domain").and_then(serde_json::Value::as_str) == Some(A2A_RUST_ERROR_DOMAIN)
            && d.get("reason")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|r| {
                    [
                        NOT_ACCEPTED_REASON,
                        crate::halt::HALTED_REASON,
                        crate::idempotency::KEYS_UNSUPPORTED_REASON,
                    ]
                    .contains(&r)
                })
    };
    error.data = match error.data.take() {
        Some(serde_json::Value::Array(details)) => {
            let kept: Vec<_> = details.into_iter().filter(|d| !signal(d)).collect();
            (!kept.is_empty()).then_some(serde_json::Value::Array(kept))
        }
        Some(detail) if signal(&detail) => None,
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
    use a2a_protocol_types::error::ErrorCode;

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

    /// The peer contract is exact: the typed detail, in an error, in the
    /// `a2a-rust.com` domain, reason `NOT_ACCEPTED` as written. Extra fields
    /// on it (an `ErrorInfo` may carry `metadata`) and a second copy do not
    /// change it; anything near it is not it.
    #[test]
    fn malformed_and_conflicting_marks() {
        let detail = not_accepted_detail();
        let mut with_metadata = detail.clone();
        with_metadata["metadata"] = serde_json::json!({ "why": "overloaded" });
        let lower = serde_json::json!({ "@type": ERROR_INFO, "reason": "not_accepted", "domain": A2A_RUST_ERROR_DOMAIN });
        let wrapped = serde_json::json!({ "@type": "type.googleapis.com/google.protobuf.Struct", "value": detail });
        let err =
            |data: serde_json::Value| A2aError::with_data(ErrorCode::InternalError, "x", data);
        assert!(
            is_not_accepted(&err(serde_json::json!([with_metadata]))),
            "metadata"
        );
        assert!(
            is_not_accepted(&err(serde_json::json!([detail, detail]))),
            "twice"
        );
        assert!(
            is_not_accepted(&err(serde_json::json!([
                crate::halt::halted_detail(),
                detail
            ]))),
            "beside a halt: both say nothing was done"
        );
        assert!(
            !is_not_accepted(&err(serde_json::json!([lower]))),
            "lowercase"
        );
        assert!(
            !is_not_accepted(&err(serde_json::json!([wrapped]))),
            "inside a Struct"
        );
        assert!(
            !is_not_accepted(&err(serde_json::json!({ "details": [detail] }))),
            "nested"
        );
        for body in [
            serde_json::json!({ "jsonrpc": "2.0", "id": 1, "result": { "data": [detail] } }),
            serde_json::json!({ "error": { "details": [lower] } }),
            serde_json::json!({ "error": { "details": [wrapped] } }),
            serde_json::json!({ "error": "busy", "details": [detail] }),
            serde_json::json!([{ "error": { "details": [detail] } }]),
        ] {
            assert!(!body_says_not_accepted(&body.to_string()), "{body}");
        }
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

    fn non_signal_details() -> [serde_json::Value; 4] {
        // Each near-miss differs on exactly one predicate (`@type`, `domain`,
        // `reason`) so mutating any single check in `without_refusal_signals`
        // drops a detail it must keep.
        [
            serde_json::json!({
                "@type": "type.googleapis.com/google.rpc.RetryInfo",
                "retryDelay": "1s"
            }),
            serde_json::json!({
                "@type": "type.googleapis.com/example.OtherInfo",
                "domain": A2A_RUST_ERROR_DOMAIN,
                "reason": NOT_ACCEPTED_REASON
            }),
            serde_json::json!({
                "@type": ERROR_INFO,
                "domain": "other.example.com",
                "reason": NOT_ACCEPTED_REASON
            }),
            serde_json::json!({
                "@type": ERROR_INFO,
                "domain": A2A_RUST_ERROR_DOMAIN,
                "reason": "OTHER_REASON"
            }),
        ]
    }

    /// R-012: after acceptance, none of the three signals is left, in a list
    /// or alone, and every other detail stays.
    #[test]
    fn without_refusal_signals_drops_the_three_and_nothing_else() {
        let [other, wrong_type, wrong_domain, wrong_reason] = non_signal_details();
        let keys = crate::idempotency::keys_unsupported("x").data.unwrap()[0].clone();
        let all = A2aError::with_data(
            a2a_protocol_types::error::ErrorCode::UnsupportedOperation,
            "x",
            serde_json::json!([
                not_accepted_detail(),
                crate::halt::halted_detail(),
                keys,
                other,
                wrong_type,
                wrong_domain,
                wrong_reason
            ]),
        );
        assert!(is_not_accepted(&all) && crate::halt::is_halted(&all));
        assert!(crate::idempotency::refuses_keys(&all));
        let left = without_refusal_signals(all);
        assert_eq!(
            left.data,
            Some(serde_json::json!([
                other,
                wrong_type,
                wrong_domain,
                wrong_reason
            ]))
        );
        // An array holding only refusal signals collapses to `None`, not `Some([])`.
        let only_signals = A2aError::with_data(
            a2a_protocol_types::error::ErrorCode::InternalError,
            "x",
            serde_json::json!([not_accepted_detail(), crate::halt::halted_detail()]),
        );
        assert_eq!(without_refusal_signals(only_signals).data, None);
        for alone in [not_accepted_detail(), crate::halt::halted_detail(), keys] {
            let e = A2aError::with_data(
                a2a_protocol_types::error::ErrorCode::InternalError,
                "x",
                alone,
            );
            assert_eq!(without_refusal_signals(e).data, None);
        }
        // Every single non-signal detail object (including near-misses on each
        // predicate) stays untouched, and error code/message are preserved.
        for kept in [other, wrong_type, wrong_domain, wrong_reason] {
            let single = A2aError::with_data(
                a2a_protocol_types::error::ErrorCode::InvalidParams,
                "keep-me",
                kept.clone(),
            );
            let cleaned = without_refusal_signals(single);
            assert_eq!(
                cleaned.code,
                a2a_protocol_types::error::ErrorCode::InvalidParams
            );
            assert_eq!(cleaned.message, "keep-me");
            assert_eq!(cleaned.data, Some(kept));
        }
        let empty_array = A2aError::with_data(
            a2a_protocol_types::error::ErrorCode::InternalError,
            "x",
            serde_json::json!([]),
        );
        assert_eq!(without_refusal_signals(empty_array).data, None);
        let plain = A2aError::internal("x");
        assert_eq!(without_refusal_signals(plain.clone()).data, plain.data);
    }
}
