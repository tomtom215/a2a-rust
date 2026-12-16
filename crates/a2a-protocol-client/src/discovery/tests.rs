// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Core unit tests for URL assembly, conditional fetches, and [`CachingCardResolver`].

use std::time::SystemTime;

use tokio::time::Instant;

use super::*;

/// What every card served here needs to pass the client's check of a
/// received card (`AgentCard::validate`): a description and a skill.
pub(super) fn valid(card: a2a_protocol_types::AgentCard) -> a2a_protocol_types::AgentCard {
    let card = if card.description.is_empty() {
        card.with_description("A test agent")
    } else {
        card
    };
    card.with_skill(echo_skill())
}

fn echo_skill() -> a2a_protocol_types::AgentSkill {
    a2a_protocol_types::AgentSkill::new("echo", "Echo", "Echoes input").with_tags(["echo"])
}

/// No headers, the default budget: what the plain functions send.
pub(super) fn no_options() -> CardFetchOptions {
    CardFetchOptions::default()
}

/// One fetch with [`no_options`], on a client of its own.
pub(super) async fn fetch_with_no_options(
    url: &str,
    cached: Option<&CachedCard>,
) -> ClientResult<Fetched> {
    let options = no_options();
    fetch_card_with_metadata(&http_client(&options), url, cached, &options).await
}

/// The freshness of a response with no caching headers: none.
pub(super) fn unstated_freshness() -> Freshness {
    let now = Instant::now();
    Freshness::of(&hyper::HeaderMap::new(), now, now, SystemTime::now())
}

#[test]
fn build_card_url_standard() {
    let url = build_card_url("http://localhost:8080", AGENT_CARD_PATH).unwrap();
    assert_eq!(url, "http://localhost:8080/.well-known/agent-card.json");
}

#[test]
fn build_card_url_trailing_slash() {
    let url = build_card_url("http://localhost:8080/", AGENT_CARD_PATH).unwrap();
    assert_eq!(url, "http://localhost:8080/.well-known/agent-card.json");
}

#[test]
fn build_card_url_custom_path() {
    let url = build_card_url("http://localhost:8080", "/api/card.json").unwrap();
    assert_eq!(url, "http://localhost:8080/api/card.json");
}

#[test]
fn build_card_url_rejects_empty() {
    assert!(build_card_url("", AGENT_CARD_PATH).is_err());
}

#[test]
fn build_card_url_rejects_non_http() {
    assert!(build_card_url("ftp://example.com", AGENT_CARD_PATH).is_err());
}

#[test]
fn caching_resolver_new() {
    let resolver = CachingCardResolver::new("http://localhost:8080").unwrap();
    assert_eq!(
        resolver.url,
        "http://localhost:8080/.well-known/agent-card.json"
    );
}

#[test]
fn caching_resolver_new_rejects_invalid_url() {
    assert!(CachingCardResolver::new("").is_err());
    assert!(CachingCardResolver::new("ftp://example.com").is_err());
}

#[test]
fn caching_resolver_with_path() {
    let resolver =
        CachingCardResolver::with_path("http://localhost:8080", "/custom/card.json").unwrap();
    assert_eq!(resolver.url, "http://localhost:8080/custom/card.json");
}

#[tokio::test]
async fn caching_resolver_invalidate_empty() {
    let resolver = CachingCardResolver::new("http://localhost:8080").unwrap();
    // Cache should start empty.
    assert!(resolver.cache.read().await.is_none());
    resolver.invalidate().await;
    assert!(resolver.cache.read().await.is_none());
}

