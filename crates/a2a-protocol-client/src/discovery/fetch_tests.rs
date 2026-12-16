// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Unit tests for well-known card fetches, body-size ceilings, headers, and budgets.

use std::collections::HashMap;

use super::tests::{fetch_with_no_options, unstated_freshness, valid};
use super::*;
use crate::error::ClientError;

/// `resolve_agent_card` fetches the card from the well-known path under
/// the base URL and returns it. The server here answers only that path —
/// every other one is a 404 — so both the path and the parsed card are
/// checked. Until 2026-09-23 this function's only tests expected errors.
#[tokio::test]
async fn resolve_agent_card_fetches_the_well_known_card() {
    use a2a_protocol_types::{AgentCard, AgentInterface};

    let card = valid(AgentCard::new(
        "well-known-test",
        "1.0.0",
        AgentInterface::jsonrpc("http://localhost:9090"),
    ));
    let card_json = serde_json::to_string(&card).unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let io = hyper_util::rt::TokioIo::new(stream);
            let body = card_json.clone();
            tokio::spawn(async move {
                let service = hyper::service::service_fn(
                    move |req: hyper::Request<hyper::body::Incoming>| {
                        let (status, body) = if req.uri().path() == "/.well-known/agent-card.json" {
                            (200, body.clone())
                        } else {
                            (404, String::new())
                        };
                        async move {
                            Ok::<_, hyper::Error>(
                                hyper::Response::builder()
                                    .status(status)
                                    .body(http_body_util::Full::new(hyper::body::Bytes::from(body)))
                                    .unwrap(),
                            )
                        }
                    },
                );
                let _ = hyper_util::server::conn::auto::Builder::new(
                    hyper_util::rt::TokioExecutor::new(),
                )
                .serve_connection(io, service)
                .await;
            });
        }
    });

    let fetched = resolve_agent_card(&format!("http://127.0.0.1:{}", addr.port()))
        .await
        .expect("the well-known card");
    assert_eq!(
        (fetched.name.as_str(), fetched.version.as_str()),
        ("well-known-test", "1.0.0")
    );
    assert_eq!(
        fetched.supported_interfaces[0].url,
        card.supported_interfaces[0].url
    );
}

/// Test card body size limit via Content-Length (covers lines 264-266).
#[tokio::test]
async fn fetch_card_rejects_oversized_content_length() {
    use tokio::io::AsyncWriteExt;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    // Use raw TCP to send a response with a large Content-Length header.
    // This bypasses hyper's server-side content-length normalization.
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                // Read the request (we don't care about the contents).
                let mut buf = [0u8; 4096];
                let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await;
                // Send a raw HTTP response with large Content-Length.
                let response = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 10000000\r\n\r\nsmall";
                let _ = stream.write_all(response.as_bytes()).await;
                // Close connection immediately - the body is much smaller than declared.
                drop(stream);
            });
        }
    });

    let url = format!("http://127.0.0.1:{}/agent.json", addr.port());
    let result = fetch_with_no_options(&url, None).await;
    match result {
        Err(ClientError::Transport(msg)) => {
            assert!(
                msg.contains("too large"),
                "should mention size limit: {msg}"
            );
        }
        other => panic!("expected Transport error about size, got {other:?}"),
    }
}

/// Kills mutants on line 262 (`* → +`) and line 265 (`> → >=`).
///
/// Sends Content-Length exactly at the 2 MiB limit (2,097,152).
/// With correct code (`>`), this passes the size check.
/// With `>=` mutant, it would be rejected.
/// With `* → +` mutant (limit shrinks), it would also be rejected.
#[tokio::test]
async fn fetch_card_accepts_content_length_at_exact_limit() {
    use tokio::io::AsyncWriteExt;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let max_size: u64 = 2 * 1024 * 1024; // 2,097,152

    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await;
                // Send response with Content-Length exactly at limit but invalid JSON body.
                // The Content-Length check happens BEFORE body parsing, so we only need
                // the size check to pass — the JSON parse error is a different failure mode.
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {max_size}\r\n\r\nsmall"
                );
                let _ = stream.write_all(response.as_bytes()).await;
                drop(stream);
            });
        }
    });

    let url = format!("http://127.0.0.1:{}/agent.json", addr.port());
    let result = fetch_with_no_options(&url, None).await;

    // Should NOT get a "too large" error. Any other error (HTTP, parse) is fine.
    match &result {
        Err(ClientError::Transport(msg)) if msg.contains("too large") => {
            panic!("Content-Length at exact limit should not be rejected: {msg}");
        }
        _ => {} // Any other result is acceptable (e.g., body read failure, parse error)
    }
}

