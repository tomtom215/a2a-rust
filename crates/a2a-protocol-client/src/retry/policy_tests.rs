// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Unit tests for retryability classification, [`RetryPolicy`], backoff caps, and jitter.

use super::idempotency_tests::{GOOD_KEY, keyed_send_params};
use super::*;

#[test]
fn http_errors_are_retryable() {
    let e = ClientError::HttpClient("connection refused".into());
    assert!(e.is_retryable());
}

#[test]
fn timeout_is_retryable() {
    let e = ClientError::Timeout("request timed out".into());
    assert!(e.is_retryable());
}

/// A stream cut off before its final event is resumable, so retryable.
#[test]
fn incomplete_stream_is_retryable() {
    let e = ClientError::IncompleteStream {
        last_event_id: Some("7".into()),
        detail: "cut off".into(),
    };
    assert!(e.is_retryable());
    assert_eq!(
        e.to_string(),
        "stream ended before its final event: cut off"
    );
}

#[test]
fn status_503_is_retryable() {
    let e = ClientError::UnexpectedStatus {
        status: 503,
        body: "Service Unavailable".into(),
        retry_after: None,
    };
    assert!(e.is_retryable());
}

#[test]
fn status_429_is_retryable() {
    let e = ClientError::UnexpectedStatus {
        status: 429,
        body: "Too Many Requests".into(),
        retry_after: None,
    };
    assert!(e.is_retryable());
}

#[test]
fn status_404_is_not_retryable() {
    let e = ClientError::UnexpectedStatus {
        status: 404,
        body: "Not Found".into(),
        retry_after: None,
    };
    assert!(!e.is_retryable());
}

#[test]
fn serialization_error_is_not_retryable() {
    let e = ClientError::Serialization(serde_json::from_str::<String>("not json").unwrap_err());
    assert!(!e.is_retryable());
}

#[test]
fn protocol_error_is_not_retryable() {
    let e = ClientError::Protocol(a2a_protocol_types::A2aError::task_not_found("t1"));
    assert!(!e.is_retryable());
}

#[test]
fn default_retry_policy() {
    let p = RetryPolicy::default();
    assert_eq!(p.max_retries, 3);
    assert_eq!(p.initial_backoff, Duration::from_millis(500));
    assert_eq!(p.max_backoff, Duration::from_secs(30));
    assert!((p.backoff_multiplier - 2.0).abs() < f64::EPSILON);
}

#[test]
fn cap_backoff_works() {
    let result = cap_backoff(Duration::from_secs(1), 2.0, Duration::from_secs(5));
    assert_eq!(result, Duration::from_secs(2));

    let result = cap_backoff(Duration::from_secs(4), 2.0, Duration::from_secs(5));
    assert_eq!(result, Duration::from_secs(5));
}

#[test]
fn status_502_is_retryable() {
    let e = ClientError::UnexpectedStatus {
        status: 502,
        body: "Bad Gateway".into(),
        retry_after: None,
    };
    assert!(e.is_retryable());
}

#[test]
fn status_504_is_retryable() {
    let e = ClientError::UnexpectedStatus {
        status: 504,
        body: "Gateway Timeout".into(),
        retry_after: None,
    };
    assert!(e.is_retryable());
}

/// Status codes adjacent to retryable ones must NOT be retryable.
#[test]
fn status_boundary_not_retryable() {
    for status in [428, 430, 500, 501, 505] {
        let e = ClientError::UnexpectedStatus {
            status,
            body: String::new(),
            retry_after: None,
        };
        assert!(!e.is_retryable(), "status {status} should not be retryable");
    }
}

#[test]
fn retry_policy_builder_methods() {
    let p = RetryPolicy::default()
        .with_max_retries(5)
        .with_initial_backoff(Duration::from_secs(1))
        .with_max_backoff(Duration::from_secs(60))
        .with_backoff_multiplier(3.0);
    assert_eq!(p.max_retries, 5);
    assert_eq!(p.initial_backoff, Duration::from_secs(1));
    assert_eq!(p.max_backoff, Duration::from_secs(60));
    assert!((p.backoff_multiplier - 3.0).abs() < f64::EPSILON);
}

