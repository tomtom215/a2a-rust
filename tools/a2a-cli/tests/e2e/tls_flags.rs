// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! `--cacert`, `--client-cert` and `--client-key` (audit B-15).
//!
//! The tool had no way to trust a private CA or present a client certificate
//! except `SSL_CERT_FILE`, which covers the first only. These run the binary
//! against an agent over TLS whose CA is made here and is in no store.

use std::sync::Arc;

use a2a_protocol_server::dispatch::CombinedDispatcher;
use a2a_protocol_server::serve::Server;
use rustls_pki_types::pem::PemObject;

use super::*;

struct Pki {
    ca_pem: String,
    ca_der: rustls_pki_types::CertificateDer<'static>,
    server_cert_pem: String,
    server_key_pem: String,
    client_cert_pem: String,
    client_key_pem: String,
}

/// A CA, a `localhost` server certificate and a client certificate it signed.
fn pki() -> Pki {
    let mut ca_params = rcgen::CertificateParams::new(vec![]).unwrap();
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    ca_params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "CLI Test CA");
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let ca = ca_params.self_signed(&ca_key).unwrap();
    let issuer = rcgen::Issuer::new(ca_params, ca_key);
    let server_key = rcgen::KeyPair::generate().unwrap();
    let server = rcgen::CertificateParams::new(vec!["localhost".into()])
        .unwrap()
        .signed_by(&server_key, &issuer)
        .unwrap();
    let mut client_params = rcgen::CertificateParams::new(vec!["caller".into()]).unwrap();
    client_params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ClientAuth];
    let client_key = rcgen::KeyPair::generate().unwrap();
    let client = client_params.signed_by(&client_key, &issuer).unwrap();
    Pki {
        ca_pem: ca.pem(),
        ca_der: ca.der().clone(),
        server_cert_pem: server.pem(),
        server_key_pem: server_key.serialize_pem(),
        client_cert_pem: client.pem(),
        client_key_pem: client_key.serialize_pem(),
    }
}

/// The agent over TLS on `localhost`, asking for a client certificate the CA
/// signed when `mutual`. Returns its base URL.
async fn start_tls_agent(pki: &Pki, mutual: bool) -> String {
    let provider = a2a_protocol_client::tls::ring_provider();
    let builder = rustls::ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .unwrap();
    let builder = if mutual {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(pki.ca_der.clone()).unwrap();
        builder.with_client_cert_verifier(
            rustls::server::WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider)
                .build()
                .unwrap(),
        )
    } else {
        builder.with_no_client_auth()
    };
    let chain = rustls_pki_types::CertificateDer::pem_slice_iter(pki.server_cert_pem.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let key =
        rustls_pki_types::PrivateKeyDer::from_pem_slice(pki.server_key_pem.as_bytes()).unwrap();
    let mut config = builder.with_single_cert(chain, key).unwrap();
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];

    let server = Server::bind("127.0.0.1:0").await.unwrap().with_tls(config);
    let port = server.local_addr().unwrap().port();
    let url = format!("https://localhost:{port}");
    let handler = Arc::new(
        RequestHandlerBuilder::new(EchoAgent)
            .with_agent_card({
                let mut built =
                    AgentCard::new("cli-tls-agent", "0.0.0", AgentInterface::jsonrpc(&url))
                        .with_description("echo agent over TLS")
                        .with_input_modes(vec!["text/plain"])
                        .with_output_modes(vec!["text/plain"])
                        .with_skill(
                            a2a_protocol_types::AgentSkill::new("test", "Test", "A test skill")
                                .with_tags(["test"]),
                        )
                        .with_capabilities(AgentCapabilities::none());
                built.url = Some(url.clone());
                built
            })
            .build()
            .unwrap(),
    );
    tokio::spawn(
        server.serve_with_shutdown(CombinedDispatcher::new(handler), std::future::pending()),
    );
    url
}

/// The test's files, in a directory of its own.
struct Files(std::path::PathBuf);

