// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Comprehensive tests for `AgentCatalog`, `InMemoryAgentCatalog`,
//! `JkuOriginPolicy`, `OriginPinnedJkuResolver`, and `VerifiedAgentCatalog`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use a2a_protocol_client::catalog::{
    AgentCatalog, AgentCatalogEntry, AgentQuery, InMemoryAgentCatalog, JkuOriginPolicy, OriginKey,
    extract_card_jkus,
};
use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
use a2a_protocol_types::extensions::AgentExtension;

fn sample_card(
    name: &str,
    url: &str,
    skills: Vec<AgentSkill>,
    streaming: bool,
    push: bool,
    ext_uri: Option<&str>,
) -> AgentCard {
    let mut caps = AgentCapabilities::default()
        .with_streaming(streaming)
        .with_push_notifications(push);
    if let Some(uri) = ext_uri {
        caps = caps.with_extensions(vec![AgentExtension::new(uri)]);
    }
    let mut card = AgentCard::new(name, "1.0.0", AgentInterface::new(url, "JSONRPC"))
        .with_description(format!("{name} description"))
        .with_capabilities(caps);
    card.skills = skills;
    card
}

#[tokio::test]
async fn in_memory_catalog_crud_filtering_and_pagination() {
    let catalog = InMemoryAgentCatalog::new();

    let billing_skill = AgentSkill::new("billing", "Billing", "Invoices and refunds")
        .with_tags(["finance", "payments"])
        .with_input_modes(["application/json"])
        .with_output_modes(["application/pdf"]);
    let search_skill = AgentSkill::new("search", "Search", "Full-text search")
        .with_tags(["retrieval"])
        .with_input_modes(["text/markdown"])
        .with_output_modes(["text/plain"]);

    let c1 = sample_card(
        "Billing Agent",
        "https://billing.example/a2a",
        vec![billing_skill],
        true,
        true,
        Some("https://a2a.example/ext/audit"),
    );
    let c2 = sample_card(
        "Search Agent",
        "https://search.example/a2a",
        vec![search_skill],
        true,
        false,
        None,
    );
    let c3 = sample_card(
        "Batch Agent",
        "https://batch.example/a2a",
        vec![AgentSkill::new("etl", "ETL", "Nightly transforms").with_tags(["data"])],
        false,
        false,
        None,
    );

    catalog
        .register_agent(
            AgentCatalogEntry::new("billing", c1).with_source_origin("https://billing.example"),
        )
        .await
        .unwrap();
    catalog
        .register_agent(AgentCatalogEntry::new("search", c2))
        .await
        .unwrap();
    catalog
        .register_agent(AgentCatalogEntry::new("batch", c3))
        .await
        .unwrap();

    // Direct lookup & effective_origin fallback.
    let got = catalog
        .get_agent("billing")
        .await
        .unwrap()
        .expect("present");
    assert_eq!(got.effective_origin(), Some("https://billing.example"));
    let got_search = catalog.get_agent("search").await.unwrap().expect("present");
    assert_eq!(
        got_search.effective_origin(),
        Some("https://search.example/a2a")
    );
    assert!(catalog.get_agent("missing").await.unwrap().is_none());

    // Exact skill filter.
    let by_skill = catalog
        .search_agents(&AgentQuery::new().with_skill_id("billing"))
        .await
        .unwrap();
    assert_eq!(by_skill.entries.len(), 1);
    assert_eq!(by_skill.entries[0].id, "billing");

    // Case-insensitive tag filter.
    let by_tag = catalog
        .search_agents(&AgentQuery::new().with_tag("PAYMENTS"))
        .await
        .unwrap();
    assert_eq!(by_tag.entries.len(), 1);
    assert_eq!(by_tag.entries[0].id, "billing");

    // Input/output MIME mode filters.
    let by_in = catalog
        .search_agents(&AgentQuery::new().with_input_mode("application/json"))
        .await
        .unwrap();
    assert_eq!(by_in.entries.len(), 1);
    assert_eq!(by_in.entries[0].id, "billing");

    let by_out = catalog
        .search_agents(&AgentQuery::new().with_output_mode("application/pdf"))
        .await
        .unwrap();
    assert_eq!(by_out.entries.len(), 1);
    assert_eq!(by_out.entries[0].id, "billing");

    // Capabilities & extension filters.
    let streaming_only = catalog
        .search_agents(&AgentQuery::new().requiring_streaming())
        .await
        .unwrap();
    assert_eq!(streaming_only.entries.len(), 2);

    let push_only = catalog
        .search_agents(&AgentQuery::new().requiring_push_notifications())
        .await
        .unwrap();
    assert_eq!(push_only.entries.len(), 1);
    assert_eq!(push_only.entries[0].id, "billing");

    let by_ext = catalog
        .search_agents(&AgentQuery::new().with_extension_uri("https://a2a.example/ext/audit"))
        .await
        .unwrap();
    assert_eq!(by_ext.entries.len(), 1);
    assert_eq!(by_ext.entries[0].id, "billing");

    // Free-text query across name/description/skills.
    let by_text = catalog
        .search_agents(&AgentQuery::new().with_query("nightly"))
        .await
        .unwrap();
    assert_eq!(by_text.entries.len(), 1);
    assert_eq!(by_text.entries[0].id, "batch");

    // Deterministic sorted pagination (`batch`, `billing`, `search`).
    let page1 = catalog
        .search_agents(&AgentQuery::new().with_page_size(2))
        .await
        .unwrap();
    assert_eq!(
        page1
            .entries
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        vec!["batch", "billing"]
    );
    let token = page1.next_page_token.expect("second page token");
    let page2 = catalog
        .search_agents(&AgentQuery::new().with_page_size(2).with_page_token(token))
        .await
        .unwrap();
    assert_eq!(
        page2
            .entries
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        vec!["search"]
    );
    assert!(page2.next_page_token.is_none());

    // Invalid pagination token fails closed.
    let bad = catalog
        .search_agents(&AgentQuery::new().with_page_token("not-a-number"))
        .await;
    assert!(bad.is_err(), "corrupted page token must fail closed");

    // Removal.
    assert!(catalog.unregister_agent("batch").await.unwrap());
    assert!(!catalog.unregister_agent("batch").await.unwrap());
    assert!(catalog.get_agent("batch").await.unwrap().is_none());
}

