// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Unit tests for [`RetryTransport`] unary and streaming retry loops and backoff timing.

use super::*;

// ── Mock transport for retry tests ────────────────────────────────────

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::streaming::EventStream;

/// The backoff half of the wall-clock formula on [`RetryPolicy`] is what
/// the code actually does.
///
/// That doc tells a caller to budget
/// `(max_retries + 1) × request_timeout + the backoffs between them`, and
/// quotes ~124 seconds at the shipped defaults for a client configured
/// with "timeout: 30 seconds". A number in prose is a number nothing
/// checks, so this pins the part `RetryTransport` owns: the gaps.
///
/// Virtual time, not wall-clock — `tokio::time::pause` makes the assertion
/// exact instead of approximately-under-some-slack, and keeps a test that
/// asserts seconds running in microseconds.
///
/// The request-timeout half is deliberately not asserted here: it belongs
/// to the inner transport, and this mock returns instantly so the elapsed
/// time *is* the backoff sum.
#[tokio::test(start_paused = true)]
async fn the_documented_backoff_arithmetic_is_what_it_does() {
    let inner = FailNTransport::new(usize::MAX, serde_json::json!(null));
    let calls = Arc::clone(&inner.call_count);
    let retry = RetryTransport::new(
        Box::new(inner),
        RetryPolicy {
            max_retries: 3,
            initial_backoff: Duration::from_millis(500),
            max_backoff: Duration::from_secs(30),
            // 1.0, so the expected sum does not depend on the jitter that
            // `initial_backoff` alone would be subject to under growth.
            backoff_multiplier: 1.0,
            ..RetryPolicy::default()
        },
    );

    let started = tokio::time::Instant::now();
    // `GetTask`, because a non-idempotent method is not retried at all —
    // which is the subject of its own tests, and would make this one
    // measure a single attempt.
    let result = retry
        .send_request("GetTask", serde_json::json!({}), &HashMap::new())
        .await;
    let elapsed = started.elapsed();

    assert!(
        result.is_err(),
        "every attempt fails, so the call must fail"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        4,
        "max_retries 3 must mean 4 attempts — the formula's (max_retries + 1)"
    );

    // Three gaps of 500ms under *full* jitter — `jittered` returns a
    // duration in `[backoff/2, backoff)` — so the sum lies in
    // [750ms, 1500ms). Asserting the band rather than a point is the
    // honest form: the jitter is deliberate anti-thundering-herd, and a
    // test demanding exactly 1.5s would be asserting its absence.
    //
    // The band was written as ±25% first, from a glance at `apply_jitter`
    // rather than at `jittered` above it. Full jitter halves the floor,
    // and a band that cannot be violated is a test that passes for no
    // reason.
    assert!(
        elapsed >= Duration::from_millis(750) && elapsed < Duration::from_millis(1_500),
        "three fully-jittered 500ms gaps must total in [750ms, 1500ms), got {elapsed:?}"
    );
}

/// A transport that fails N times with a retryable error, then succeeds.
pub(super) struct FailNTransport {
    failures_remaining: Arc<AtomicUsize>,
    success_response: serde_json::Value,
    pub(super) call_count: Arc<AtomicUsize>,
}

impl FailNTransport {
    pub(super) fn new(fail_count: usize, response: serde_json::Value) -> Self {
        Self {
            failures_remaining: Arc::new(AtomicUsize::new(fail_count)),
            success_response: response,
            call_count: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl crate::transport::Transport for FailNTransport {
    fn send_request<'a>(
        &'a self,
        _method: &'a str,
        _params: serde_json::Value,
        _extra_headers: &'a HashMap<String, String>,
    ) -> Pin<Box<dyn Future<Output = ClientResult<serde_json::Value>> + Send + 'a>> {
        self.call_count.fetch_add(1, Ordering::SeqCst);
        let remaining = self.failures_remaining.fetch_sub(1, Ordering::SeqCst);
        let resp = self.success_response.clone();
        Box::pin(async move {
            if remaining > 0 {
                Err(ClientError::Timeout("transient".into()))
            } else {
                Ok(resp)
            }
        })
    }

    fn send_streaming_request<'a>(
        &'a self,
        _method: &'a str,
        _params: serde_json::Value,
        _extra_headers: &'a HashMap<String, String>,
    ) -> Pin<Box<dyn Future<Output = ClientResult<EventStream>> + Send + 'a>> {
        self.call_count.fetch_add(1, Ordering::SeqCst);
        let remaining = self.failures_remaining.fetch_sub(1, Ordering::SeqCst);
        Box::pin(async move {
            if remaining > 0 {
                Err(ClientError::Timeout("transient".into()))
            } else {
                Err(ClientError::Transport("streaming not mocked".into()))
            }
        })
    }
}