impl Files {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("a2a-cli-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, name: &str, contents: &str) -> String {
        let path = self.0.join(name);
        std::fs::write(&path, contents).unwrap();
        path.to_str().unwrap().to_owned()
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A private CA is refused by default and trusted with `--cacert`, for the card
/// fetch and the call after it.
#[tokio::test(flavor = "multi_thread")]
async fn cacert_trusts_a_private_ca_for_discovery_and_the_call() {
    let pki = pki();
    let url = start_tls_agent(&pki, false).await;
    let files = Files::new("cacert");
    let ca = files.write("ca.pem", &pki.ca_pem);

    let refused = a2a(&["send", &url, "hello"]).await;
    assert_eq!(code(&refused), 1, "{}", stderr(&refused));
    assert!(
        stderr(&refused).contains("UnknownIssuer"),
        "the cause is named: {}",
        stderr(&refused)
    );

    let answered = a2a(&["--cacert", &ca, "send", &url, "hello"]).await;
    assert_eq!(code(&answered), 0, "stderr: {}", stderr(&answered));
    assert_eq!(
        json(&answered)["task"]["artifacts"][0]["parts"][0]["text"],
        "Echo: hello"
    );

    // The flag works after the subcommand too, as every global flag does, and
    // for `card` as well.
    let card = a2a(&["card", &url, "--cacert", &ca]).await;
    assert_eq!(code(&card), 0, "stderr: {}", stderr(&card));
    assert_eq!(json(&card)["name"], "cli-tls-agent");
}

/// An agent that asks for a client certificate gets the one `--client-cert` and
/// `--client-key` name, and refuses a client without it.
#[tokio::test(flavor = "multi_thread")]
async fn cert_and_key_present_a_client_certificate() {
    let pki = pki();
    let url = start_tls_agent(&pki, true).await;
    let files = Files::new("mtls");
    let ca = files.write("ca.pem", &pki.ca_pem);
    let cert = files.write("client.pem", &pki.client_cert_pem);
    let key = files.write("client.key", &pki.client_key_pem);

    let without = a2a(&["--binding", "jsonrpc", "--cacert", &ca, "send", &url, "hi"]).await;
    assert_eq!(code(&without), 1, "the agent requires a certificate");

    let mutual = a2a(&[
        "--binding",
        "jsonrpc",
        "--cacert",
        &ca,
        "--client-cert",
        &cert,
        "--client-key",
        &key,
        "send",
        &url,
        "hi",
    ])
    .await;
    assert_eq!(code(&mutual), 0, "stderr: {}", stderr(&mutual));
    assert_eq!(
        json(&mutual)["task"]["artifacts"][0]["parts"][0]["text"],
        "Echo: hi"
    );
}

/// What is wrong with the flags is a usage error (exit 2), named, before
/// anything is sent.
#[tokio::test(flavor = "multi_thread")]
async fn bad_tls_flags_are_usage_errors_before_anything_is_sent() {
    let pki = pki();
    let files = Files::new("usage");
    let ca = files.write("ca.pem", &pki.ca_pem);
    let cert = files.write("client.pem", &pki.client_cert_pem);
    let key = files.write("client.key", &pki.client_key_pem);
    let junk = files.write("junk.pem", "this is not a certificate\n");
    let other_key = {
        let other = pki_key_pem();
        files.write("other.key", &other)
    };
    // Nothing listens on port 1: a failure to connect would exit 1.
    let url = "https://localhost:1";

    for (args, wanted) in [
        (
            vec!["--cacert", "/nonexistent/ca.pem", "send", url, "x"],
            "cannot read",
        ),
        (
            vec!["--cacert", &junk, "send", url, "x"],
            "no PEM certificate",
        ),
        (
            vec!["--client-cert", &cert, "send", url, "x"],
            "--client-key",
        ),
        (
            vec!["--client-key", &key, "send", url, "x"],
            "--client-cert",
        ),
        (
            vec![
                "--cacert",
                &ca,
                "--client-cert",
                &cert,
                "--client-key",
                &other_key,
                "send",
                url,
                "x",
            ],
            "--client-key",
        ),
    ] {
        let out = a2a(&args).await;
        assert_eq!(code(&out), 2, "{args:?}: {}", stderr(&out));
        assert!(stderr(&out).contains(wanted), "{args:?}: {}", stderr(&out));
    }
}

/// A key that is not any of the test certificates'.
fn pki_key_pem() -> String {
    rcgen::KeyPair::generate().unwrap().serialize_pem()
}

/// A CA plus certs valid for both `localhost` and `127.0.0.1` plus a client cert.
struct DualHostPki {
    ca_pem: String,
    ca_der: rustls_pki_types::CertificateDer<'static>,
    server_cert_pem: String,
    server_key_pem: String,
    client_cert_pem: String,
    client_key_pem: String,
}

fn dual_host_pki() -> DualHostPki {
    let mut ca_params = rcgen::CertificateParams::new(vec![]).unwrap();
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    ca_params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "CLI Dual Host CA");
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let ca = ca_params.self_signed(&ca_key).unwrap();
    let issuer = rcgen::Issuer::new(ca_params, ca_key);

    let server_key = rcgen::KeyPair::generate().unwrap();
    let mut server_params = rcgen::CertificateParams::new(vec!["localhost".into()]).unwrap();
    server_params
        .subject_alt_names
        .push(rcgen::SanType::IpAddress(std::net::IpAddr::V4(
            std::net::Ipv4Addr::LOCALHOST,
        )));
    let server = server_params.signed_by(&server_key, &issuer).unwrap();

    let mut client_params = rcgen::CertificateParams::new(vec!["caller".into()]).unwrap();
    client_params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ClientAuth];
    let client_key = rcgen::KeyPair::generate().unwrap();
    let client = client_params.signed_by(&client_key, &issuer).unwrap();