#[test]
fn jku_origin_policy_rejects_adversarial_origins_traversal_downgrade_and_ssrf() {
    let policy = JkuOriginPolicy::same_origin().with_required_path_prefix("/.well-known/");
    let card_origin = Some("https://agent.example.com/a2a");

    // Valid same-origin HTTPS under required prefix.
    assert!(
        policy
            .validate(
                "https://agent.example.com/.well-known/jwks.json",
                card_origin
            )
            .is_ok()
    );
    // Explicit default port :443 canonicalizes to 443.
    assert!(
        policy
            .validate(
                "https://AGENT.EXAMPLE.COM:443/.well-known/jwks.json",
                card_origin
            )
            .is_ok()
    );

    // Every adversarial bypass MUST fail closed.
    let attacks = [
        (
            "cross-origin",
            "https://evil.example.com/.well-known/jwks.json",
            card_origin,
        ),
        (
            "subdomain-suffix",
            "https://agent.example.com.evil.com/.well-known/jwks.json",
            card_origin,
        ),
        (
            "subdomain-prefix",
            "https://sub.agent.example.com/.well-known/jwks.json",
            card_origin,
        ),
        (
            "scheme-downgrade",
            "http://agent.example.com/.well-known/jwks.json",
            card_origin,
        ),
        (
            "port-mismatch",
            "https://agent.example.com:8443/.well-known/jwks.json",
            card_origin,
        ),
        (
            "userinfo-spoof",
            "https://agent.example.com@evil.example.com/.well-known/jwks.json",
            card_origin,
        ),
        (
            "path-prefix-bypass",
            "https://agent.example.com/custom/jwks.json",
            card_origin,
        ),
        (
            "raw-dotdot-traversal",
            "https://agent.example.com/.well-known/../secret/jwks.json",
            card_origin,
        ),
        (
            "encoded-dotdot-traversal",
            "https://agent.example.com/.well-known/%2e%2e/secret/jwks.json",
            card_origin,
        ),
        (
            "encoded-slash",
            "https://agent.example.com/.well-known/a%2fb/jwks.json",
            card_origin,
        ),
        (
            "encoded-backslash",
            "https://agent.example.com/.well-known/a%5cb/jwks.json",
            card_origin,
        ),
        (
            "missing-card-origin",
            "https://agent.example.com/.well-known/jwks.json",
            None,
        ),
        (
            "ssrf-metadata-ip",
            "https://169.254.169.254/.well-known/jwks.json",
            Some("https://169.254.169.254"),
        ),
        (
            "ssrf-rfc1918",
            "https://10.0.0.1/.well-known/jwks.json",
            Some("https://10.0.0.1"),
        ),
        (
            "loopback-http-default-denied",
            "http://127.0.0.1:8080/.well-known/jwks.json",
            Some("http://127.0.0.1:8080"),
        ),
        ("non-http-scheme", "file:///etc/passwd", card_origin),
    ];

    for (label, jku, origin) in attacks {
        assert!(
            policy.validate(jku, origin).is_err(),
            "attack case `{label}` ({jku}) MUST be rejected"
        );
    }

    // Loopback HTTP works ONLY when explicitly enabled.
    let local_policy = JkuOriginPolicy::same_origin().with_http_loopback(true);
    assert!(
        local_policy
            .validate(
                "http://127.0.0.1:9000/.well-known/jwks.json",
                Some("http://127.0.0.1:9000/a2a")
            )
            .is_ok()
    );
    // Still rejects cross-port on loopback.
    assert!(
        local_policy
            .validate(
                "http://127.0.0.1:9001/.well-known/jwks.json",
                Some("http://127.0.0.1:9000/a2a")
            )
            .is_err()
    );

    // AllowListedOrigins accepts trusted KMS/registry origin and rejects all others.
    let allowlist = JkuOriginPolicy::allow_listed_origins(["https://keys.registry.example"])
        .unwrap()
        .with_required_path_prefix("/.well-known/");
    assert!(
        allowlist
            .validate("https://keys.registry.example/.well-known/jwks.json", None)
            .is_ok()
    );
    assert!(
        allowlist
            .validate("https://other.registry.example/.well-known/jwks.json", None)
            .is_err()
    );
    assert!(JkuOriginPolicy::allow_listed_origins::<[&str; 0], _>([]).is_err());
    assert!(OriginKey::parse("https://user:pass@agent.example").is_err());

    // Default same_origin() MUST reject loopback HTTPS targets (SSRF guard) unless
    // loopback is explicitly opted into.
    for loopback_https in [
        (
            "https://127.0.0.1:8443/.well-known/jwks.json",
            "https://127.0.0.1:8443/a2a",
        ),
        (
            "https://localhost:8443/.well-known/jwks.json",
            "https://localhost:8443/a2a",
        ),
        (
            "https://[::1]:8443/.well-known/jwks.json",
            "https://[::1]:8443/a2a",
        ),
    ] {
        assert!(
            policy
                .validate(loopback_https.0, Some(loopback_https.1))
                .is_err(),
            "default same_origin must reject loopback HTTPS target {}",
            loopback_https.0
        );
    }

    // Canonical origin normalization: trailing root dot and expanded IPv6 forms
    // must match canonical forms, while zone IDs, obfuscated IPv4, double-encoded
    // traversal, NUL, and double-slash paths must be rejected.
    assert_eq!(
        OriginKey::parse("https://agent.example.com./a2a").unwrap(),
        OriginKey::parse("https://agent.example.com/a2a").unwrap()
    );
    assert_eq!(
        OriginKey::parse("https://[2001:0db8:0000:0000:0000:0000:0000:0001]:443/a2a").unwrap(),
        OriginKey::parse("https://[2001:db8::1]/a2a").unwrap()
    );
    assert!(OriginKey::parse("https://[fe80::1%25eth0]/a2a").is_err());
    assert!(OriginKey::parse("https://0x7f000001/a2a").is_err());
    for extra_bad in [
        "https://agent.example.com/.well-known/%252e%252e/jwks.json",
        "https://agent.example.com/.well-known/jwks%00.json",
        "https://agent.example.com/.well-known//jwks.json",
    ] {
        assert!(
            policy.validate(extra_bad, card_origin).is_err(),
            "must reject {extra_bad}"
        );
    }
}