#[tokio::test]
async fn caching_resolver_invalidate_clears_populated_cache() {
    use a2a_protocol_types::{AgentCapabilities, AgentCard};

    let resolver = CachingCardResolver::new("http://localhost:8080").unwrap();

    // Manually populate the cache.
    {
        let mut guard = resolver.cache.write().await;
        *guard = Some(CachedCard {
            card: {
                let mut built = AgentCard::new(
                    "cached",
                    "1.0",
                    a2a_protocol_types::AgentInterface::jsonrpc(String::new()),
                );
                built.url = None;
                built.description = "Cached agent".into();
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
            etag: Some("test-etag".into()),
            last_modified: None,
            freshness: unstated_freshness(),
            jitter: 0.0,
        });
    }

    // Cache should be populated with the correct card.
    {
        let cached = resolver.cache.read().await;
        let entry = cached.as_ref().expect("cache should be populated");
        assert_eq!(entry.card.name, "cached");
        assert_eq!(entry.etag, Some("test-etag".into()));
        drop(cached);
    }

    // After invalidation, cache should be empty.
    resolver.invalidate().await;
    assert!(
        resolver.cache.read().await.is_none(),
        "invalidate must clear a populated cache"
    );
}

/// Test `fetch_card_with_metadata` handles 304 Not Modified correctly
/// and non-success status codes.
#[tokio::test]
async fn fetch_card_with_metadata_non_success_status() {
    // Start a local HTTP server that returns 404.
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
                            .status(404)
                            .body(http_body_util::Full::new(hyper::body::Bytes::from(
                                "Not Found",
                            )))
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

    let url = format!("http://127.0.0.1:{}/agent.json", addr.port());
    let result = fetch_with_no_options(&url, None).await;
    assert!(result.is_err());
    match result.unwrap_err() {
        ClientError::UnexpectedStatus { status, body, .. } => {
            assert_eq!(status, 404);
            assert!(body.contains("Not Found"));
        }
        other => panic!("expected UnexpectedStatus, got {other:?}"),
    }
}

/// Test `fetch_card_with_metadata` returns cached card on 304 Not Modified.
#[tokio::test]
async fn fetch_card_with_metadata_304_returns_cached() {
    use a2a_protocol_types::{AgentCapabilities, AgentCard};

    // Start a server that returns 304 Not Modified.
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
                "cached-agent",
                "2.0",
                a2a_protocol_types::AgentInterface::jsonrpc(String::new()),
            );
            built.url = None;
            built.description = "Cached".into();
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
        etag: Some("\"abc123\"".into()),
        last_modified: None,
        freshness: unstated_freshness(),
        jitter: 0.0,
    };

    let url = format!("http://127.0.0.1:{}/agent.json", addr.port());
    let (card, etag, ..) = fetch_with_no_options(&url, Some(&cached)).await.unwrap();
    assert_eq!(card.name, "cached-agent");
    assert_eq!(etag, Some("\"abc123\"".into()));
}

