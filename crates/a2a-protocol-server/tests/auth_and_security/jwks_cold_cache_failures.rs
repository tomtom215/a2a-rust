// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! An identity provider that is down must be asked once, not once per request
//! (adversarial review R4, 2026-11-12).
//!
//! With an empty or expired key cache, `RemoteJwks::get` serialised callers on
//! a lock and let each in turn fetch: a failed fetch leaves no fresh cache, so
//! every waiter made its own fetch to a provider that had just failed, each
//! waiting out the provider's full budget in turn. These tests drive a real
//! provider (a loopback socket) that fails fast, stalls, and recovers, with
//! many concurrent callers presenting syntactically valid tokens that reach
//! the key lookup.

#![cfg(feature = "auth-jwt")]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use a2a_protocol_server::auth::jwt::{JwtAuthInterceptor, JwtValidator};
use a2a_protocol_server::call_context::CallContext;
use a2a_protocol_server::interceptor::ServerInterceptor;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[allow(dead_code)]
mod vectors {
    include!("../../src/auth/jwt_test_vectors.rs");
}
use vectors::{RS256_E, RS256_N, RS256_UNKNOWN_KID, RS256_VALID, RS256_WRONG_KEY};

/// What the provider does with a request.
const FAIL: usize = 0;
const STALL: usize = 1;
const SERVE: usize = 2;
const SERVE_OLD_KID: usize = 3;
const SERVE_SLOW_ROTATED: usize = 4;
const SERVE_FAST_ROTATED: usize = 5;

struct Provider {
    url: String,
    mode: Arc<AtomicUsize>,
    /// Requests the provider has accepted.
    fetches: Arc<AtomicUsize>,
}

