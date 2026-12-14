// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Loopback TLS 1.3 integration tests proving post-quantum key exchange
//! negotiation, strict policy enforcement (`HybridPreferred`, `HybridRequired`,
//! `Cnsa20`), fail-closed config validation on classical providers (`ring`),
//! FIPS guard enforcement, and NSA PP-26-4956 classical-fallback telemetry.

#![cfg(any(feature = "tls-rustls", feature = "tls-rustls-ring"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

use std::sync::Arc;
#[cfg(all(feature = "crypto-aws-lc-rs", feature = "tracing"))]
use std::sync::Mutex;

#[cfg(feature = "crypto-aws-lc-rs")]
use a2a_protocol_net::pq_tls::protocol_versions_for_policy;
use a2a_protocol_net::pq_tls::{
    PostQuantumTlsPolicy, TlsPolicyError, is_post_quantum_kx_group, observe_tls_negotiation,
    provider_for_policy, require_fips,
};
use a2a_protocol_net::roots::{
    config_with_roots, config_with_roots_and_policy, default_crypto_provider,
};
#[cfg(feature = "crypto-aws-lc-rs")]
use rustls::crypto::CryptoProvider;
#[cfg(feature = "crypto-aws-lc-rs")]
use rustls::{CipherSuite, ClientConfig, ProtocolVersion, ServerConfig};
use rustls::{NamedGroup, RootCertStore};
use rustls_pki_types::ServerName;
#[cfg(feature = "crypto-aws-lc-rs")]
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
#[cfg(feature = "crypto-aws-lc-rs")]
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
#[cfg(feature = "crypto-aws-lc-rs")]
use tokio_rustls::{TlsAcceptor, TlsConnector};

#[cfg(feature = "crypto-aws-lc-rs")]
struct CertBundle {
    roots: RootCertStore,
    server_certs: Vec<CertificateDer<'static>>,
    server_key_der: Vec<u8>,
}

#[cfg(feature = "crypto-aws-lc-rs")]
impl CertBundle {
    fn generate() -> Self {
        let mut ca_params = rcgen::CertificateParams::new(vec![]).expect("ca params");
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca_key = rcgen::KeyPair::generate().expect("ca key");
        let ca_cert = ca_params.self_signed(&ca_key).expect("ca cert");
        let issuer = rcgen::Issuer::new(ca_params, ca_key);

        let server_key = rcgen::KeyPair::generate().expect("server key");
        let server_cert = rcgen::CertificateParams::new(vec!["localhost".into()])
            .expect("server params")
            .signed_by(&server_key, &issuer)
            .expect("server cert");

        let mut roots = RootCertStore::empty();
        roots.add(ca_cert.der().clone()).expect("add CA root");

        Self {
            roots,
            server_certs: vec![server_cert.der().clone()],
            server_key_der: server_key.serialize_der(),
        }
    }

    fn server_key(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::try_from(self.server_key_der.clone()).expect("private key DER")
    }

    fn server_config_with_policy(&self, policy: PostQuantumTlsPolicy) -> ServerConfig {
        let provider = provider_for_policy(Arc::new(default_crypto_provider()), policy)
            .expect("default provider satisfies policy");
        ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(protocol_versions_for_policy(policy))
            .expect("protocol versions")
            .with_no_client_auth()
            .with_single_cert(self.server_certs.clone(), self.server_key())
            .expect("server cert/key")
    }