#[test]
fn cap_backoff_exact_boundary() {
    // When next == max, should return next (not max via the > branch).
    let result = cap_backoff(Duration::from_secs(5), 1.0, Duration::from_secs(5));
    assert_eq!(result, Duration::from_secs(5));

    // When next < max, should return next.
    let result = cap_backoff(Duration::from_millis(1), 2.0, Duration::from_secs(5));
    assert_eq!(result, Duration::from_millis(2));
}

#[test]
fn cap_backoff_infinity_returns_max() {
    // Extreme multiplier that would produce infinity.
    let max = Duration::from_secs(30);
    let result = cap_backoff(Duration::from_secs(u64::MAX / 2), f64::MAX, max);
    assert_eq!(result, max, "infinity should clamp to max");
}

#[test]
fn cap_backoff_finite_overflow_returns_max() {
    // A *finite* product that still exceeds Duration's range: 1e19 s × 10 =
    // 1e20 s, which is far above Duration::MAX (~1.8e19 s). The previous
    // `Duration::from_secs_f64` panicked on exactly this input; the fixed
    // `try_from_secs_f64` clamps to `max` instead.
    let max = Duration::from_secs(30);
    let result = cap_backoff(Duration::from_secs(10_000_000_000_000_000_000), 10.0, max);
    assert_eq!(
        result, max,
        "finite-but-overflowing backoff should clamp to max"
    );
}

/// Test jittered backoff produces values in expected range (covers line 276).
#[test]
fn jittered_backoff_in_expected_range() {
    let backoff = Duration::from_secs(2);
    // Run multiple iterations to check the range [1.0, 2.0) seconds.
    for _ in 0..100 {
        let result = jittered(backoff);
        assert!(
            result >= Duration::from_secs(1),
            "jittered backoff should be >= backoff/2, got {result:?}"
        );
        assert!(
            result <= backoff,
            "jittered backoff should be <= backoff, got {result:?}"
        );
    }
}

/// Test jittered with zero backoff doesn't panic.
#[test]
fn jittered_zero_backoff() {
    let result = jittered(Duration::ZERO);
    assert_eq!(result, Duration::ZERO);
}

#[test]
fn cap_backoff_nan_returns_max() {
    let max = Duration::from_secs(30);
    let result = cap_backoff(Duration::from_secs(0), f64::NAN, max);
    assert_eq!(result, max, "NaN should clamp to max");
}

// ── jitter_factor_from_bits tests ─────────────────────────────────────

/// Factor for the smallest bit pattern MUST equal exactly 0.5 — the
/// lower bound of the jitter range.
#[test]
fn jitter_factor_from_bits_zero() {
    let f = jitter_factor_from_bits(0);
    assert!(
        (f - 0.5).abs() < f64::EPSILON,
        "factor(0) should be 0.5, got {f}"
    );
}

/// Factor for a mid-range value is close to 0.75.
#[test]
fn jitter_factor_from_bits_midpoint() {
    let f = jitter_factor_from_bits(u64::MAX / 2);
    // With f64 precision, this is approximately 0.75 but not exact.
    assert!(
        (0.74..=0.76).contains(&f),
        "factor(u64::MAX/2) should be ~0.75, got {f}"
    );
}

/// Factor for `u64::MAX` is very close to (but strictly less than) 1.0.
#[test]
fn jitter_factor_from_bits_max() {
    let f = jitter_factor_from_bits(u64::MAX);
    // f64 precision makes (u64::MAX / u64::MAX) round to exactly 1.0,
    // giving a factor of 1.0. We accept [0.9, 1.0].
    assert!(
        (0.9..=1.0).contains(&f),
        "factor(u64::MAX) should be ~1.0, got {f}"
    );
}