/// Kills mutants on line 281 (`> → ==` and `> → >=`).
///
/// Sends a response WITHOUT Content-Length but with a body exceeding
/// the 2 MiB limit. Uses HTTP/1.0 so the body ends at connection close.
#[tokio::test]
async fn fetch_card_rejects_oversized_body_without_content_length() {
    use tokio::io::AsyncWriteExt;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let max_size = 2 * 1024 * 1024_usize; // 2,097,152

    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let body_size = max_size + 1;
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await;
                // HTTP/1.0 response without Content-Length — body ends at close.
                let header = "HTTP/1.0 200 OK\r\ncontent-type: application/json\r\n\r\n";
                let _ = stream.write_all(header.as_bytes()).await;
                // Write body in chunks to avoid huge single allocation
                let chunk = vec![b'x'; 64 * 1024];
                let mut remaining = body_size;
                while remaining > 0 {
                    let n = remaining.min(chunk.len());
                    if stream.write_all(&chunk[..n]).await.is_err() {
                        break;
                    }
                    remaining -= n;
                }
                drop(stream);
            });
        }
    });

    let url = format!("http://127.0.0.1:{}/agent.json", addr.port());
    let result = fetch_with_no_options(&url, None).await;

    match result {
        Err(ClientError::Transport(msg)) => {
            assert!(
                msg.contains("too large"),
                "should mention size limit: {msg}"
            );
        }
        other => panic!("expected Transport error about size for body > limit, got {other:?}"),
    }
}

/// Test `fetch_card_with_metadata` with cached data including `last_modified`.
#[tokio::test]
async fn fetch_card_with_metadata_304_with_last_modified() {
    use a2a_protocol_types::{AgentCapabilities, AgentCard};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let io = hyper_util::rt::TokioIo::new(stream);
            tokio::spawn(async move {
                let service = hyper::service::service_fn(|_req| async {
                    Ok::<_, hyper::Error>(
                        hyper::Response::builder()
                            .status(304)
                            .body(http_body_util::Full::new(hyper::body::Bytes::new()))
                            .unwrap(),
                    )
                });
                let _ = hyper_util::server::conn::auto::Builder::new(
                    hyper_util::rt::TokioExecutor::new(),
                )
                .serve_connection(io, service)
                .await;
            });
        }
    });

    let cached = CachedCard {
        card: {
            let mut built = AgentCard::new(
                "lm-cached",
                "1.0",
                a2a_protocol_types::AgentInterface::jsonrpc(String::new()),
            );
            built.url = None;
            built.description = "Last-modified cached".into();
            built.supported_interfaces = vec![];
            built.provider = None;
            built.icon_url = None;
            built.documentation_url = None;
            built.capabilities = AgentCapabilities::none();
            built.security_schemes = None;
            built.security_requirements = None;
            built.default_input_modes = vec![];
            built.default_output_modes = vec![];
            built.skills = vec![];
            built.signatures = None;
            built
        },
        etag: None,
        last_modified: Some("Mon, 01 Jan 2026 00:00:00 GMT".into()),
        freshness: unstated_freshness(),
        jitter: 0.0,
    };

    let url = format!("http://127.0.0.1:{}/agent.json", addr.port());
    let (card, _, last_modified, _) = fetch_with_no_options(&url, Some(&cached)).await.unwrap();
    assert_eq!(card.name, "lm-cached");
    assert_eq!(last_modified, Some("Mon, 01 Jan 2026 00:00:00 GMT".into()));
}

// ── exceeds_card_body_size boundary tests ─────────────────────────────

#[test]
fn exceeds_card_body_size_over_limit() {
    assert!(exceeds_card_body_size(
        MAX_CARD_BODY_SIZE + 1,
        MAX_CARD_BODY_SIZE
    ));
}

/// Boundary case: a body exactly equal to the limit MUST be allowed
/// (not "exceeding"). This catches the `>` → `>=` mutation.
#[test]
fn exceeds_card_body_size_exactly_at_limit_is_ok() {
    assert!(!exceeds_card_body_size(
        MAX_CARD_BODY_SIZE,
        MAX_CARD_BODY_SIZE
    ));
}

#[test]
fn exceeds_card_body_size_under_limit() {
    assert!(!exceeds_card_body_size(0, MAX_CARD_BODY_SIZE));
    assert!(!exceeds_card_body_size(1024, MAX_CARD_BODY_SIZE));
    assert!(!exceeds_card_body_size(
        MAX_CARD_BODY_SIZE - 1,
        MAX_CARD_BODY_SIZE
    ));
}

#[test]
fn exceeds_card_body_size_custom_limit() {
    assert!(exceeds_card_body_size(11, 10));
    assert!(!exceeds_card_body_size(10, 10));
    assert!(!exceeds_card_body_size(9, 10));
}

/// Serves `card_json` at every path, but only to a request carrying
/// `name: value`; anything else is `401`.
async fn spawn_gated_card_server(
    card_json: String,
    name: &'static str,
    value: &'static str,
) -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let io = hyper_util::rt::TokioIo::new(stream);
            let body = card_json.clone();
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |req: hyper::Request<_>| {
                    let body = body.clone();
                    async move {
                        let admitted = req
                            .headers()
                            .get(name)
                            .and_then(|v| v.to_str().ok())
                            .is_some_and(|v| v == value);
                        let (status, body) = if admitted {
                            (200, body)
                        } else {
                            (401, "{\"error\":\"unauthorized\"}".to_owned())
                        };
                        Ok::<_, hyper::Error>(
                            hyper::Response::builder()
                                .status(status)
                                .body(http_body_util::Full::new(hyper::body::Bytes::from(body)))
                                .unwrap(),
                        )
                    }
                });
                let _ = hyper_util::server::conn::auto::Builder::new(
                    hyper_util::rt::TokioExecutor::new(),
                )
                .serve_connection(io, service)
                .await;
            });
        }
    });
    addr
}