/// A transport that always fails with a non-retryable error.
struct NonRetryableErrorTransport {
    call_count: Arc<AtomicUsize>,
}

impl NonRetryableErrorTransport {
    fn new() -> Self {
        Self {
            call_count: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl crate::transport::Transport for NonRetryableErrorTransport {
    fn send_request<'a>(
        &'a self,
        _method: &'a str,
        _params: serde_json::Value,
        _extra_headers: &'a HashMap<String, String>,
    ) -> Pin<Box<dyn Future<Output = ClientResult<serde_json::Value>> + Send + 'a>> {
        self.call_count.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move { Err(ClientError::InvalidEndpoint("bad url".into())) })
    }

    fn send_streaming_request<'a>(
        &'a self,
        _method: &'a str,
        _params: serde_json::Value,
        _extra_headers: &'a HashMap<String, String>,
    ) -> Pin<Box<dyn Future<Output = ClientResult<EventStream>> + Send + 'a>> {
        self.call_count.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move { Err(ClientError::InvalidEndpoint("bad url".into())) })
    }
}

#[tokio::test]
async fn retry_transport_retries_on_transient_error() {
    let inner = FailNTransport::new(2, serde_json::json!({"ok": true}));
    let call_count = Arc::clone(&inner.call_count);
    let transport = RetryTransport::new(
        Box::new(inner),
        RetryPolicy::default()
            .with_initial_backoff(Duration::from_millis(1))
            .with_max_retries(3),
    );

    let headers = HashMap::new();
    let result = transport
        .send_request("GetTask", serde_json::Value::Null, &headers)
        .await;
    assert!(result.is_ok(), "should succeed after retries");
    assert_eq!(
        call_count.load(Ordering::SeqCst),
        3,
        "should have made 3 attempts (2 failures + 1 success)"
    );
}

#[tokio::test]
async fn retry_transport_gives_up_after_max_retries() {
    // Fail more times than max_retries allows.
    let inner = FailNTransport::new(10, serde_json::json!({"ok": true}));
    let call_count = Arc::clone(&inner.call_count);
    let transport = RetryTransport::new(
        Box::new(inner),
        RetryPolicy::default()
            .with_initial_backoff(Duration::from_millis(1))
            .with_max_retries(2),
    );

    let headers = HashMap::new();
    let result = transport
        .send_request("GetTask", serde_json::Value::Null, &headers)
        .await;
    assert!(result.is_err(), "should fail after exhausting retries");
    assert_eq!(
        call_count.load(Ordering::SeqCst),
        3,
        "should have made 3 attempts (initial + 2 retries)"
    );
}

#[tokio::test]
async fn retry_transport_no_retry_on_non_retryable() {
    let inner = NonRetryableErrorTransport::new();
    let call_count = Arc::clone(&inner.call_count);
    let transport = RetryTransport::new(
        Box::new(inner),
        RetryPolicy::default()
            .with_initial_backoff(Duration::from_millis(1))
            .with_max_retries(3),
    );

    let headers = HashMap::new();
    let result = transport
        .send_request("GetTask", serde_json::Value::Null, &headers)
        .await;
    assert!(result.is_err());
    assert!(matches!(
        result.unwrap_err(),
        ClientError::InvalidEndpoint(_)
    ));
    assert_eq!(
        call_count.load(Ordering::SeqCst),
        1,
        "non-retryable error should not be retried"
    );
}

#[tokio::test]
async fn retry_transport_streaming_retries() {
    let inner = FailNTransport::new(1, serde_json::json!(null));
    let call_count = Arc::clone(&inner.call_count);
    let transport = RetryTransport::new(
        Box::new(inner),
        RetryPolicy::default()
            .with_initial_backoff(Duration::from_millis(1))
            .with_max_retries(2),
    );

    let headers = HashMap::new();
    let result = transport
        .send_streaming_request("SubscribeToTask", serde_json::Value::Null, &headers)
        .await;
    // After 1 transient failure, the mock returns a Transport error
    // (non-retryable) on "success" path, but the point is it retried.
    assert!(result.is_err());
    assert_eq!(
        call_count.load(Ordering::SeqCst),
        2,
        "should have retried once for streaming"
    );
}

