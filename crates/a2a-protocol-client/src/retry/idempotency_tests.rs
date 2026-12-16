// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Unit tests for idempotency gating, idempotency keys, refusal trust, and `Retry-After`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::transport_tests::FailNTransport;
use super::*;

// ── Idempotency gating ────────────────────────────────────────────────

#[test]
fn method_idempotency_classification() {
    for m in [
        "GetTask",
        "ListTasks",
        "CancelTask",
        "SubscribeToTask",
        "GetExtendedAgentCard",
        "GetTaskPushNotificationConfig",
        "ListTaskPushNotificationConfigs",
        "DeleteTaskPushNotificationConfig",
    ] {
        assert!(is_idempotent_method(m), "{m} should be idempotent");
    }
    for m in [
        "SendMessage",
        "SendStreamingMessage",
        "CreateTaskPushNotificationConfig",
        "SomethingBrandNew",
    ] {
        assert!(!is_idempotent_method(m), "{m} must be non-idempotent");
    }
}

/// Only a refusal marked as made before any work (the 2026-11-28
/// review; until then a `429` and a `503` with `Retry-After` qualified,
/// and a bare `503` until decision D-1 of 2026-11-26).
#[test]
fn only_a_marked_refusal_is_safe_for_non_idempotent() {
    let mk = |status| ClientError::UnexpectedStatus {
        status,
        body: String::new(),
        retry_after: None,
    };
    let delayed = |status, body: &str| ClientError::UnexpectedStatus {
        status,
        body: body.to_owned(),
        retry_after: Some(Duration::from_secs(1)),
    };
    let mark = serde_json::json!({ "error": {
        "details": [a2a_protocol_extensions::acceptance::not_accepted_detail()],
    } })
    .to_string();
    assert!(safe_to_retry_non_idempotent(
        &delayed(429, &mark),
        crate::RefusalTrust::PeerMarked
    ));
    assert!(safe_to_retry_non_idempotent(
        &delayed(503, &mark),
        crate::RefusalTrust::PeerMarked
    ));
    for hint in [mk(429), mk(503), delayed(429, ""), delayed(503, "")] {
        assert!(
            !safe_to_retry_non_idempotent(&hint, crate::RefusalTrust::PeerMarked),
            "{hint:?}"
        );
    }
    // Ambiguous: the server may already have processed the request.
    assert!(!safe_to_retry_non_idempotent(
        &mk(502),
        crate::RefusalTrust::PeerMarked
    ));
    assert!(!safe_to_retry_non_idempotent(
        &mk(504),
        crate::RefusalTrust::PeerMarked
    ));
    assert!(!safe_to_retry_non_idempotent(
        &ClientError::Timeout("t".into()),
        crate::RefusalTrust::PeerMarked
    ));
    assert!(!safe_to_retry_non_idempotent(
        &ClientError::HttpClient("reset".into()),
        crate::RefusalTrust::PeerMarked
    ));
}

/// A non-idempotent method (`SendMessage`) that fails with an ambiguous
/// timeout must NOT be re-sent — exactly one attempt.
#[tokio::test]
async fn non_idempotent_not_retried_on_timeout() {
    let inner = FailNTransport::new(5, serde_json::json!({"ok": true}));
    let call_count = Arc::clone(&inner.call_count);
    let transport = RetryTransport::new(
        Box::new(inner),
        RetryPolicy::default()
            .with_initial_backoff(Duration::from_millis(1))
            .with_max_retries(3),
    );
    let headers = HashMap::new();
    let result = transport
        .send_request("SendMessage", serde_json::Value::Null, &headers)
        .await;
    assert!(result.is_err());
    assert_eq!(
        call_count.load(Ordering::SeqCst),
        1,
        "SendMessage must not be re-sent on an ambiguous timeout"
    );
}

// ── Idempotency keys ─────────────────────────────────────────────────

/// Builds `MessageSendParams`-shaped JSON whose message carries `key`.
pub(super) fn keyed_send_params(key: &str) -> serde_json::Value {
    serde_json::json!({
        "message": {
            "id": "msg-1",
            "role": "user",
            "parts": [{"kind": "text", "text": "hi"}],
            "metadata": { IDEMPOTENCY_METADATA_KEY: key },
        }
    })
}

pub(super) const GOOD_KEY: &str = "8f14e45fceea167a5a36dedd4bea2543";

#[test]
fn a_keyed_send_is_recognised_as_safe_to_retry() {
    for method in ["SendMessage", "SendStreamingMessage"] {
        assert!(
            carries_idempotency_key(method, &keyed_send_params(GOOD_KEY), true),
            "{method} with a key should be retryable"
        );
    }
}