    fn server_config_custom(
        &self,
        provider: Arc<CryptoProvider>,
        versions: &[&'static rustls::SupportedProtocolVersion],
    ) -> ServerConfig {
        ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(versions)
            .expect("protocol versions")
            .with_no_client_auth()
            .with_single_cert(self.server_certs.clone(), self.server_key())
            .expect("server cert/key")
    }

    fn client_config_custom(
        &self,
        provider: Arc<CryptoProvider>,
        versions: &[&'static rustls::SupportedProtocolVersion],
    ) -> ClientConfig {
        ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(versions)
            .expect("protocol versions")
            .with_root_certificates(self.roots.clone())
            .with_no_client_auth()
    }
}

#[cfg(feature = "crypto-aws-lc-rs")]
fn classical_only_provider() -> Arc<CryptoProvider> {
    let mut provider = default_crypto_provider();
    provider
        .kx_groups
        .retain(|g| !is_post_quantum_kx_group(g.name()));
    assert!(
        !provider.kx_groups.is_empty(),
        "default provider must retain classical groups for fallback tests"
    );
    Arc::new(provider)
}

#[cfg(feature = "crypto-aws-lc-rs")]
fn x25519_mlkem768_only_provider() -> Arc<CryptoProvider> {
    let mut provider = default_crypto_provider();
    provider
        .kx_groups
        .retain(|g| g.name() == NamedGroup::X25519MLKEM768);
    assert_eq!(provider.kx_groups.len(), 1);
    Arc::new(provider)
}

#[cfg(feature = "crypto-aws-lc-rs")]
fn mlkem1024_aes128_only_provider() -> Arc<CryptoProvider> {
    let mut provider = default_crypto_provider();
    provider
        .kx_groups
        .retain(|g| g.name() == NamedGroup::MLKEM1024);
    provider
        .cipher_suites
        .retain(|cs| cs.suite() == CipherSuite::TLS13_AES_128_GCM_SHA256);
    assert_eq!(provider.kx_groups.len(), 1);
    assert_eq!(provider.cipher_suites.len(), 1);
    Arc::new(provider)
}

#[cfg(feature = "crypto-aws-lc-rs")]
struct HandshakeOutcome {
    client_report: a2a_protocol_net::pq_tls::TlsNegotiationReport,
    server_report: a2a_protocol_net::pq_tls::TlsNegotiationReport,
}

#[cfg(feature = "crypto-aws-lc-rs")]
async fn run_loopback_handshake(
    client_cfg: ClientConfig,
    server_cfg: ServerConfig,
) -> std::io::Result<HandshakeOutcome> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;

    let acceptor = TlsAcceptor::from(Arc::new(server_cfg));
    let server_task = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await?;
        let mut tls = acceptor.accept(tcp).await?;
        let report = observe_tls_negotiation(tls.get_ref().1, "server");
        let mut buf = [0u8; 4];
        tls.read_exact(&mut buf).await?;
        assert_eq!(&buf, b"ping");
        tls.write_all(b"pong").await?;
        tls.shutdown().await?;
        std::io::Result::Ok(report)
    });

    let tcp = tokio::net::TcpStream::connect(addr).await?;
    let connector = TlsConnector::from(Arc::new(client_cfg));
    let server_name = ServerName::try_from("localhost".to_owned()).expect("server name");
    let client_res = connector.connect(server_name, tcp).await;
    let mut client_tls = match client_res {
        Ok(stream) => stream,
        Err(err) => {
            let _ = server_task.await;
            return Err(err);
        }
    };

    let client_report = observe_tls_negotiation(client_tls.get_ref().1, "client");
    client_tls.write_all(b"ping").await?;
    let mut reply = [0u8; 4];
    client_tls.read_exact(&mut reply).await?;
    assert_eq!(&reply, b"pong");
    let _ = client_tls.shutdown().await;

    let server_report = server_task
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))??;
    Ok(HandshakeOutcome {
        client_report,
        server_report,
    })
}

/// Default client <-> default server negotiates `X25519MLKEM768` over TLS 1.3.
#[cfg(feature = "crypto-aws-lc-rs")]
#[tokio::test]
async fn default_client_and_server_negotiate_x25519_mlkem768() {
    let bundle = CertBundle::generate();
    let client_cfg = config_with_roots(bundle.roots.clone());
    let server_cfg = bundle.server_config_with_policy(PostQuantumTlsPolicy::HybridPreferred);

    let outcome = run_loopback_handshake(client_cfg, server_cfg)
        .await
        .expect("default PQ hybrid handshake must succeed");

    for report in [outcome.client_report, outcome.server_report] {
        assert_eq!(report.protocol_version, Some(ProtocolVersion::TLSv1_3));
        assert_eq!(report.key_exchange_group, Some(NamedGroup::X25519MLKEM768));
        assert!(report.is_post_quantum);
    }
}