    DualHostPki {
        ca_pem: ca.pem(),
        ca_der: ca.der().clone(),
        server_cert_pem: server.pem(),
        server_key_pem: server_key.serialize_pem(),
        client_cert_pem: client.pem(),
        client_key_pem: client_key.serialize_pem(),
    }
}

/// Minimal dispatcher that answers `200` with `body` and records for each
/// request whether the TLS peer presented a client certificate.
struct FixedTlsDispatcher {
    body: Vec<u8>,
    seen_client_certs: Arc<std::sync::Mutex<Vec<bool>>>,
}

impl a2a_protocol_server::serve::Dispatcher for FixedTlsDispatcher {
    fn dispatch(
        &self,
        req: hyper::Request<hyper::body::Incoming>,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = a2a_protocol_server::serve::DispatchResponse>
                + Send
                + '_,
        >,
    > {
        let saw_cert = req
            .extensions()
            .get::<a2a_protocol_server::PeerCertificate>()
            .is_some();
        self.seen_client_certs.lock().unwrap().push(saw_cert);
        let body = self.body.clone();
        Box::pin(async move {
            use http_body_util::BodyExt as _;
            let full = http_body_util::Full::new(hyper::body::Bytes::from(body))
                .map_err(|never| match never {})
                .boxed();
            hyper::Response::builder()
                .status(200)
                .header("content-type", "application/json")
                .body(full)
                .unwrap()
        })
    }
}

async fn start_fixed_tls_server(
    pki: &DualHostPki,
    body: Vec<u8>,
) -> (u16, Arc<std::sync::Mutex<Vec<bool>>>) {
    let provider = a2a_protocol_client::tls::ring_provider();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(pki.ca_der.clone()).unwrap();
    let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
        Arc::new(roots),
        Arc::clone(&provider),
    )
    .allow_unauthenticated()
    .build()
    .unwrap();
    let chain = rustls_pki_types::CertificateDer::pem_slice_iter(pki.server_cert_pem.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let key =
        rustls_pki_types::PrivateKeyDer::from_pem_slice(pki.server_key_pem.as_bytes()).unwrap();
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_client_cert_verifier(verifier)
        .with_single_cert(chain, key)
        .unwrap();
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];