#[tokio::test]
async fn retry_transport_streaming_no_retry_on_non_retryable() {
    let inner = NonRetryableErrorTransport::new();
    let call_count = Arc::clone(&inner.call_count);
    let transport = RetryTransport::new(
        Box::new(inner),
        RetryPolicy::default()
            .with_initial_backoff(Duration::from_millis(1))
            .with_max_retries(3),
    );

    let headers = HashMap::new();
    let result = transport
        .send_streaming_request("SubscribeToTask", serde_json::Value::Null, &headers)
        .await;
    assert!(matches!(
        result.unwrap_err(),
        ClientError::InvalidEndpoint(_)
    ));
    assert_eq!(
        call_count.load(Ordering::SeqCst),
        1,
        "non-retryable streaming error should not be retried"
    );
}

/// Test successful streaming after retry (covers line 227).
/// Uses a transport that fails once then returns a real `EventStream`.
#[tokio::test]
async fn retry_transport_streaming_succeeds_after_retry() {
    use tokio::sync::mpsc;

    /// A transport that fails once, then returns a valid `EventStream`.
    struct FailThenStreamTransport {
        call_count: Arc<AtomicUsize>,
    }

    impl crate::transport::Transport for FailThenStreamTransport {
        fn send_request<'a>(
            &'a self,
            _method: &'a str,
            _params: serde_json::Value,
            _extra_headers: &'a HashMap<String, String>,
        ) -> Pin<Box<dyn Future<Output = ClientResult<serde_json::Value>> + Send + 'a>> {
            Box::pin(async move { Ok(serde_json::Value::Null) })
        }

        fn send_streaming_request<'a>(
            &'a self,
            _method: &'a str,
            _params: serde_json::Value,
            _extra_headers: &'a HashMap<String, String>,
        ) -> Pin<Box<dyn Future<Output = ClientResult<EventStream>> + Send + 'a>> {
            let attempt = self.call_count.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if attempt == 0 {
                    Err(ClientError::Timeout("transient timeout".into()))
                } else {
                    // Return a real EventStream
                    let (tx, rx) = mpsc::channel(8);
                    drop(tx); // close immediately
                    Ok(EventStream::new(rx))
                }
            })
        }
    }

    let call_count = Arc::new(AtomicUsize::new(0));
    let inner = FailThenStreamTransport {
        call_count: Arc::clone(&call_count),
    };
    let transport = RetryTransport::new(
        Box::new(inner),
        RetryPolicy::default()
            .with_initial_backoff(Duration::from_millis(1))
            .with_max_retries(2),
    );

    let headers = HashMap::new();
    let result = transport
        .send_streaming_request("SubscribeToTask", serde_json::Value::Null, &headers)
        .await;
    assert!(result.is_ok(), "streaming should succeed after retry");
    assert_eq!(
        call_count.load(Ordering::SeqCst),
        2,
        "should have made 2 attempts (1 failure + 1 success)"
    );
}

#[tokio::test]
async fn retry_transport_streaming_exhausts_retries() {
    let inner = FailNTransport::new(10, serde_json::json!(null));
    let call_count = Arc::clone(&inner.call_count);
    let transport = RetryTransport::new(
        Box::new(inner),
        RetryPolicy::default()
            .with_initial_backoff(Duration::from_millis(1))
            .with_max_retries(2),
    );

    let headers = HashMap::new();
    let result = transport
        .send_streaming_request("SubscribeToTask", serde_json::Value::Null, &headers)
        .await;
    assert!(result.is_err());
    assert_eq!(
        call_count.load(Ordering::SeqCst),
        3,
        "should make 3 attempts total for streaming"
    );
}

#[tokio::test]
async fn retry_transport_succeeds_without_retry_on_first_attempt() {
    let inner = FailNTransport::new(0, serde_json::json!({"ok": true}));
    let call_count = Arc::clone(&inner.call_count);
    let transport = RetryTransport::new(
        Box::new(inner),
        RetryPolicy::default()
            .with_initial_backoff(Duration::from_millis(1))
            .with_max_retries(3),
    );

    let headers = HashMap::new();
    let result = transport
        .send_request("GetTask", serde_json::Value::Null, &headers)
        .await;
    assert!(result.is_ok());
    assert_eq!(
        call_count.load(Ordering::SeqCst),
        1,
        "should succeed on first try"
    );
}

// ── Mutation-killing: attempt > 0 boundary (lines 158, 205) ──────────