/// `PostQuantumTlsPolicy::Cnsa20` negotiates `MLKEM1024`, `TLSv1.3`, and
/// `TLS13_AES_256_GCM_SHA384`.
#[cfg(feature = "crypto-aws-lc-rs")]
#[tokio::test]
async fn cnsa20_negotiates_mlkem1024_tls13_aes256_gcm_sha384() {
    let bundle = CertBundle::generate();
    let client_cfg =
        config_with_roots_and_policy(bundle.roots.clone(), PostQuantumTlsPolicy::Cnsa20)
            .expect("CNSA 2.0 client config");
    let server_cfg = bundle.server_config_with_policy(PostQuantumTlsPolicy::Cnsa20);

    let outcome = run_loopback_handshake(client_cfg, server_cfg)
        .await
        .expect("CNSA 2.0 handshake must succeed");

    for report in [outcome.client_report, outcome.server_report] {
        assert_eq!(report.protocol_version, Some(ProtocolVersion::TLSv1_3));
        assert_eq!(report.key_exchange_group, Some(NamedGroup::MLKEM1024));
        assert_eq!(
            report.cipher_suite,
            Some(CipherSuite::TLS13_AES_256_GCM_SHA384)
        );
        assert!(report.is_post_quantum);
    }
}

/// `PostQuantumTlsPolicy::HybridRequired` hard-refuses classical-only
/// (`X25519`/`SECP256R1`) and TLS 1.2 peers in both client and server roles.
#[cfg(feature = "crypto-aws-lc-rs")]
#[tokio::test]
async fn hybrid_required_hard_refuses_classical_and_tls12_peers() {
    let bundle = CertBundle::generate();
    let classical = classical_only_provider();

    // 3a. HybridRequired server refuses classical TLS 1.3 client.
    let err = run_loopback_handshake(
        bundle.client_config_custom(Arc::clone(&classical), &[&rustls::version::TLS13]),
        bundle.server_config_with_policy(PostQuantumTlsPolicy::HybridRequired),
    )
    .await
    .err()
    .expect("HybridRequired server must refuse classical-only TLS 1.3 client");
    assert_ne!(err.kind(), std::io::ErrorKind::AddrInUse);

    // 3b. HybridRequired server refuses TLS 1.2-only client.
    let err = run_loopback_handshake(
        bundle.client_config_custom(Arc::clone(&classical), &[&rustls::version::TLS12]),
        bundle.server_config_with_policy(PostQuantumTlsPolicy::HybridRequired),
    )
    .await
    .err()
    .expect("HybridRequired server must refuse TLS 1.2 client");
    assert_ne!(err.kind(), std::io::ErrorKind::AddrInUse);

    // 3c. HybridRequired client refuses classical-only TLS 1.3 server.
    let pq_client =
        config_with_roots_and_policy(bundle.roots.clone(), PostQuantumTlsPolicy::HybridRequired)
            .expect("HybridRequired client");
    let err = run_loopback_handshake(
        pq_client,
        bundle.server_config_custom(Arc::clone(&classical), &[&rustls::version::TLS13]),
    )
    .await
    .err()
    .expect("HybridRequired client must refuse classical-only TLS 1.3 server");
    assert_ne!(err.kind(), std::io::ErrorKind::AddrInUse);

    // 3d. HybridRequired client refuses TLS 1.2-only server.
    let pq_client =
        config_with_roots_and_policy(bundle.roots.clone(), PostQuantumTlsPolicy::HybridRequired)
            .expect("HybridRequired client");
    let err = run_loopback_handshake(
        pq_client,
        bundle.server_config_custom(classical, &[&rustls::version::TLS12]),
    )
    .await
    .err()
    .expect("HybridRequired client must refuse TLS 1.2 server");
    assert_ne!(err.kind(), std::io::ErrorKind::AddrInUse);
}