/// Test `fetch_card_with_metadata` succeeds on 200 and parses the card.
#[tokio::test]
async fn fetch_card_with_metadata_200_parses_card() {
    use a2a_protocol_types::{AgentCard, AgentInterface};

    let card = valid(AgentCard::new(
        "test-agent",
        "1.0",
        AgentInterface::jsonrpc("http://localhost:9090"),
    ))
    .with_description("A test");
    let card_json = serde_json::to_string(&card).unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let io = hyper_util::rt::TokioIo::new(stream);
            let body = card_json.clone();
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |_req| {
                    let body = body.clone();
                    async move {
                        Ok::<_, hyper::Error>(
                            hyper::Response::builder()
                                .status(200)
                                .header("etag", "\"xyz\"")
                                .header("last-modified", "Mon, 01 Jan 2026 00:00:00 GMT")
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

    let url = format!("http://127.0.0.1:{}/agent.json", addr.port());
    let (parsed_card, etag, last_modified, _) = fetch_with_no_options(&url, None).await.unwrap();
    assert_eq!(parsed_card.name, "test-agent");
    assert_eq!(etag, Some("\"xyz\"".into()));
    assert_eq!(last_modified, Some("Mon, 01 Jan 2026 00:00:00 GMT".into()));
}

/// Test `CachingCardResolver::resolve` fetches, caches, and returns the card.
#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn caching_resolver_resolve_fetches_and_caches() {
    use a2a_protocol_types::{AgentCapabilities, AgentCard, AgentInterface};

    let card = AgentCard::new(
        "resolver-test",
        "1.0",
        AgentInterface::new("http://localhost:9090", "JSONRPC").with_protocol_version("1.0.0"),
    )
    .with_description("Resolver test agent")
    .with_input_modes(vec!["text/plain"])
    .with_output_modes(vec!["text/plain"])
    .with_skill(echo_skill())
    .with_capabilities(AgentCapabilities::none());
    let card_json = serde_json::to_string(&card).unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let io = hyper_util::rt::TokioIo::new(stream);
            let body = card_json.clone();
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |_req| {
                    let body = body.clone();
                    async move {
                        Ok::<_, hyper::Error>(
                            hyper::Response::builder()
                                .status(200)
                                .header("etag", "\"res-etag\"")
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

    let base_url = format!("http://127.0.0.1:{}", addr.port());
    let resolver = CachingCardResolver::with_path(&base_url, "/agent.json").unwrap();
    assert!(
        resolver.cache.read().await.is_none(),
        "cache should start empty"
    );

    let fetched = resolver.resolve().await.unwrap();
    assert_eq!(fetched.name, "resolver-test");

    // Cache should now be populated.
    let cached = resolver.cache.read().await;
    let entry = cached
        .as_ref()
        .expect("cache should be populated after resolve");
    assert_eq!(entry.card.name, "resolver-test");
    assert_eq!(entry.etag, Some("\"res-etag\"".into()));
    drop(cached);
}

/// §13.3: an installed extended card stands in for the public one, with
/// no fetch, until it is cleared or the cache is invalidated. The URL is
/// a closed port, so any fetch fails and the test sees whether one ran.
#[tokio::test]
async fn an_installed_extended_card_is_served_until_cleared() {
    use a2a_protocol_types::{AgentCapabilities, AgentCard};

    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap()
    };
    let resolver = CachingCardResolver::new(&format!("http://{closed}")).unwrap();
    let extended = {
        let mut built = AgentCard::new(
            "extended",
            "1.0",
            a2a_protocol_types::AgentInterface::jsonrpc(String::new()),
        );
        built.url = None;
        built.description = "for authenticated callers".into();
        built.supported_interfaces = vec![];
        built.provider = None;
        built.icon_url = None;
        built.documentation_url = None;
        built.capabilities = AgentCapabilities::none();
        built.security_schemes = None;
        built.security_requirements = None;
        built.default_input_modes = vec!["text/plain".into()];
        built.default_output_modes = vec!["text/plain".into()];
        built.skills = vec![echo_skill()];
        built.signatures = None;
        built
    };

    resolver.install_extended_card(extended.clone()).await;
    assert_eq!(resolver.resolve().await.unwrap().name, "extended");

    resolver.clear_extended_card().await;
    assert!(resolver.resolve().await.is_err(), "cleared: fetches again");

    resolver.install_extended_card(extended).await;
    resolver.invalidate().await;
    assert!(
        resolver.resolve().await.is_err(),
        "invalidated: fetches again"
    );
}

/// Test `CachingCardResolver::resolve` returns error when server is unreachable.
#[tokio::test]
async fn caching_resolver_resolve_returns_error_on_failure() {
    // Use an invalid URL that won't connect.
    let resolver = CachingCardResolver::with_path("http://127.0.0.1:1", "/agent.json").unwrap();
    let result = resolver.resolve().await;
    assert!(
        result.is_err(),
        "resolve should fail with unreachable server"
    );
}

/// Test `build_card_url` with a path that doesn't start with '/'.
#[test]
fn build_card_url_path_without_leading_slash() {
    let url = build_card_url("http://localhost:8080", "custom/card.json").unwrap();
    assert_eq!(url, "http://localhost:8080/custom/card.json");
}

/// Test `fetch_card_from_url` with a running server.
#[tokio::test]
async fn fetch_card_from_url_success() {
    use a2a_protocol_types::{AgentCapabilities, AgentCard, AgentInterface};

    let card = AgentCard::new(
        "url-fetch-test",
        "1.0",
        AgentInterface::new("http://localhost:9090", "JSONRPC").with_protocol_version("1.0.0"),
    )
    .with_description("URL fetch test")
    .with_input_modes(vec!["text/plain"])
    .with_output_modes(vec!["text/plain"])
    .with_skill(echo_skill())
    .with_capabilities(AgentCapabilities::none());
    let card_json = serde_json::to_string(&card).unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let io = hyper_util::rt::TokioIo::new(stream);
            let body = card_json.clone();
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |_req| {
                    let body = body.clone();
                    async move {
                        Ok::<_, hyper::Error>(
                            hyper::Response::builder()
                                .status(200)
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

    let url = format!("http://127.0.0.1:{}/agent.json", addr.port());
    let fetched = fetch_card_from_url(&url).await.unwrap();
    assert_eq!(fetched.name, "url-fetch-test");
}

/// Test `resolve_agent_card_with_path` with a running server.
#[tokio::test]
async fn resolve_agent_card_with_path_success() {
    use a2a_protocol_types::{AgentCapabilities, AgentCard, AgentInterface};

    let card = AgentCard::new(
        "path-resolve-test",
        "2.0",
        AgentInterface::new("http://localhost:9090", "JSONRPC").with_protocol_version("1.0.0"),
    )
    .with_description("Path resolve test")
    .with_input_modes(vec!["text/plain"])
    .with_output_modes(vec!["text/plain"])
    .with_skill(echo_skill())
    .with_capabilities(AgentCapabilities::none());
    let card_json = serde_json::to_string(&card).unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let io = hyper_util::rt::TokioIo::new(stream);
            let body = card_json.clone();
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |_req| {
                    let body = body.clone();
                    async move {
                        Ok::<_, hyper::Error>(
                            hyper::Response::builder()
                                .status(200)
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

    let base_url = format!("http://127.0.0.1:{}", addr.port());
    let fetched = resolve_agent_card_with_path(&base_url, "/custom.json")
        .await
        .unwrap();
    assert_eq!(fetched.name, "path-resolve-test");
}