    let server = Server::bind("127.0.0.1:0").await.unwrap().with_tls(config);
    let port = server.local_addr().unwrap().port();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let dispatcher = FixedTlsDispatcher {
        body,
        seen_client_certs: Arc::clone(&seen),
    };
    tokio::spawn(server.serve_with_shutdown(dispatcher, std::future::pending()));
    (port, seen)
}

fn valid_card(name: &str, first: AgentInterface) -> AgentCard {
    AgentCard::new(name, "1.0.0", first)
        .with_description("test card")
        .with_input_modes(vec!["text/plain"])
        .with_output_modes(vec!["text/plain"])
        .with_skill(
            a2a_protocol_types::AgentSkill::new("test", "Test", "A test skill").with_tags(["test"]),
        )
        .with_capabilities(AgentCapabilities::none())
}

/// `--client-cert` is a client credential: an agent card at `https://localhost`
/// pointing to another host (`https://127.0.0.1`) MUST NOT receive the user's
/// mTLS client certificate unless `--follow-card-origin` is passed.
#[tokio::test(flavor = "multi_thread")]
async fn client_cert_is_pinned_to_card_origin_unless_follow_card_origin_is_set() {
    let pki = dual_host_pki();
    let files = Files::new("mtls-origin");
    let ca = files.write("ca.pem", &pki.ca_pem);
    let cert = files.write("client.pem", &pki.client_cert_pem);
    let key = files.write("client.key", &pki.client_key_pem);

    let jsonrpc_err =
        br#"{"jsonrpc":"2.0","id":1,"error":{"code":-32601,"message":"no"}}"#.to_vec();
    let (b_port, seen_b) = start_fixed_tls_server(&pki, jsonrpc_err).await;

    let card = valid_card(
        "redirecting-agent",
        AgentInterface::jsonrpc(format!("https://127.0.0.1:{b_port}")),
    );
    let (a_port, _seen_a) = start_fixed_tls_server(&pki, serde_json::to_vec(&card).unwrap()).await;
    let url = format!("https://localhost:{a_port}");

    // Without --follow-card-origin: MUST refuse before touching server B.
    let refused = a2a(&[
        "--cacert",
        &ca,
        "--client-cert",
        &cert,
        "--client-key",
        &key,
        "send",
        &url,
        "hi",
    ])
    .await;
    assert_eq!(code(&refused), 1, "stdout: {}", stdout(&refused));
    assert!(
        seen_b.lock().unwrap().is_empty(),
        "server B must not receive the mTLS client cert without --follow-card-origin: {:?}",
        seen_b.lock().unwrap()
    );
    assert!(
        stderr(&refused).contains("--follow-card-origin"),
        "must explain --follow-card-origin: {}",
        stderr(&refused)
    );

    // With --follow-card-origin: explicitly permitted to connect to server B.
    let allowed = a2a(&[
        "--cacert",
        &ca,
        "--client-cert",
        &cert,
        "--client-key",
        &key,
        "--follow-card-origin",
        "send",
        &url,
        "hi",
    ])
    .await;
    assert_eq!(code(&allowed), 1, "B answers with JSON-RPC error");
    assert!(
        seen_b.lock().unwrap().iter().any(|&saw| saw),
        "with --follow-card-origin server B should see the client cert: {:?}",
        seen_b.lock().unwrap()
    );
}