/// `PostQuantumTlsPolicy::Cnsa20` hard-refuses peers offering only
/// `X25519MLKEM768` or only `TLS13_AES_128_GCM_SHA256`.
#[cfg(feature = "crypto-aws-lc-rs")]
#[tokio::test]
async fn cnsa20_hard_refuses_x25519_mlkem768_only_and_aes128_only_peers() {
    let bundle = CertBundle::generate();
    let hybrid_only = x25519_mlkem768_only_provider();
    let aes128_only = mlkem1024_aes128_only_provider();

    // 4a. CNSA 2.0 server refuses X25519MLKEM768-only client.
    assert!(
        run_loopback_handshake(
            bundle.client_config_custom(Arc::clone(&hybrid_only), &[&rustls::version::TLS13]),
            bundle.server_config_with_policy(PostQuantumTlsPolicy::Cnsa20),
        )
        .await
        .is_err(),
        "Cnsa20 server must refuse X25519MLKEM768-only peer"
    );

    // 4b. CNSA 2.0 server refuses MLKEM1024 + AES_128_GCM_SHA256-only client.
    assert!(
        run_loopback_handshake(
            bundle.client_config_custom(Arc::clone(&aes128_only), &[&rustls::version::TLS13]),
            bundle.server_config_with_policy(PostQuantumTlsPolicy::Cnsa20),
        )
        .await
        .is_err(),
        "Cnsa20 server must refuse AES_128_GCM_SHA256-only peer"
    );

    // 4c. CNSA 2.0 client refuses X25519MLKEM768-only server.
    let cnsa_client =
        config_with_roots_and_policy(bundle.roots.clone(), PostQuantumTlsPolicy::Cnsa20)
            .expect("CNSA 2.0 client");
    assert!(
        run_loopback_handshake(
            cnsa_client,
            bundle.server_config_custom(hybrid_only, &[&rustls::version::TLS13]),
        )
        .await
        .is_err(),
        "Cnsa20 client must refuse X25519MLKEM768-only server"
    );

    // 4d. CNSA 2.0 client refuses MLKEM1024 + AES_128_GCM_SHA256-only server.
    let cnsa_client =
        config_with_roots_and_policy(bundle.roots.clone(), PostQuantumTlsPolicy::Cnsa20)
            .expect("CNSA 2.0 client");
    assert!(
        run_loopback_handshake(
            cnsa_client,
            bundle.server_config_custom(aes128_only, &[&rustls::version::TLS13]),
        )
        .await
        .is_err(),
        "Cnsa20 client must refuse AES_128_GCM_SHA256-only server"
    );
}