#[test]
fn extract_card_jkus_fails_closed_on_malformed_protected_header() {
    use a2a_protocol_types::extensions::AgentCardSignature;
    let mut card = sample_card(
        "BadSig",
        "https://agent.example/a2a",
        vec![],
        false,
        false,
        None,
    );
    card.signatures = Some(vec![AgentCardSignature::new("!!!not-base64!!!", "sig")]);
    assert!(extract_card_jkus(&card).is_err());
}

#[cfg(all(feature = "signing", feature = "tls-rustls"))]
mod verified_catalog_tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use a2a_protocol_client::catalog::{
        AgentCatalog, AgentCatalogEntry, AgentQuery, InMemoryAgentCatalog, JkuOriginPolicy,
        OriginPinnedJkuResolver, VerifiedAgentCatalog,
    };
    use a2a_protocol_client::discovery::CardFetchOptions;
    use a2a_protocol_types::signing::{
        Jwks, SignaturePolicy, SigningKey, sign_card_with_key_and_jku,
    };
    use bytes::Bytes;
    use http_body_util::Full;
    use hyper::service::service_fn;
    use hyper::{Request, Response, StatusCode};
    use hyper_util::rt::{TokioExecutor, TokioIo};
    use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    use super::sample_card;

    fn test_tls() -> (Arc<rustls::ServerConfig>, rustls::ClientConfig) {
        let mut ca_params = rcgen::CertificateParams::new(vec![]).unwrap();
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca_key = rcgen::KeyPair::generate().unwrap();
        let ca_cert = ca_params.self_signed(&ca_key).unwrap();
        let issuer = rcgen::Issuer::new(ca_params, ca_key);

        let srv_key = rcgen::KeyPair::generate().unwrap();
        let srv_cert = rcgen::CertificateParams::new(vec!["localhost".into()])
            .unwrap()
            .signed_by(&srv_key, &issuer)
            .unwrap();

        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let server_cfg = rustls::ServerConfig::builder_with_provider(Arc::clone(&provider))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(srv_cert.der().to_vec())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(srv_key.serialize_der())),
            )
            .unwrap();

        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(CertificateDer::from(ca_cert.der().to_vec()))
            .unwrap();
        let client_cfg = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();

        (Arc::new(server_cfg), client_cfg)
    }

    async fn serve_jwks_https(
        jwks_json: String,
        server_cfg: Arc<rustls::ServerConfig>,
    ) -> (String, Arc<AtomicUsize>) {
        let hits = Arc::new(AtomicUsize::new(0));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let acceptor = TlsAcceptor::from(server_cfg);
        let hits_clone = Arc::clone(&hits);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                let hits = Arc::clone(&hits_clone);
                let body = jwks_json.clone();
                tokio::spawn(async move {
                    let Ok(tls) = acceptor.accept(stream).await else {
                        return;
                    };
                    let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                        let hits = Arc::clone(&hits);
                        let body = body.clone();
                        async move {
                            hits.fetch_add(1, Ordering::SeqCst);
                            if req.uri().path() == "/.well-known/jwks.json" {
                                Ok::<_, std::convert::Infallible>(
                                    Response::builder()
                                        .status(StatusCode::OK)
                                        .header("content-type", "application/jwk-set+json")
                                        .body(Full::new(Bytes::from(body)))
                                        .unwrap(),
                                )
                            } else {
                                Ok(Response::builder()
                                    .status(StatusCode::NOT_FOUND)
                                    .body(Full::new(Bytes::new()))
                                    .unwrap())
                            }
                        }
                    });
                    let _ = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new())
                        .serve_connection(TokioIo::new(tls), svc)
                        .await;
                });
            }
        });
        (format!("https://localhost:{}", addr.port()), hits)
    }

    #[tokio::test]
    async fn origin_pinned_jku_resolver_verifies_classical_and_pq_caches_and_blocks_cross_origin() {
        let (server_tls, client_tls) = test_tls();
        let ed_key = SigningKey::generate_ed25519().unwrap();
        let pq_key = SigningKey::generate_ml_dsa_65().unwrap();
        let jwks = Jwks::new(vec![
            ed_key.to_public_jwk(Some("ed-1")),
            pq_key.to_public_jwk(Some("pq-1")),
        ]);
        let jwks_json = serde_json::to_string(&jwks).unwrap();
        let (good_origin, good_hits) =
            serve_jwks_https(jwks_json.clone(), Arc::clone(&server_tls)).await;
        let (evil_origin, evil_hits) = serve_jwks_https(jwks_json, server_tls).await;

        let good_jku = format!("{good_origin}/.well-known/jwks.json");
        let evil_jku = format!("{evil_origin}/.well-known/jwks.json");

        // 1. Valid classical-signed card with same-origin HTTPS jku.
        let mut good_card = sample_card(
            "Good Agent",
            &format!("{good_origin}/a2a"),
            vec![],
            true,
            false,
            None,
        );
        let sig = sign_card_with_key_and_jku(&good_card, &ed_key, "ed-1", &good_jku).unwrap();
        good_card.signatures = Some(vec![sig]);

        // 2. Valid post-quantum (ML-DSA-65) signed card with same-origin HTTPS jku.
        let mut pq_card = sample_card(
            "PQ Agent",
            &format!("{good_origin}/pq"),
            vec![],
            true,
            false,
            None,
        );
        let pq_sig = sign_card_with_key_and_jku(&pq_card, &pq_key, "pq-1", &good_jku).unwrap();
        pq_card.signatures = Some(vec![pq_sig]);

        // 3. Adversarial card pointing jku at evil_origin despite card living on good_origin.
        let mut evil_jku_card = sample_card(
            "Spoofed JKU",
            &format!("{good_origin}/spoof"),
            vec![],
            false,
            false,
            None,
        );
        let evil_sig =
            sign_card_with_key_and_jku(&evil_jku_card, &ed_key, "ed-1", &evil_jku).unwrap();
        evil_jku_card.signatures = Some(vec![evil_sig]);

        // 4. Tampered card whose signature no longer matches body.
        let mut tampered_card = good_card.clone();
        tampered_card.description = "tampered!".to_owned();

        let policy = JkuOriginPolicy::same_origin()
            .with_loopback(true)
            .with_required_path_prefix("/.well-known/");
        let fetch_opts = CardFetchOptions::default().with_tls_config(client_tls);
        let resolver = OriginPinnedJkuResolver::new(policy.clone())
            .with_fetch_options(fetch_opts.clone())
            .with_cache_ttl(Duration::from_secs(60));

        // Cross-origin jku MUST be rejected BEFORE any network call to evil_origin.
        let err = resolver
            .verify_card(&evil_jku_card, Some(&good_origin))
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("does not match pinned card origin"),
            "{err}"
        );
        assert_eq!(
            evil_hits.load(Ordering::SeqCst),
            0,
            "evil JWKS endpoint MUST NEVER be contacted when origin pinning fails"
        );

        // Concurrent verifications hit good_origin only once (single-flight + cache).
        let resolver = Arc::new(resolver);
        let mut joins = Vec::new();
        for _ in 0..8 {
            let r = Arc::clone(&resolver);
            let c = good_card.clone();
            let o = good_origin.clone();
            joins.push(tokio::spawn(
                async move { r.verify_card(&c, Some(&o)).await },
            ));
        }
        for j in joins {
            j.await.unwrap().expect("verified");
        }
        assert_eq!(
            good_hits.load(Ordering::SeqCst),
            1,
            "single-flight + cache must deduplicate concurrent JWKS fetches to 1 HTTPS call"
        );

        // Post-quantum-only policy accepts ML-DSA-65 and rejects classical Ed25519.
        let pq_resolver = OriginPinnedJkuResolver::new(policy.clone())
            .with_fetch_options(fetch_opts.clone())
            .with_signature_policy(SignaturePolicy::PostQuantumOnly);
        pq_resolver
            .verify_card(&pq_card, Some(&good_origin))
            .await
            .expect("ML-DSA-65 passes PostQuantumOnly");
        assert!(
            pq_resolver
                .verify_card(&good_card, Some(&good_origin))
                .await
                .is_err(),
            "classical Ed25519 must be rejected under PostQuantumOnly"
        );

        // VerifiedAgentCatalog fail-closed vs skip_unverified_in_search.
        let backing = InMemoryAgentCatalog::new();
        backing
            .register_agent(AgentCatalogEntry::new("good", good_card.clone()))
            .await
            .unwrap();
        backing
            .register_agent(AgentCatalogEntry::new("tampered", tampered_card))
            .await
            .unwrap();
        backing
            .register_agent(AgentCatalogEntry::new("evil-jku", evil_jku_card))
            .await
            .unwrap();

        let strict_catalog = VerifiedAgentCatalog::new(
            backing.clone(),
            OriginPinnedJkuResolver::new(policy.clone()).with_fetch_options(fetch_opts.clone()),
        );
        let good_entry = strict_catalog.get_agent("good").await.unwrap().unwrap();
        assert!(good_entry.verified);
        assert!(strict_catalog.get_agent("tampered").await.is_err());
        assert!(strict_catalog.get_agent("evil-jku").await.is_err());
        assert!(
            strict_catalog
                .search_agents(&AgentQuery::new())
                .await
                .is_err(),
            "default VerifiedAgentCatalog::search_agents fails closed on any unverified entry"
        );

        let filtering_catalog = VerifiedAgentCatalog::new(
            backing,
            OriginPinnedJkuResolver::new(policy).with_fetch_options(fetch_opts),
        )
        .skip_unverified_in_search(true);
        let page = filtering_catalog
            .search_agents(&AgentQuery::new())
            .await
            .unwrap();
        assert_eq!(page.entries.len(), 1);
        assert_eq!(page.entries[0].id, "good");
        assert!(page.entries[0].verified);
        // `get_agent` still fails closed even with skip_unverified_in_search(true).
        assert!(filtering_catalog.get_agent("tampered").await.is_err());
        assert_eq!(evil_hits.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn origin_pinned_jku_resolver_blocks_cross_jku_unpinned_sig_confusion_and_jku_fanout() {
        use a2a_protocol_types::extensions::AgentCardSignature;
        use a2a_protocol_types::signing::sign_card_with_key;

        let (server_tls, client_tls) = test_tls();
        let key_a = SigningKey::generate_ed25519().unwrap();
        let key_b = SigningKey::generate_ed25519().unwrap();

        let jwks_a =
            serde_json::to_string(&Jwks::new(vec![key_a.to_public_jwk(Some("ka"))])).unwrap();
        let jwks_b =
            serde_json::to_string(&Jwks::new(vec![key_b.to_public_jwk(Some("kb"))])).unwrap();
        let (origin_a, hits_a) = serve_jwks_https(jwks_a, Arc::clone(&server_tls)).await;
        let (origin_b, hits_b) = serve_jwks_https(jwks_b, server_tls).await;

        let jku_a = format!("{origin_a}/.well-known/jwks.json");
        let jku_b = format!("{origin_b}/.well-known/jwks.json");

        let allowlist = JkuOriginPolicy::allow_listed_origins([&origin_a, &origin_b])
            .unwrap()
            .with_required_path_prefix("/.well-known/");
        let fetch_opts = CardFetchOptions::default().with_tls_config(client_tls);
        let resolver = OriginPinnedJkuResolver::new(allowlist).with_fetch_options(fetch_opts);

        // Attack 1: sig[0] has bogus signature bytes claiming jku_a; sig[1] has NO jku
        // at all, signed by key_a. Pooling keys across signatures must NOT let sig[1]
        // piggyback on sig[0]'s jku!
        let mut card_no_jku_piggyback = sample_card(
            "Piggyback",
            &format!("{origin_a}/a2a"),
            vec![],
            false,
            false,
            None,
        );
        let mut bogus_sig_a =
            sign_card_with_key_and_jku(&card_no_jku_piggyback, &key_a, "ka", &jku_a).unwrap();
        bogus_sig_a.signature = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_owned();
        let valid_sig_no_jku = sign_card_with_key(&card_no_jku_piggyback, &key_a, "ka").unwrap();
        card_no_jku_piggyback.signatures = Some(vec![bogus_sig_a, valid_sig_no_jku]);

        assert!(
            resolver
                .verify_card(&card_no_jku_piggyback, Some(&origin_a))
                .await
                .is_err(),
            "signature without jku must NOT verify using keys loaded by another signature's jku"
        );

        // Attack 2: sig[0] declares jku_a (bogus bytes); sig[1] declares jku_b,
        // but is actually signed by key_a (which only lives on origin_a, NOT origin_b).
        let mut card_cross_jku = sample_card(
            "CrossJKU",
            &format!("{origin_a}/a2a"),
            vec![],
            false,
            false,
            None,
        );
        let mut bogus_a =
            sign_card_with_key_and_jku(&card_cross_jku, &key_a, "ka", &jku_a).unwrap();
        bogus_a.signature = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB".to_owned();
        let misattributed_b =
            sign_card_with_key_and_jku(&card_cross_jku, &key_a, "ka", &jku_b).unwrap();
        card_cross_jku.signatures = Some(vec![bogus_a, misattributed_b]);

        assert!(
            resolver
                .verify_card(&card_cross_jku, Some(&origin_a))
                .await
                .is_err(),
            "signature claiming jku_b must NOT verify against keys fetched from jku_a"
        );

        // Attack 3: DoS fanout via >16 signatures / >4 unique jkus must fail BEFORE any fetch.
        let hits_before = hits_a.load(Ordering::SeqCst) + hits_b.load(Ordering::SeqCst);
        let mut fanout_card = sample_card(
            "Fanout",
            &format!("{origin_a}/a2a"),
            vec![],
            false,
            false,
            None,
        );
        let mut many_sigs = Vec::new();
        for i in 0..20 {
            let jku_i = format!("{origin_a}/.well-known/jwks-{i}.json");
            let s = sign_card_with_key_and_jku(&fanout_card, &key_a, "ka", &jku_i).unwrap();
            many_sigs.push(AgentCardSignature::new(s.protected, s.signature));
        }
        fanout_card.signatures = Some(many_sigs);
        assert!(
            resolver
                .verify_card(&fanout_card, Some(&origin_a))
                .await
                .is_err(),
            "card with excessive jku fanout must fail closed"
        );
        assert_eq!(
            hits_a.load(Ordering::SeqCst) + hits_b.load(Ordering::SeqCst),
            hits_before,
            "excessive jku fanout must be rejected before making network calls"
        );
    }
}