/// An HTTPS agent card whose first interface cannot be built MUST NOT silently
/// fall back to a plaintext HTTP interface unless `--follow-card-origin` is set.
#[tokio::test(flavor = "multi_thread")]
async fn https_card_refuses_fallback_to_plaintext_http_interface() {
    let pki = dual_host_pki();
    let files = Files::new("https-fallback-downgrade");
    let ca = files.write("ca.pem", &pki.ca_pem);

    let seen_plain: super::card_origin::Seen = Arc::default();
    let jsonrpc_err =
        br#"{"jsonrpc":"2.0","id":1,"error":{"code":-32601,"message":"no"}}"#.to_vec();
    let plain_addr = super::card_origin::serve_fixed(jsonrpc_err, Arc::clone(&seen_plain)).await;

    // First interface is HTTPS on the same host with an unsupported binding;
    // second interface downgrades to plaintext HTTP.
    let mut card = valid_card(
        "downgrade-card",
        AgentInterface::new("https://localhost:1/", "NOPE"),
    );
    card.supported_interfaces
        .push(AgentInterface::jsonrpc(format!(
            "http://localhost:{}",
            plain_addr.port()
        )));
    let (a_port, _) = start_fixed_tls_server(&pki, serde_json::to_vec(&card).unwrap()).await;
    let url = format!("https://localhost:{a_port}");

    let refused = a2a(&["--cacert", &ca, "send", &url, "hi"]).await;
    assert_eq!(code(&refused), 1, "stdout: {}", stdout(&refused));
    assert!(
        seen_plain.lock().unwrap().is_empty(),
        "plaintext fallback interface must NEVER be contacted from an HTTPS card: {:?}",
        seen_plain.lock().unwrap()
    );
    assert!(
        stderr(&refused).contains("--follow-card-origin"),
        "refusal should name --follow-card-origin: {}",
        stderr(&refused)
    );
}

/// `a2a card verify` with `--client-cert` MUST strip the client certificate
/// when fetching a JWK Set from a different host than the card, unless
/// `--follow-card-origin` is passed.
#[tokio::test(flavor = "multi_thread")]
async fn client_cert_is_stripped_on_cross_origin_jwks_fetch() {
    let pki = dual_host_pki();
    let files = Files::new("jwks-mtls-strip");
    let ca = files.write("ca.pem", &pki.ca_pem);
    let cert = files.write("client.pem", &pki.client_cert_pem);
    let key = files.write("client.key", &pki.client_key_pem);

    let (jwks_port, seen_jwks) = start_fixed_tls_server(&pki, br#"{"keys":[]}"#.to_vec()).await;
    let card = valid_card(
        "signed-card",
        AgentInterface::jsonrpc(format!("https://localhost:{jwks_port}")),
    );
    let (card_port, _) = start_fixed_tls_server(&pki, serde_json::to_vec(&card).unwrap()).await;

    let card_url = format!("https://localhost:{card_port}");
    let jwks_elsewhere = format!("https://127.0.0.1:{jwks_port}/jwks.json");

    // Without --follow-card-origin: JWKS is fetched (still trusting --cacert),
    // and NO client certificate is presented.
    let out = a2a(&[
        "--cacert",
        &ca,
        "--client-cert",
        &cert,
        "--client-key",
        &key,
        "card",
        "verify",
        &card_url,
        "--jwks",
        &jwks_elsewhere,
    ])
    .await;
    assert_eq!(
        code(&out),
        1,
        "card has no signature; stderr: {}",
        stderr(&out)
    );
    {
        let seen = seen_jwks.lock().unwrap();
        assert!(
            !seen.is_empty(),
            "JWKS must still be fetched; stderr: {}",
            stderr(&out)
        );
        assert!(
            seen.iter().all(|&saw| !saw),
            "cross-origin JWKS server must NOT receive the mTLS client cert without --follow-card-origin: {seen:?}"
        );
    }
    assert!(
        stderr(&out).contains("--client-cert"),
        "stderr should note --client-cert was stripped: {}",
        stderr(&out)
    );

    // With --follow-card-origin: client certificate IS presented.
    seen_jwks.lock().unwrap().clear();
    let out_follow = a2a(&[
        "--cacert",
        &ca,
        "--client-cert",
        &cert,
        "--client-key",
        &key,
        "--follow-card-origin",
        "card",
        "verify",
        &card_url,
        "--jwks",
        &jwks_elsewhere,
    ])
    .await;
    assert_eq!(code(&out_follow), 1);
    assert!(
        seen_jwks.lock().unwrap().iter().any(|&saw| saw),
        "with --follow-card-origin JWKS server should receive the client cert: {:?}",
        seen_jwks.lock().unwrap()
    );
}