/// A card behind an auth header: the plain resolver is refused, and the
/// `_with_options` variant carries the header and gets the card. Both
/// halves matter — the first proves the server really gates, so the
/// second is not passing against an open door.
#[tokio::test]
async fn a_card_behind_a_required_header_needs_the_options_variant() {
    use a2a_protocol_types::{AgentCard, AgentInterface};

    let card = valid(AgentCard::new(
        "gated",
        "1.0",
        AgentInterface::jsonrpc("http://localhost:9090"),
    ));
    let addr = spawn_gated_card_server(
        serde_json::to_string(&card).unwrap(),
        "authorization",
        "Bearer s3cret",
    )
    .await;
    let base = format!("http://127.0.0.1:{}", addr.port());

    let refused = resolve_agent_card(&base).await;
    assert!(
        matches!(
            refused,
            Err(ClientError::UnexpectedStatus { status: 401, .. })
        ),
        "no header, so the server must refuse: {refused:?}"
    );

    let options = CardFetchOptions::default().with_header("authorization", "Bearer s3cret");
    let fetched = resolve_agent_card_with_options(&base, &options)
        .await
        .expect("the header admits the fetch");
    assert_eq!(fetched.name, "gated");

    // The absolute-URL variant carries them too.
    let url = format!("{base}{AGENT_CARD_PATH}");
    let fetched = fetch_card_from_url_with_options(&url, &options)
        .await
        .expect("same header, same door");
    assert_eq!(fetched.name, "gated");
}

/// The fetch says which protocol version it speaks (§3.6.1), and a
/// caller's own `A2A-Version` is sent in its place, not beside it: the
/// server reads the first value, so a second one would not be seen.
#[tokio::test]
async fn the_card_fetch_sends_its_a2a_version_unless_the_caller_does() {
    use a2a_protocol_types::{AgentCard, AgentInterface};

    let card = serde_json::to_string(&valid(AgentCard::new(
        "versioned",
        "1.0",
        AgentInterface::jsonrpc("http://localhost:9090"),
    )))
    .unwrap();

    let addr = spawn_gated_card_server(card.clone(), "a2a-version", "1.0").await;
    let fetched = resolve_agent_card(&format!("http://127.0.0.1:{}", addr.port()))
        .await
        .expect("the fetch names 1.0");
    assert_eq!(fetched.name, "versioned");

    let addr = spawn_gated_card_server(card, "a2a-version", "1.1").await;
    let options = CardFetchOptions::default().with_header("a2a-version", "1.1");
    let fetched =
        resolve_agent_card_with_options(&format!("http://127.0.0.1:{}", addr.port()), &options)
            .await
            .expect("the caller's value, alone");
    assert_eq!(fetched.name, "versioned");
}

/// The configured budget is the whole budget. Headers arrive at two
/// thirds of it and the body never does, so a second budget on the body
/// read — the shape `CARD_FETCH_BUDGET`'s note records — would show as
/// an elapsed time past one and a half budgets. It must also be *this*
/// budget: at the 30-second default the test could not finish.
#[tokio::test]
async fn the_card_fetch_budget_is_the_configured_one() {
    let budget = Duration::from_millis(600);
    let addr =
        crate::transport::test_support::spawn_stalling_server("HTTP/1.1 200 OK", budget * 2 / 3)
            .await;
    let url = format!("http://127.0.0.1:{}/agent.json", addr.port());
    let options = CardFetchOptions::default().with_timeout(budget);

    let started = std::time::Instant::now();
    let result = fetch_card_from_url_with_options(&url, &options).await;
    let elapsed = started.elapsed();

    assert!(
        matches!(&result, Err(ClientError::Transport(msg)) if msg.contains("timed out")),
        "{result:?}"
    );
    assert!(
        elapsed >= budget && elapsed < budget * 3 / 2,
        "one budget, not two: took {elapsed:?} against {budget:?}"
    );
}

/// `with_headers` replaces the whole map and `with_header` adds one entry;
/// both against a non-empty starting point so a body of
/// `Default::default()` cannot pass.
#[test]
fn card_fetch_options_setters_set_their_fields() {
    let mut map = HashMap::new();
    map.insert("authorization".to_owned(), "Bearer t".to_owned());
    let opts = CardFetchOptions::default()
        .with_header("x-first", "1")
        .with_headers(map)
        .with_header("x-second", "2")
        .with_timeout(Duration::from_millis(250));
    assert_eq!(
        opts.headers().len(),
        2,
        "with_headers replaces, with_header adds"
    );
    assert_eq!(
        opts.headers().get("authorization").map(String::as_str),
        Some("Bearer t")
    );
    assert_eq!(
        opts.headers().get("x-second").map(String::as_str),
        Some("2")
    );
    assert_eq!(opts.timeout(), Duration::from_millis(250));
}