/// `PostQuantumTlsPolicy::HybridPreferred` accepts a classical-only peer
/// AND `observe_tls_negotiation` flags `is_post_quantum == false` while
/// emitting a structured `WARN` event (NSA PP-26-4956 cryptographic inventory).
#[cfg(feature = "crypto-aws-lc-rs")]
#[tokio::test]
async fn hybrid_preferred_accepts_classical_peer_and_flags_non_pq_telemetry() {
    let bundle = CertBundle::generate();
    let classical = classical_only_provider();

    // Capture WARN logs during the classical fallback handshake.
    #[cfg(feature = "tracing")]
    let captured: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let outcome = {
        #[cfg(feature = "tracing")]
        let _guard = {
            use tracing_subscriber::layer::{Context, Layer, SubscriberExt as _};

            struct CaptureWarn(Arc<Mutex<Vec<String>>>);
            impl<S: tracing::Subscriber> Layer<S> for CaptureWarn {
                fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
                    if *event.metadata().level() == tracing::Level::WARN {
                        struct Visitor(String);
                        impl tracing::field::Visit for Visitor {
                            fn record_debug(
                                &mut self,
                                field: &tracing::field::Field,
                                value: &dyn std::fmt::Debug,
                            ) {
                                use std::fmt::Write as _;
                                let _ = write!(self.0, "{}={value:?} ", field.name());
                            }
                        }
                        let mut visitor = Visitor(String::new());
                        event.record(&mut visitor);
                        self.0.lock().expect("lock").push(visitor.0);
                    }
                }
            }

            let subscriber =
                tracing_subscriber::registry().with(CaptureWarn(Arc::clone(&captured)));
            tracing::subscriber::set_default(subscriber)
        };

        // Run classical-only client -> HybridPreferred server handshake inline
        // on the current task so the scoped tracing subscriber observes both
        // server and client `observe_tls_negotiation` calls deterministically.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let acceptor = TlsAcceptor::from(Arc::new(
            bundle.server_config_with_policy(PostQuantumTlsPolicy::HybridPreferred),
        ));
        let connector = TlsConnector::from(Arc::new(
            bundle.client_config_custom(classical, &[&rustls::version::TLS13]),
        ));
        let server_name = ServerName::try_from("localhost".to_owned()).expect("name");

        let (client_res, server_res) = tokio::join!(
            async {
                let tcp = tokio::net::TcpStream::connect(addr).await?;
                connector.connect(server_name, tcp).await
            },
            async {
                let (tcp, _) = listener.accept().await?;
                acceptor.accept(tcp).await
            }
        );
        let client_tls = client_res.expect("classical client connect");
        let server_tls = server_res.expect("HybridPreferred server accept");
        let client_report = observe_tls_negotiation(client_tls.get_ref().1, "client");
        let server_report = observe_tls_negotiation(server_tls.get_ref().1, "server");
        HandshakeOutcome {
            client_report,
            server_report,
        }
    };

    for report in [outcome.client_report, outcome.server_report] {
        assert_eq!(report.protocol_version, Some(ProtocolVersion::TLSv1_3));
        assert!(
            report.key_exchange_group.is_some(),
            "classical handshake must still report its key exchange group"
        );
        assert!(
            !report.is_post_quantum,
            "classical fallback must set is_post_quantum == false: {report:?}"
        );
    }

    #[cfg(feature = "tracing")]
    {
        let warns = captured.lock().expect("lock");
        assert!(
            warns
                .iter()
                .any(|line| line.contains("is_post_quantum=false")
                    && line.contains("classical-only")),
            "expected structured WARN for classical-only fallback, got: {warns:?}"
        );
    }

    // TLS 1.2 classical fallback is also accepted under HybridPreferred and
    // flagged as non-post-quantum.
    let tls12_outcome = run_loopback_handshake(
        bundle.client_config_custom(classical_only_provider(), &[&rustls::version::TLS12]),
        bundle.server_config_with_policy(PostQuantumTlsPolicy::HybridPreferred),
    )
    .await
    .expect("HybridPreferred server must accept TLS 1.2 fallback peer");
    for report in [tls12_outcome.client_report, tls12_outcome.server_report] {
        assert_eq!(report.protocol_version, Some(ProtocolVersion::TLSv1_2));
        assert!(!report.is_post_quantum);
    }

    // Control: a post-quantum handshake must NOT emit any classical-fallback WARN.
    #[cfg(feature = "tracing")]
    {
        use tracing_subscriber::layer::{Context, Layer, SubscriberExt as _};

        let pq_warns: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        struct CountWarn(Arc<Mutex<Vec<String>>>);
        impl<S: tracing::Subscriber> Layer<S> for CountWarn {
            fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
                if *event.metadata().level() == tracing::Level::WARN {
                    self.0
                        .lock()
                        .expect("lock")
                        .push(event.metadata().target().to_owned());
                }
            }
        }
        let _guard = tracing::subscriber::set_default(
            tracing_subscriber::registry().with(CountWarn(Arc::clone(&pq_warns))),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let acceptor = TlsAcceptor::from(Arc::new(
            bundle.server_config_with_policy(PostQuantumTlsPolicy::HybridPreferred),
        ));
        let connector = TlsConnector::from(Arc::new(config_with_roots(bundle.roots.clone())));
        let server_name = ServerName::try_from("localhost".to_owned()).expect("name");
        let (c, s) = tokio::join!(
            async {
                let tcp = tokio::net::TcpStream::connect(addr).await?;
                connector.connect(server_name, tcp).await
            },
            async {
                let (tcp, _) = listener.accept().await?;
                acceptor.accept(tcp).await
            }
        );
        let c = c.expect("pq client");
        let s = s.expect("pq server");
        assert!(observe_tls_negotiation(c.get_ref().1, "client").is_post_quantum);
        assert!(observe_tls_negotiation(s.get_ref().1, "server").is_post_quantum);
        assert!(
            pq_warns.lock().expect("lock").is_empty(),
            "post-quantum handshake must not emit classical-fallback WARN"
        );
    }
}