/// Kills mutant: `attempt > 0` → `attempt >= 0` or `attempt == 0`.
/// With paused time, any sleep advances the clock. The first attempt
/// must NOT sleep, so elapsed should be zero.
#[tokio::test(start_paused = true)]
async fn no_backoff_before_first_attempt() {
    let inner = FailNTransport::new(0, serde_json::json!({"ok": true}));
    let transport = RetryTransport::new(
        Box::new(inner),
        RetryPolicy::default()
            .with_initial_backoff(Duration::from_secs(100))
            .with_max_retries(1),
    );

    let start = tokio::time::Instant::now();
    let headers = HashMap::new();
    let result = transport
        .send_request("GetTask", serde_json::Value::Null, &headers)
        .await;
    assert!(result.is_ok());
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "first attempt must not sleep, elapsed: {:?}",
        start.elapsed()
    );
}

/// Kills mutant: `attempt > 0` → `attempt < 0` (never sleeps).
/// Verifies that a retry DOES sleep by checking that elapsed time is
/// at least half the initial backoff (due to jitter).
#[tokio::test(start_paused = true)]
async fn backoff_applied_on_retry() {
    let inner = FailNTransport::new(1, serde_json::json!({"ok": true}));
    let transport = RetryTransport::new(
        Box::new(inner),
        RetryPolicy::default()
            .with_initial_backoff(Duration::from_secs(100))
            .with_max_retries(2),
    );

    let start = tokio::time::Instant::now();
    let headers = HashMap::new();
    let result = transport
        .send_request("GetTask", serde_json::Value::Null, &headers)
        .await;
    assert!(result.is_ok());
    assert!(
        start.elapsed() >= Duration::from_secs(50),
        "retry should sleep (jittered backoff), elapsed: {:?}",
        start.elapsed()
    );
}

/// Same as `no_backoff_before_first_attempt` but for streaming requests.
#[tokio::test(start_paused = true)]
async fn no_backoff_before_first_streaming_attempt() {
    use tokio::sync::mpsc;

    struct ImmediateStreamTransport;
    impl crate::transport::Transport for ImmediateStreamTransport {
        fn send_request<'a>(
            &'a self,
            _method: &'a str,
            _params: serde_json::Value,
            _extra_headers: &'a HashMap<String, String>,
        ) -> Pin<Box<dyn Future<Output = ClientResult<serde_json::Value>> + Send + 'a>> {
            Box::pin(async { Ok(serde_json::Value::Null) })
        }
        fn send_streaming_request<'a>(
            &'a self,
            _method: &'a str,
            _params: serde_json::Value,
            _extra_headers: &'a HashMap<String, String>,
        ) -> Pin<Box<dyn Future<Output = ClientResult<EventStream>> + Send + 'a>> {
            Box::pin(async {
                let (tx, rx) = mpsc::channel(1);
                drop(tx);
                Ok(EventStream::new(rx))
            })
        }
    }

    let transport = RetryTransport::new(
        Box::new(ImmediateStreamTransport),
        RetryPolicy::default()
            .with_initial_backoff(Duration::from_secs(100))
            .with_max_retries(1),
    );

    let start = tokio::time::Instant::now();
    let headers = HashMap::new();
    let result = transport
        .send_streaming_request("SubscribeToTask", serde_json::Value::Null, &headers)
        .await;
    assert!(result.is_ok());
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "first streaming attempt must not sleep, elapsed: {:?}",
        start.elapsed()
    );
}

/// Same as `backoff_applied_on_retry` but for streaming requests.
#[tokio::test(start_paused = true)]
async fn backoff_applied_on_streaming_retry() {
    let inner = FailNTransport::new(1, serde_json::json!(null));
    let transport = RetryTransport::new(
        Box::new(inner),
        RetryPolicy::default()
            .with_initial_backoff(Duration::from_secs(100))
            .with_max_retries(2),
    );

    let start = tokio::time::Instant::now();
    let headers = HashMap::new();
    let _result = transport
        .send_streaming_request("SubscribeToTask", serde_json::Value::Null, &headers)
        .await;
    // After 1 transient failure, the mock returns a different error on "success".
    // The important thing is that the retry slept.
    assert!(
        start.elapsed() >= Duration::from_secs(50),
        "streaming retry should sleep, elapsed: {:?}",
        start.elapsed()
    );
}

// ── Mutation-killing: cap_backoff boundary (line 250) ────────────────

/// Kills mutant: `next_secs < 0.0` → `next_secs <= 0.0` or `== 0.0`.
/// With `multiplier=0`, `next_secs=0.0`. The guard should NOT trigger (0 is valid).
#[test]
fn cap_backoff_zero_multiplier_returns_zero() {
    let max = Duration::from_secs(30);
    let result = cap_backoff(Duration::from_secs(5), 0.0, max);
    assert_eq!(
        result,
        Duration::ZERO,
        "0 * any = 0, should not clamp to max"
    );
}