#[test]
fn an_unkeyed_send_is_not() {
    let bare = serde_json::json!({"message": {"id": "m", "role": "user", "parts": []}});
    assert!(!carries_idempotency_key("SendMessage", &bare, true));
    assert!(!carries_idempotency_key(
        "SendMessage",
        &serde_json::Value::Null,
        true
    ));
    assert!(!carries_idempotency_key(
        "SendMessage",
        &serde_json::json!({"message": {"metadata": {"trace": "abc"}}}),
        true
    ));
}

#[test]
fn a_key_on_a_method_that_is_not_a_send_changes_nothing() {
    // Only the two send methods are non-idempotent for this reason; a key
    // attached elsewhere must not widen what gets retried.
    assert!(!carries_idempotency_key(
        "CreateTaskPushNotificationConfig",
        &keyed_send_params(GOOD_KEY),
        true
    ));
}

#[test]
fn a_malformed_key_does_not_make_a_send_retryable() {
    // A key the server would reject is not a key this client can rely on,
    // so it must not widen what gets retried — even against a peer that
    // advertises the extension.
    for bad in ["short", "", "has a space in it here"] {
        assert!(
            !carries_idempotency_key("SendMessage", &keyed_send_params(bad), true),
            "{bad:?} should not count as a key"
        );
    }
    assert!(!carries_idempotency_key(
        "SendMessage",
        &serde_json::json!({"message": {"metadata": {IDEMPOTENCY_METADATA_KEY: 42}}}),
        true
    ));
}

/// The point of the whole feature: the ambiguous timeout that
/// `non_idempotent_not_retried_on_timeout` refuses to retry *is* retried
/// once the send carries a key **and the peer is known to honour it**.
#[tokio::test]
async fn a_keyed_send_is_retried_on_an_ambiguous_timeout() {
    let inner = FailNTransport::new(2, serde_json::json!({"ok": true}));
    let call_count = Arc::clone(&inner.call_count);
    let transport = RetryTransport::new(
        Box::new(inner),
        RetryPolicy::default()
            .with_initial_backoff(Duration::from_millis(1))
            .with_max_retries(3),
    )
    .with_peer_honouring_idempotency(true);
    let headers = HashMap::new();
    let result = transport
        .send_request("SendMessage", keyed_send_params(GOOD_KEY), &headers)
        .await;

    assert!(
        result.is_ok(),
        "the retry should have succeeded: {result:?}"
    );
    assert_eq!(
        call_count.load(Ordering::SeqCst),
        3,
        "two ambiguous failures then a success"
    );
}

/// And the unkeyed behaviour is unchanged by that: same transport, same
/// error, one attempt.
#[tokio::test]
async fn an_unkeyed_send_is_still_not_retried_on_a_timeout() {
    let inner = FailNTransport::new(2, serde_json::json!({"ok": true}));
    let call_count = Arc::clone(&inner.call_count);
    let transport = RetryTransport::new(
        Box::new(inner),
        RetryPolicy::default()
            .with_initial_backoff(Duration::from_millis(1))
            .with_max_retries(3),
    );
    let headers = HashMap::new();
    let bare = serde_json::json!({"message": {"id": "m", "role": "user", "parts": []}});
    let result = transport.send_request("SendMessage", bare, &headers).await;

    assert!(result.is_err());
    assert_eq!(call_count.load(Ordering::SeqCst), 1);
}

/// Fails `n` times with a 503, then succeeds.
struct Fail503 {
    remaining: Arc<AtomicUsize>,
    calls: Arc<AtomicUsize>,
    retry_after: Option<Duration>,
    body: String,
}
impl crate::transport::Transport for Fail503 {
    fn send_request<'a>(
        &'a self,
        _m: &'a str,
        _p: serde_json::Value,
        _h: &'a HashMap<String, String>,
    ) -> Pin<Box<dyn Future<Output = ClientResult<serde_json::Value>> + Send + 'a>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let left = self.remaining.fetch_sub(1, Ordering::SeqCst);
        let retry_after = self.retry_after;
        let body = self.body.clone();
        Box::pin(async move {
            if left > 0 {
                Err(ClientError::UnexpectedStatus {
                    status: 503,
                    body,
                    retry_after,
                })
            } else {
                Ok(serde_json::json!({"ok": true}))
            }
        })
    }
    fn send_streaming_request<'a>(
        &'a self,
        _m: &'a str,
        _p: serde_json::Value,
        _h: &'a HashMap<String, String>,
    ) -> Pin<Box<dyn Future<Output = ClientResult<EventStream>> + Send + 'a>> {
        Box::pin(async { Err(ClientError::Transport("n/a".into())) })
    }
}