/// `HybridRequired` and `Cnsa20` fail closed at config build time when given
/// a classical-only provider (including `ring` when `crypto-ring` is enabled)
/// or a provider missing `MLKEM1024` / `TLS13_AES_256_GCM_SHA384`.
#[test]
fn strict_policies_fail_closed_on_classical_or_incomplete_providers() {
    #[cfg(feature = "crypto-aws-lc-rs")]
    {
        let classical = classical_only_provider();
        assert_eq!(
            provider_for_policy(Arc::clone(&classical), PostQuantumTlsPolicy::HybridRequired)
                .unwrap_err(),
            TlsPolicyError::MissingPostQuantumKxGroup {
                policy: PostQuantumTlsPolicy::HybridRequired,
            }
        );
        assert_eq!(
            provider_for_policy(classical, PostQuantumTlsPolicy::Cnsa20).unwrap_err(),
            TlsPolicyError::MissingMlKem1024
        );

        // X25519MLKEM768 alone satisfies HybridRequired, fails closed for Cnsa20.
        let hybrid_only = x25519_mlkem768_only_provider();
        assert!(
            provider_for_policy(
                Arc::clone(&hybrid_only),
                PostQuantumTlsPolicy::HybridRequired
            )
            .is_ok()
        );
        assert_eq!(
            provider_for_policy(hybrid_only, PostQuantumTlsPolicy::Cnsa20).unwrap_err(),
            TlsPolicyError::MissingMlKem1024
        );

        // MLKEM1024 with AES-128-only fails closed for Cnsa20.
        let aes128_only = mlkem1024_aes128_only_provider();
        assert_eq!(
            provider_for_policy(aes128_only, PostQuantumTlsPolicy::Cnsa20).unwrap_err(),
            TlsPolicyError::MissingAes256GcmSha384
        );

        // Classical-first provider gets reordered PQ-first under HybridPreferred.
        let mut reversed = default_crypto_provider();
        reversed.kx_groups.reverse();
        assert!(
            !is_post_quantum_kx_group(reversed.kx_groups[0].name()),
            "precondition: classical group is first"
        );
        let reordered =
            provider_for_policy(Arc::new(reversed), PostQuantumTlsPolicy::HybridPreferred)
                .expect("HybridPreferred succeeds");
        assert_eq!(reordered.kx_groups[0].name(), NamedGroup::X25519MLKEM768);
    }

    // Explicit `ring` provider fails closed under both HybridRequired and Cnsa20.
    #[cfg(feature = "crypto-ring")]
    {
        #[allow(deprecated)]
        let ring = Arc::new(rustls::crypto::ring::default_provider());
        assert_eq!(
            provider_for_policy(Arc::clone(&ring), PostQuantumTlsPolicy::HybridRequired)
                .unwrap_err(),
            TlsPolicyError::MissingPostQuantumKxGroup {
                policy: PostQuantumTlsPolicy::HybridRequired,
            }
        );
        assert_eq!(
            provider_for_policy(Arc::clone(&ring), PostQuantumTlsPolicy::Cnsa20).unwrap_err(),
            TlsPolicyError::MissingMlKem1024
        );
        assert!(provider_for_policy(ring, PostQuantumTlsPolicy::HybridPreferred).is_ok());
    }

    // In ring-only builds (`tls-rustls-ring` without `crypto-aws-lc-rs`),
    // `config_with_roots_and_policy` itself must fail closed for strict PQ
    // policies and still succeed for HybridPreferred.
    #[cfg(all(not(feature = "crypto-aws-lc-rs"), feature = "crypto-ring"))]
    {
        assert_eq!(
            config_with_roots_and_policy(
                RootCertStore::empty(),
                PostQuantumTlsPolicy::HybridRequired
            )
            .unwrap_err(),
            TlsPolicyError::MissingPostQuantumKxGroup {
                policy: PostQuantumTlsPolicy::HybridRequired,
            }
        );
        assert_eq!(
            config_with_roots_and_policy(RootCertStore::empty(), PostQuantumTlsPolicy::Cnsa20)
                .unwrap_err(),
            TlsPolicyError::MissingMlKem1024
        );
        assert!(
            config_with_roots_and_policy(
                RootCertStore::empty(),
                PostQuantumTlsPolicy::HybridPreferred
            )
            .is_ok()
        );
    }
}