async fn provider(initial: usize) -> Provider {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mode = Arc::new(AtomicUsize::new(initial));
    let fetches = Arc::new(AtomicUsize::new(0));
    let (m, f) = (Arc::clone(&mode), Arc::clone(&fetches));
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let (m, f) = (Arc::clone(&m), Arc::clone(&f));
            tokio::spawn(async move {
                // Drain the full HTTP/1.1 request headers before replying so
                // dropping `sock` cannot send TCP RST over unread request bytes.
                let mut req = Vec::with_capacity(256);
                let mut buf = [0_u8; 512];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") && req.len() < 8192 {
                    match sock.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => req.extend_from_slice(&buf[..n]),
                    }
                }
                f.fetch_add(1, Ordering::SeqCst);
                let reply = match m.load(Ordering::SeqCst) {
                    STALL => std::future::pending().await,
                    mode @ (SERVE | SERVE_SLOW_ROTATED | SERVE_FAST_ROTATED) => {
                        if mode == SERVE_SLOW_ROTATED {
                            tokio::time::sleep(Duration::from_millis(150)).await;
                        } else if mode == SERVE_FAST_ROTATED {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                        let body = format!(
                            r#"{{"keys":[{{"kty":"RSA","kid":"rk1","use":"sig","n":"{RS256_N}","e":"{RS256_E}"}}]}}"#
                        );
                        format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    }
                    SERVE_OLD_KID => {
                        let body = format!(
                            r#"{{"keys":[{{"kty":"RSA","kid":"rk-old","use":"sig","n":"{RS256_N}","e":"{RS256_E}"}}]}}"#
                        );
                        format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    }
                    _ => "HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_owned(),
                };
                let _ = sock.write_all(reply.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    Provider {
        url: format!("http://127.0.0.1:{}/jwks", addr.port()),
        mode,
        fetches,
    }
}

fn validator() -> JwtValidator {
    JwtValidator::new()
        .with_issuer("https://issuer.test")
        .with_audience("a2a-agent")
}

fn ctx() -> CallContext {
    let mut headers = std::collections::HashMap::new();
    headers.insert(
        "authorization".to_owned(),
        format!("Bearer {RS256_WRONG_KEY}"),
    );
    CallContext::new("SendMessage").with_http_headers(headers)
}

fn ctx_unknown_kid() -> CallContext {
    let mut headers = std::collections::HashMap::new();
    headers.insert(
        "authorization".to_owned(),
        format!("Bearer {RS256_UNKNOWN_KID}"),
    );
    CallContext::new("SendMessage").with_http_headers(headers)
}

fn ctx_valid() -> CallContext {
    let mut headers = std::collections::HashMap::new();
    headers.insert("authorization".to_owned(), format!("Bearer {RS256_VALID}"));
    CallContext::new("SendMessage").with_http_headers(headers)
}

/// 100 concurrent requests against a provider that answers 503 at once, with a
/// cold cache: one fetch per cooldown, not one per request. Every request is
/// still refused (fail closed), and quickly.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_provider_that_fails_is_asked_once_per_cooldown_not_once_per_request() {
    let p = provider(FAIL).await;
    let interceptor = Arc::new(
        JwtAuthInterceptor::from_jwks_url(validator(), &p.url)
            .with_jwks_refetch_interval(Duration::from_secs(30)),
    );
    let started = Instant::now();
    let calls: Vec<_> = (0..100)
        .map(|_| {
            let interceptor = Arc::clone(&interceptor);
            tokio::spawn(async move { interceptor.before(&ctx()).await })
        })
        .collect();
    for call in calls {
        assert!(
            call.await.unwrap().is_err(),
            "a failed key fetch fails closed"
        );
    }
    let fetches = p.fetches.load(Ordering::SeqCst);
    assert!(
        fetches <= 2,
        "{fetches} fetches for 100 concurrent requests to a provider that had just failed"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );

    // And later requests, still inside the cooldown, do not fetch either.
    for _ in 0..20 {
        assert!(interceptor.before(&ctx()).await.is_err());
    }
    assert!(
        p.fetches.load(Ordering::SeqCst) <= fetches,
        "a request inside the cooldown fetched again"
    );
}

/// When the provider comes back, the first request after the cooldown fetches,
/// the keys are cached, and nothing is fetched again within their lifetime.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_provider_is_asked_again_after_the_cooldown_and_recovery_is_seen() {
    let p = provider(FAIL).await;
    let interceptor = JwtAuthInterceptor::from_jwks_url(validator(), &p.url)
        .with_jwks_refetch_interval(Duration::from_millis(300));
    let first = interceptor.before(&ctx()).await.expect_err("provider down");
    assert!(
        first.auth_rejection().is_none(),
        "a dependency failure, not a rejection: {first:?}"
    );

    p.mode.store(SERVE, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(450)).await;
    let wrong_key = interceptor.before(&ctx()).await.expect_err("wrong key");
    assert!(
        wrong_key.auth_rejection().is_some(),
        "keys were fetched, so the token is refused as a token: {wrong_key:?}"
    );
    let after_recovery = p.fetches.load(Ordering::SeqCst);
    for _ in 0..20 {
        let _ = interceptor.before(&ctx()).await;
    }
    assert_eq!(
        p.fetches.load(Ordering::SeqCst),
        after_recovery,
        "the keys are cached"
    );
}

/// A provider that accepts the connection and never answers: the first request
/// holds the fetch for the whole budget, and no request behind it waits more
/// than about that, fetches again, or is let through unvalidated.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_provider_that_stalls_costs_each_request_at_most_one_budget() {
    let p = provider(STALL).await;
    let interceptor = Arc::new(
        JwtAuthInterceptor::from_jwks_url(validator(), &p.url)
            .with_jwks_refetch_interval(Duration::from_secs(30))
            .with_jwks_fetch_budget(Duration::from_secs(1)),
    );
    let started = Instant::now();
    let calls: Vec<_> = (0..100)
        .map(|_| {
            let interceptor = Arc::clone(&interceptor);
            tokio::spawn(async move {
                let outcome = interceptor.before(&ctx()).await;
                (outcome.is_err(), started.elapsed())
            })
        })
        .collect();
    let mut slowest = Duration::ZERO;
    for call in calls {
        let (refused, took) = call.await.unwrap();
        assert!(refused, "no keys, no validation");
        slowest = slowest.max(took);
    }
    assert!(
        slowest < Duration::from_secs(4),
        "the slowest request waited {slowest:?} behind a stalled provider (budget 1 s)"
    );
    let fetches = p.fetches.load(Ordering::SeqCst);
    assert!(fetches <= 2, "{fetches} fetches to a provider that stalled");
}