/// A non-idempotent method is retried after a 503 only when the refusal
/// carries this SDK's mark of a refusal before any work (the 2026-11-28
/// review). A bare 503, and one with only `Retry-After`, may come from a
/// proxy after the request ran, and are not retried. Until D-1
/// (2026-11-26) this test asserted that a bare 503 was retried, and until
/// the review that one with `Retry-After` was.
#[tokio::test]
async fn non_idempotent_retried_on_503_only_when_marked() {
    let mark = serde_json::json!({ "error": {
        "details": [a2a_protocol_extensions::acceptance::not_accepted_detail()],
    } })
    .to_string();
    let delay = Some(Duration::from_millis(1));
    for (retry_after, body, calls_made) in [
        (None, String::new(), 1),
        (delay, String::new(), 1),
        (delay, mark, 2),
    ] {
        let calls = Arc::new(AtomicUsize::new(0));
        let inner = Fail503 {
            remaining: Arc::new(AtomicUsize::new(1)),
            calls: Arc::clone(&calls),
            retry_after,
            body,
        };
        let transport = RetryTransport::new(
            Box::new(inner),
            RetryPolicy::default()
                .with_initial_backoff(Duration::from_millis(1))
                .with_max_retries(3),
        );
        let result = transport
            .send_request("SendMessage", serde_json::Value::Null, &HashMap::new())
            .await;
        assert_eq!(result.is_ok(), calls_made == 2, "{result:?}");
        assert_eq!(calls.load(Ordering::SeqCst), calls_made, "{retry_after:?}");
    }
}

/// R-012: under `RefusalTrust::LocalOnly` a marked 503 is the peer's
/// word, so a non-idempotent call is not sent again after it; an
/// idempotent one still is.
#[tokio::test]
async fn local_only_does_not_resend_a_send_after_a_marked_refusal() {
    let mark = serde_json::json!({ "error": {
        "details": [a2a_protocol_extensions::acceptance::not_accepted_detail()],
    } })
    .to_string();
    for (method, calls_made) in [("SendMessage", 1), ("GetTask", 2)] {
        let calls = Arc::new(AtomicUsize::new(0));
        let inner = Fail503 {
            remaining: Arc::new(AtomicUsize::new(1)),
            calls: Arc::clone(&calls),
            retry_after: Some(Duration::from_millis(1)),
            body: mark.clone(),
        };
        let transport = RetryTransport::new(
            Box::new(inner),
            RetryPolicy::default()
                .with_initial_backoff(Duration::from_millis(1))
                .with_max_retries(3),
        )
        .with_refusal_trust(crate::RefusalTrust::LocalOnly);
        let result = transport
            .send_request(method, serde_json::Value::Null, &HashMap::new())
            .await;
        assert_eq!(result.is_ok(), calls_made == 2, "{method}: {result:?}");
        assert_eq!(calls.load(Ordering::SeqCst), calls_made, "{method}");
    }
}

/// The server's `Retry-After` is honored in preference to computed backoff.
#[tokio::test(start_paused = true)]
async fn retry_after_header_is_honored() {
    /// Fails once with a 429 carrying `Retry-After: 20s`, then succeeds.
    struct RetryAfter429 {
        calls: Arc<AtomicUsize>,
    }
    impl crate::transport::Transport for RetryAfter429 {
        fn send_request<'a>(
            &'a self,
            _m: &'a str,
            _p: serde_json::Value,
            _h: &'a HashMap<String, String>,
        ) -> Pin<Box<dyn Future<Output = ClientResult<serde_json::Value>> + Send + 'a>> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if n == 0 {
                    Err(ClientError::UnexpectedStatus {
                        status: 429,
                        body: String::new(),
                        retry_after: Some(Duration::from_secs(20)),
                    })
                } else {
                    Ok(serde_json::json!({"ok": true}))
                }
            })
        }
        fn send_streaming_request<'a>(
            &'a self,
            _m: &'a str,
            _p: serde_json::Value,
            _h: &'a HashMap<String, String>,
        ) -> Pin<Box<dyn Future<Output = ClientResult<EventStream>> + Send + 'a>> {
            Box::pin(async { Err(ClientError::Transport("n/a".into())) })
        }
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let transport = RetryTransport::new(
        Box::new(RetryAfter429 {
            calls: Arc::clone(&calls),
        }),
        // Tiny computed backoff, so a delay near 20s can only come from
        // honoring Retry-After.
        RetryPolicy::default()
            .with_initial_backoff(Duration::from_millis(1))
            .with_max_backoff(Duration::from_secs(30)),
    );
    let start = tokio::time::Instant::now();
    let headers = HashMap::new();
    let result = transport
        .send_request("GetTask", serde_json::Value::Null, &headers)
        .await;
    assert!(result.is_ok());
    assert!(
        start.elapsed() >= Duration::from_secs(20),
        "should have waited the server-requested 20s, waited {:?}",
        start.elapsed()
    );
}