/// Every valid bit pattern must map inside `[0.5, 1.0]`. This kills the
/// `/` → `%` mutation which would produce factors far outside this range
/// for typical u64 inputs.
#[test]
fn jitter_factor_from_bits_always_in_half_to_one() {
    for bits in [
        0_u64,
        1,
        7,
        42,
        1 << 20,
        1 << 50,
        u64::MAX / 4,
        u64::MAX / 2,
        u64::MAX,
    ] {
        let f = jitter_factor_from_bits(bits);
        assert!(
            (0.5..=1.0).contains(&f),
            "factor({bits}) = {f} out of [0.5, 1.0]"
        );
    }
}

// ── apply_jitter tests ────────────────────────────────────────────────
//
// These directly cover line 277's guard:
//     `if !finite || jittered_secs < 0.0 { backoff } else { ... }`
// The mutations to address are `delete !`, `|| → &&`, `< → ==`, `< → >`,
// `< → <=` — each test below exercises an input that distinguishes the
// original from at least one mutation.

#[test]
fn apply_jitter_normal_factor() {
    // factor = 0.5 → half the backoff.
    assert_eq!(
        apply_jitter(Duration::from_secs(2), 0.5),
        Duration::from_secs(1)
    );
    // factor = 0.75 → three quarters.
    assert_eq!(
        apply_jitter(Duration::from_secs(4), 0.75),
        Duration::from_secs(3)
    );
    // factor = 1.0 → full backoff.
    assert_eq!(
        apply_jitter(Duration::from_secs(5), 1.0),
        Duration::from_secs(5)
    );
}

/// factor = 0.0 produces `Duration::ZERO` via the else branch. A `< → <=`
/// mutation routes 0.0 into the fallback branch and returns `backoff`,
/// which is detectable.
#[test]
fn apply_jitter_zero_factor_returns_zero() {
    assert_eq!(
        apply_jitter(Duration::from_secs(5), 0.0),
        Duration::ZERO,
        "factor=0.0 must produce Duration::ZERO via from_secs_f64 path"
    );
}

/// Negative factor is caught by `< 0.0` and returns backoff. A `<` → `>`
/// or `<` → `==` mutation would let the negative value flow into
/// `Duration::from_secs_f64(negative)` which panics — failing the test.
#[test]
fn apply_jitter_negative_factor_returns_backoff() {
    assert_eq!(
        apply_jitter(Duration::from_secs(3), -0.5),
        Duration::from_secs(3),
        "negative factor must short-circuit to backoff"
    );
}