/// The queue behind a stalled fetch is bounded: requests past it are refused at
/// once, not parked for the budget.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn requests_past_the_waiter_bound_are_refused_at_once() {
    let p = provider(STALL).await;
    let interceptor = Arc::new(
        JwtAuthInterceptor::from_jwks_url(validator(), &p.url)
            .with_jwks_refetch_interval(Duration::from_secs(30))
            .with_jwks_fetch_budget(Duration::from_secs(3)),
    );
    let started = Instant::now();
    let early = Arc::new(AtomicUsize::new(0));
    let calls: Vec<_> = (0..400)
        .map(|_| {
            let (interceptor, early) = (Arc::clone(&interceptor), Arc::clone(&early));
            tokio::spawn(async move {
                let _ = interceptor.before(&ctx()).await;
                if started.elapsed() < Duration::from_millis(1_000) {
                    early.fetch_add(1, Ordering::SeqCst);
                }
            })
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    let refused_early = early.load(Ordering::SeqCst);
    assert!(
        refused_early >= 100,
        "{refused_early} of 400 requests were refused within a second; the others were queued without bound"
    );
    for call in calls {
        call.await.unwrap();
    }
}

/// An operator who sets the cooldown to zero asked for a fetch per request; each
/// request is still bounded by its own deadline, so the queue behind a stalled
/// fetch is not k times the budget.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_no_cooldown_each_request_is_still_bounded_by_the_budget() {
    let p = provider(STALL).await;
    let interceptor = Arc::new(
        JwtAuthInterceptor::from_jwks_url(validator(), &p.url)
            .with_jwks_refetch_interval(Duration::ZERO)
            .with_jwks_fetch_budget(Duration::from_secs(1)),
    );
    let started = Instant::now();
    let calls: Vec<_> = (0..6)
        .map(|_| {
            let interceptor = Arc::clone(&interceptor);
            tokio::spawn(async move { interceptor.before(&ctx()).await.is_err() })
        })
        .collect();
    for call in calls {
        assert!(call.await.unwrap());
    }
    assert!(
        started.elapsed() < Duration::from_millis(3_500),
        "six requests behind stalled fetches took {:?}: queued one budget after another",
        started.elapsed()
    );
}

/// Warm-cache unknown-`kid` flood against a stalled provider: `RemoteJwks::refetch`
/// must enforce the same waiter cap (`<= 256`), timeout budget and failure cooldown
/// as `get()` so an unauthenticated flood of unknown `kid` tokens cannot queue
/// unbounded tasks behind a stalled IdP.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unknown_kid_refetch_flood_bounds_waiters_and_records_cooldown() {
    let p = provider(SERVE).await;
    let interceptor = Arc::new(
        JwtAuthInterceptor::from_jwks_url(validator(), &p.url)
            .with_jwks_refetch_interval(Duration::from_millis(100))
            .with_jwks_fetch_budget(Duration::from_secs(2)),
    );
    // Warm the cache first with a real fetch (SERVE returns `kid = "rk1"`).
    let warmup = interceptor.before(&ctx()).await.expect_err("wrong key");
    assert!(
        warmup.auth_rejection().is_some(),
        "cache warmed; token refused as wrong key: {warmup:?}"
    );
    assert_eq!(p.fetches.load(Ordering::SeqCst), 1);

    // Wait past the refetch interval, then stall the provider so the next
    // unknown-`kid` token triggers `refetch()`.
    tokio::time::sleep(Duration::from_millis(150)).await;
    p.mode.store(STALL, Ordering::SeqCst);

    let started = Instant::now();
    let early = Arc::new(AtomicUsize::new(0));
    let calls: Vec<_> = (0..500)
        .map(|_| {
            let (interceptor, early) = (Arc::clone(&interceptor), Arc::clone(&early));
            tokio::spawn(async move {
                let res = interceptor.before(&ctx_unknown_kid()).await;
                assert!(res.is_err(), "unknown kid must be rejected");
                if started.elapsed() < Duration::from_millis(1_000) {
                    early.fetch_add(1, Ordering::SeqCst);
                }
            })
        })
        .collect();

    tokio::time::sleep(Duration::from_millis(1_100)).await;
    let refused_early = early.load(Ordering::SeqCst);
    assert!(
        refused_early >= 200,
        "only {refused_early} of 500 unknown-kid requests were rejected promptly; refetch queued without bound"
    );
    for call in calls {
        call.await.unwrap();
    }
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "500 unknown-kid requests took {:?} behind a 2s stalled refetch",
        started.elapsed()
    );
    // Warmup fetch (1) + exactly 1 stalled refetch attempt.
    let fetches = p.fetches.load(Ordering::SeqCst);
    assert_eq!(
        fetches, 2,
        "expected warmup (1) + 1 stalled refetch (2 total), saw {fetches} fetches"
    );
}