/// Calling `observe_tls_negotiation` before a handshake completes reports
/// `None` parameters, `is_post_quantum == false`, and emits no spurious WARN.
#[test]
fn observe_tls_negotiation_does_not_warn_before_handshake_completes() {
    let cfg = Arc::new(config_with_roots(RootCertStore::empty()));
    let conn = rustls::ClientConnection::new(
        cfg,
        ServerName::try_from("localhost".to_owned()).expect("name"),
    )
    .expect("client connection");

    #[cfg(feature = "tracing")]
    let warns = {
        use std::sync::Mutex;
        use tracing_subscriber::layer::{Context, Layer, SubscriberExt as _};

        struct CountWarn(Arc<Mutex<Vec<String>>>);
        impl<S: tracing::Subscriber> Layer<S> for CountWarn {
            fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
                if *event.metadata().level() == tracing::Level::WARN {
                    self.0
                        .lock()
                        .expect("lock")
                        .push(event.metadata().target().to_owned());
                }
            }
        }

        let captured: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let _guard = tracing::subscriber::set_default(
            tracing_subscriber::registry().with(CountWarn(Arc::clone(&captured))),
        );
        let report = observe_tls_negotiation(&conn, "client");
        assert_eq!(report.protocol_version, None);
        assert_eq!(report.cipher_suite, None);
        assert_eq!(report.key_exchange_group, None);
        assert!(!report.is_post_quantum);
        captured.lock().expect("lock").clone()
    };
    #[cfg(feature = "tracing")]
    assert!(
        warns.is_empty(),
        "incomplete handshake must not emit classical-fallback WARN: {warns:?}"
    );
    #[cfg(not(feature = "tracing"))]
    {
        let report = observe_tls_negotiation(&conn, "client");
        assert_eq!(report.protocol_version, None);
        assert!(!report.is_post_quantum);
    }
}