/// A server-directed delay is a floor: never shortened, lengthened by at
/// most a quarter (audit NEW-h-designs-1). The factor's arithmetic is pinned
/// at both ends of the draw, as the backoff jitter's is.
#[test]
fn spread_factor_covers_one_to_one_and_a_quarter() {
    assert!((spread_factor_from_bits(0) - 1.0).abs() < f64::EPSILON);
    assert!((spread_factor_from_bits(u64::MAX) - 1.25).abs() < 1e-12);
    let mid = spread_factor_from_bits(u64::MAX / 2);
    assert!((mid - 1.125).abs() < 1e-9, "{mid}");
}

#[test]
fn a_server_directed_delay_is_never_shortened_and_spread_by_at_most_a_quarter() {
    let after = Duration::from_secs(8);
    let mut distinct = std::collections::HashSet::new();
    for _ in 0..200 {
        let d = retry_delay(
            Some(&ClientError::UnexpectedStatus {
                status: 503,
                body: String::new(),
                retry_after: Some(after),
            }),
            Duration::from_millis(1),
            Duration::from_secs(30),
        );
        assert!(d >= after, "shortened to {d:?}");
        assert!(
            d <= Duration::from_secs(10),
            "lengthened past a quarter: {d:?}"
        );
        distinct.insert(d);
    }
    assert!(
        distinct.len() > 100,
        "clients refused together must not return together: {} distinct delays in 200",
        distinct.len()
    );
}

/// The clamp applies to the spread delay, not the other way round.
#[test]
fn the_spread_never_passes_max_backoff() {
    for _ in 0..50 {
        let d = retry_delay(
            Some(&ClientError::UnexpectedStatus {
                status: 503,
                body: String::new(),
                retry_after: Some(Duration::from_secs(29)),
            }),
            Duration::from_millis(1),
            Duration::from_secs(30),
        );
        assert!(
            d >= Duration::from_secs(29) && d <= Duration::from_secs(30),
            "{d:?}"
        );
    }
}

#[test]
fn retry_after_clamped_to_max_backoff() {
    let err = ClientError::UnexpectedStatus {
        status: 503,
        body: String::new(),
        retry_after: Some(Duration::from_secs(9999)),
    };
    let delay = retry_delay(Some(&err), Duration::from_secs(1), Duration::from_secs(30));
    assert_eq!(
        delay,
        Duration::from_secs(30),
        "retry-after must be clamped"
    );
}
/// The defect this guards: the predicate read only the *locally attached*
/// key, so any keyed send became retryable against any peer. The key
/// rides in `Message.metadata`, which A2A defines as free-form, and the
/// extension is not part of A2A v1.0 — so a conformant Python, Java, Go
/// or JavaScript server ignores it and runs the send. Retrying there
/// starts a second task: the exact double execution
/// `is_idempotent_method` refuses to risk, re-introduced by the feature
/// meant to make it safe.
#[tokio::test]
async fn a_keyed_send_is_not_retried_against_a_peer_that_never_advertised_it() {
    let inner = FailNTransport::new(2, serde_json::json!({"ok": true}));
    let call_count = Arc::clone(&inner.call_count);
    // No `with_peer_honouring_idempotency`: this is what a client built
    // for a bare endpoint, or from a card without the extension, gets.
    let transport = RetryTransport::new(
        Box::new(inner),
        RetryPolicy::default()
            .with_initial_backoff(Duration::from_millis(1))
            .with_max_retries(3),
    );
    let headers = HashMap::new();
    let result = transport
        .send_request("SendMessage", keyed_send_params(GOOD_KEY), &headers)
        .await;

    assert!(result.is_err(), "the ambiguous failure must surface");
    assert_eq!(
        call_count.load(Ordering::SeqCst),
        1,
        "a key the peer never claimed to honour must not make the send retryable"
    );
}

/// And the evidence is the advertisement, not the key: the same send,
/// against a peer that advertises, is retried.
#[test]
fn the_predicate_requires_both_the_key_and_the_advertisement() {
    assert!(
        carries_idempotency_key("SendMessage", &keyed_send_params(GOOD_KEY), true),
        "a valid key against an advertising peer is retryable"
    );
    assert!(
        !carries_idempotency_key("SendMessage", &keyed_send_params(GOOD_KEY), false),
        "the identical send against a peer that did not advertise is not"
    );
}