/// Concurrent valid callers arriving with a newly rotated `kid` while a
/// refetch is in flight must wait for it (up to `MAX_REFRESH_WAITERS`) and
/// validate against the newly fetched keys — not fail with spurious 401s.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_rotated_key_requests_coalesce_onto_single_in_flight_refetch() {
    let p = provider(SERVE_OLD_KID).await;
    let interceptor = Arc::new(
        JwtAuthInterceptor::from_jwks_url(validator(), &p.url)
            .with_jwks_refetch_interval(Duration::from_millis(100))
            .with_jwks_fetch_budget(Duration::from_secs(5)),
    );
    // Warm the cache with `kid = "rk-old"`.
    let warmup = interceptor
        .before(&ctx_valid())
        .await
        .expect_err("old key does not cover rk1");
    assert!(
        warmup.auth_rejection().is_some(),
        "warmup must warm the cache and fail on key miss, not transport: {warmup:?}"
    );
    assert_eq!(p.fetches.load(Ordering::SeqCst), 1);

    // Wait past refetch_interval, then rotate to `kid = "rk1"` with a 150ms
    // provider delay so all 20 concurrent requests arrive while the single
    // rotation refetch is in flight.
    tokio::time::sleep(Duration::from_millis(150)).await;
    p.mode.store(SERVE_SLOW_ROTATED, Ordering::SeqCst);

    let calls: Vec<_> = (0..20)
        .map(|_| {
            let interceptor = Arc::clone(&interceptor);
            tokio::spawn(async move { interceptor.before(&ctx_valid()).await })
        })
        .collect();
    for call in calls {
        call.await
            .unwrap()
            .expect("rotated-key caller must coalesce onto the in-flight refetch and succeed");
    }
    assert_eq!(
        p.fetches.load(Ordering::SeqCst),
        2,
        "20 concurrent rotated-key callers must trigger exactly one refetch"
    );
}

/// Regression for the `RefreshState` TOCTOU when a rotation fetch completes
/// faster than `refetch_interval` (the normal production case): concurrent
/// callers that observed the old cache generation must never get a spurious
/// 401 when the refresh finishes and resets `in_flight` while `last_attempt`
/// is still within `refetch_interval`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fast_rotated_key_refetch_coalesces_without_spurious_401() {
    let p = provider(SERVE_OLD_KID).await;
    let interceptor = Arc::new(
        JwtAuthInterceptor::from_jwks_url(validator(), &p.url)
            .with_jwks_refetch_interval(Duration::from_millis(200))
            .with_jwks_fetch_budget(Duration::from_secs(5)),
    );
    let warmup = interceptor
        .before(&ctx_valid())
        .await
        .expect_err("old key does not cover rk1");
    assert!(warmup.auth_rejection().is_some(), "{warmup:?}");
    assert_eq!(p.fetches.load(Ordering::SeqCst), 1);

    tokio::time::sleep(Duration::from_millis(250)).await;
    p.mode.store(SERVE_FAST_ROTATED, Ordering::SeqCst);

    let calls: Vec<_> = (0..40)
        .map(|_| {
            let interceptor = Arc::clone(&interceptor);
            tokio::spawn(async move { interceptor.before(&ctx_valid()).await })
        })
        .collect();
    for call in calls {
        call.await
            .unwrap()
            .expect("fast rotated-key caller must never get a spurious 401");
    }
    assert_eq!(p.fetches.load(Ordering::SeqCst), 2);
}