/// `ProxyConnector` observes every outbound HTTPS handshake, emitting a
/// structured `WARN` (`role="client"`, `is_post_quantum=false`) on classical
/// fallback and zero `WARN` on post-quantum negotiation.
#[cfg(all(feature = "crypto-aws-lc-rs", feature = "tracing"))]
#[tokio::test]
async fn proxy_connector_emits_client_classical_fallback_warn_and_no_warn_on_pq() {
    use hyper_util::client::legacy::connect::HttpConnector;
    use tower_service::Service as _;
    use tracing_subscriber::layer::{Context, Layer, SubscriberExt as _};

    struct CaptureWarn(Arc<Mutex<Vec<String>>>);
    impl<S: tracing::Subscriber> Layer<S> for CaptureWarn {
        fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
            if *event.metadata().level() == tracing::Level::WARN {
                struct Visitor(String);
                impl tracing::field::Visit for Visitor {
                    fn record_debug(
                        &mut self,
                        field: &tracing::field::Field,
                        value: &dyn std::fmt::Debug,
                    ) {
                        use std::fmt::Write as _;
                        let _ = write!(self.0, "{}={value:?} ", field.name());
                    }
                }
                let mut visitor = Visitor(String::new());
                event.record(&mut visitor);
                self.0.lock().expect("lock").push(visitor.0);
            }
        }
    }

    let bundle = CertBundle::generate();
    let rules = Arc::new(a2a_protocol_net::proxy::matcher_from(&|_| None));

    // 1. Classical-only peer -> ProxyConnector emits client classical-fallback WARN.
    let classical_acceptor = TlsAcceptor::from(Arc::new(
        bundle.server_config_custom(classical_only_provider(), &[&rustls::version::TLS13]),
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let mut connector = a2a_protocol_net::connector::ProxyConnector::new(
        config_with_roots(bundle.roots.clone()),
        Arc::clone(&rules),
        HttpConnector::new(),
    );
    let uri: http::Uri = format!("https://localhost:{}", addr.port())
        .parse()
        .expect("uri");

    let classical_warns: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let _guard = tracing::subscriber::set_default(
            tracing_subscriber::registry().with(CaptureWarn(Arc::clone(&classical_warns))),
        );
        let (client_res, server_res) = tokio::join!(connector.call(uri), async {
            let (tcp, _) = listener.accept().await?;
            classical_acceptor.accept(tcp).await
        });
        client_res.expect("ProxyConnector classical fallback handshake must succeed");
        server_res.expect("classical server accept");
    }
    let warns = classical_warns.lock().expect("lock").clone();
    assert!(
        warns.iter().any(|line| line.contains("role=\"client\"")
            && line.contains("is_post_quantum=false")
            && line.contains("classical-only")),
        "expected client classical-fallback WARN from ProxyConnector, got: {warns:?}"
    );

    // 2. Default PQ peer -> ProxyConnector emits zero WARNs.
    let pq_acceptor = TlsAcceptor::from(Arc::new(
        bundle.server_config_with_policy(PostQuantumTlsPolicy::HybridPreferred),
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let mut connector = a2a_protocol_net::connector::ProxyConnector::new(
        config_with_roots(bundle.roots),
        rules,
        HttpConnector::new(),
    );
    let uri: http::Uri = format!("https://localhost:{}", addr.port())
        .parse()
        .expect("uri");

    let pq_warns: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let _guard = tracing::subscriber::set_default(
            tracing_subscriber::registry().with(CaptureWarn(Arc::clone(&pq_warns))),
        );
        let (client_res, server_res) = tokio::join!(connector.call(uri), async {
            let (tcp, _) = listener.accept().await?;
            pq_acceptor.accept(tcp).await
        });
        client_res.expect("ProxyConnector PQ handshake must succeed");
        server_res.expect("PQ server accept");
    }
    assert!(
        pq_warns.lock().expect("lock").is_empty(),
        "ProxyConnector PQ handshake must not emit WARN: {:?}",
        pq_warns.lock().expect("lock")
    );
}

/// `require_fips` rejects non-FIPS providers and `is_post_quantum_kx_group`
/// classifies all PQ/hybrid and classical groups accurately.
#[test]
fn fips_guard_and_kx_group_classification() {
    let provider = default_crypto_provider();
    if !provider.fips() {
        assert_eq!(
            require_fips(&provider).unwrap_err(),
            TlsPolicyError::FipsModeRequired
        );
    } else {
        assert!(require_fips(&provider).is_ok());
    }

    for pq in [
        NamedGroup::X25519MLKEM768,
        NamedGroup::secp256r1MLKEM768,
        NamedGroup::MLKEM768,
        NamedGroup::MLKEM1024,
    ] {
        assert!(is_post_quantum_kx_group(pq), "{pq:?} must be PQ");
    }
    for classical in [
        NamedGroup::X25519,
        NamedGroup::secp256r1,
        NamedGroup::secp384r1,
        NamedGroup::secp521r1,
    ] {
        assert!(
            !is_post_quantum_kx_group(classical),
            "{classical:?} must not be PQ"
        );
    }
}