#[tokio::test]
async fn borrowed_send_paths_warn_on_unhonoured_idempotency_key() {
    use std::sync::atomic::Ordering;

    struct OkBorrowedTransport;
    impl Transport for OkBorrowedTransport {
        fn send_request<'a>(
            &'a self,
            _method: &'a str,
            _params: serde_json::Value,
            _extra_headers: &'a HashMap<String, String>,
        ) -> Pin<Box<dyn Future<Output = ClientResult<serde_json::Value>> + Send + 'a>> {
            Box::pin(async { Ok(serde_json::json!({})) })
        }
        fn send_streaming_request<'a>(
            &'a self,
            _method: &'a str,
            _params: serde_json::Value,
            _extra_headers: &'a HashMap<String, String>,
        ) -> Pin<Box<dyn Future<Output = ClientResult<EventStream>> + Send + 'a>> {
            Box::pin(async {
                Err(ClientError::Transport(
                    "streaming stub not expected to succeed".into(),
                ))
            })
        }
        fn supports_borrowed_params(&self) -> bool {
            true
        }
        fn send_borrowed_request_with_query<'a>(
            &'a self,
            _method: &'a str,
            _params: &'a serde_json::Value,
            _extra_headers: &'a HashMap<String, String>,
            _query: &'a [(String, String)],
        ) -> Pin<Box<dyn Future<Output = ClientResult<serde_json::Value>> + Send + 'a>> {
            Box::pin(async { Ok(serde_json::json!({})) })
        }
        fn send_borrowed_streaming_request_with_query<'a>(
            &'a self,
            _method: &'a str,
            _params: &'a serde_json::Value,
            _extra_headers: &'a HashMap<String, String>,
            _query: &'a [(String, String)],
        ) -> Pin<Box<dyn Future<Output = ClientResult<EventStream>> + Send + 'a>> {
            Box::pin(async {
                Err(ClientError::Transport(
                    "streaming stub not expected to succeed".into(),
                ))
            })
        }
    }

    let keyed_params = keyed_send_params(GOOD_KEY);
    let headers = HashMap::new();

    // 1. Unary borrowed send with peer_honours_idempotency = false must trigger the latch.
    let unary = RetryTransport::new(Box::new(OkBorrowedTransport), RetryPolicy::default());
    assert!(!unary.warned_unhonoured_key.load(Ordering::Relaxed));
    unary
        .send_borrowed_request_with_query("SendMessage", &keyed_params, &headers, &[])
        .await
        .unwrap();
    assert!(
        unary.warned_unhonoured_key.load(Ordering::Relaxed),
        "send_borrowed_request_with_query must invoke warn_if_unhonoured_idempotency_key"
    );

    // 2. Streaming borrowed send with peer_honours_idempotency = false must trigger the latch.
    let streaming = RetryTransport::new(Box::new(OkBorrowedTransport), RetryPolicy::default());
    assert!(!streaming.warned_unhonoured_key.load(Ordering::Relaxed));
    let _ = streaming
        .send_borrowed_streaming_request_with_query(
            "SendStreamingMessage",
            &keyed_params,
            &headers,
            &[],
        )
        .await;
    assert!(
        streaming.warned_unhonoured_key.load(Ordering::Relaxed),
        "send_borrowed_streaming_request_with_query must invoke warn_if_unhonoured_idempotency_key"
    );

    // 3. max_retries == 0 on borrowed send still triggers the warning latch.
    let zero_retries = RetryTransport::new(
        Box::new(OkBorrowedTransport),
        RetryPolicy::default().with_max_retries(0),
    );
    zero_retries
        .send_borrowed_request_with_query("SendMessage", &keyed_params, &headers, &[])
        .await
        .unwrap();
    assert!(
        zero_retries.warned_unhonoured_key.load(Ordering::Relaxed),
        "borrowed send with max_retries == 0 must still warn on unhonoured key"
    );

    // 4. When peer_honours_idempotency = true, the latch must stay false.
    let honoured = RetryTransport::new(Box::new(OkBorrowedTransport), RetryPolicy::default())
        .with_peer_honouring_idempotency(true);
    honoured
        .send_borrowed_request_with_query("SendMessage", &keyed_params, &headers, &[])
        .await
        .unwrap();
    assert!(
        !honoured.warned_unhonoured_key.load(Ordering::Relaxed),
        "must not warn when peer honours idempotency"
    );
}

/// Infinite `jittered_secs` is caught by `!finite`. The `delete !` mutation
/// flips the first condition and returns backoff even for finite values;
/// this test pairs with `apply_jitter_normal_factor` which proves the
/// finite case goes through `from_secs_f64`.
///
/// The `|| → &&` mutation requires BOTH non-finite AND negative to return
/// backoff; with `+∞` we hit non-finite but positive, so `&&` would fall
/// through to `Duration::from_secs_f64(+∞)` which panics, failing the test.
#[test]
fn apply_jitter_infinite_factor_returns_backoff() {
    assert_eq!(
        apply_jitter(Duration::from_secs(2), f64::INFINITY),
        Duration::from_secs(2),
        "infinite factor must short-circuit to backoff"
    );
}

#[test]
fn apply_jitter_nan_factor_returns_backoff() {
    assert_eq!(
        apply_jitter(Duration::from_secs(4), f64::NAN),
        Duration::from_secs(4),
        "NaN factor must short-circuit to backoff"
    );
}