/// Dropping an unauthenticated caller mid-JWKS refetch must not stamp
/// `last_attempt` early or abort the fetch in a way that locks out a
/// legitimate caller presenting the newly rotated key.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dropping_caller_mid_refetch_does_not_poison_cooldown_or_block_rotated_key() {
    let p = provider(SERVE_OLD_KID).await;
    let interceptor = Arc::new(
        JwtAuthInterceptor::from_jwks_url(validator(), &p.url)
            .with_jwks_refetch_interval(Duration::from_millis(600))
            .with_jwks_fetch_budget(Duration::from_secs(5)),
    );
    // Warm the cache with `kid = "rk-old"` (1st fetch).
    let warmup = interceptor
        .before(&ctx_valid())
        .await
        .expect_err("old key does not cover rk1");
    assert!(warmup.auth_rejection().is_some(), "{warmup:?}");
    assert_eq!(p.fetches.load(Ordering::SeqCst), 1);

    // Wait past refetch_interval, then rotate to `kid = "rk1"` (150ms response).
    tokio::time::sleep(Duration::from_millis(650)).await;
    p.mode.store(SERVE_SLOW_ROTATED, Ordering::SeqCst);

    // Attacker sends unknown-kid token and drops mid-fetch right after the
    // HTTP request hits the provider.
    let attacker = {
        let interceptor = Arc::clone(&interceptor);
        tokio::spawn(async move {
            let _ = interceptor.before(&ctx_unknown_kid()).await;
        })
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    while p.fetches.load(Ordering::SeqCst) < 2 {
        assert!(
            Instant::now() < deadline,
            "attacker request never triggered JWKS refetch"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(15)).await;
    attacker.abort();
    let _ = attacker.await;

    // Immediately (well inside the 600ms refetch interval), a legitimate
    // caller arrives with the rotated key `rk1` and must succeed.
    interceptor
        .before(&ctx_valid())
        .await
        .expect("dropped caller 1 must not poison cooldown or block rotated key fetch");
    assert_eq!(p.fetches.load(Ordering::SeqCst), 2);
}

/// Dropping the leading caller while a coalesced waiter is waiting on the
/// same in-flight JWKS refetch must not abort the detached fetch for the waiter.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dropping_leader_mid_refetch_does_not_abort_coalesced_waiter() {
    let p = provider(SERVE_OLD_KID).await;
    let interceptor = Arc::new(
        JwtAuthInterceptor::from_jwks_url(validator(), &p.url)
            .with_jwks_refetch_interval(Duration::from_millis(600))
            .with_jwks_fetch_budget(Duration::from_secs(5)),
    );
    let warmup = interceptor
        .before(&ctx_valid())
        .await
        .expect_err("old key does not cover rk1");
    assert!(warmup.auth_rejection().is_some(), "{warmup:?}");
    assert_eq!(p.fetches.load(Ordering::SeqCst), 1);

    tokio::time::sleep(Duration::from_millis(650)).await;
    p.mode.store(SERVE_SLOW_ROTATED, Ordering::SeqCst);

    let leader = {
        let interceptor = Arc::clone(&interceptor);
        tokio::spawn(async move {
            let _ = interceptor.before(&ctx_unknown_kid()).await;
        })
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    while p.fetches.load(Ordering::SeqCst) < 2 {
        assert!(Instant::now() < deadline, "leader never triggered refetch");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let waiter = {
        let interceptor = Arc::clone(&interceptor);
        tokio::spawn(async move { interceptor.before(&ctx_valid()).await })
    };
    tokio::time::sleep(Duration::from_millis(25)).await;
    leader.abort();
    let _ = leader.await;

    waiter
        .await
        .unwrap()
        .expect("coalesced waiter must still receive rotated keys after leader drops");
    assert_eq!(p.fetches.load(Ordering::SeqCst), 2);
}
