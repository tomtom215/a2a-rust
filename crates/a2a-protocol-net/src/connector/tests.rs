// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! [`Conn`]'s reads and writes and [`ProxyConnector`]'s warning. Until 0.16.0
//! the client (`proxy_conn_tests.rs`, from the incremental mutation run on
//! pull request #184) and the server (`net/proxy/tests.rs`) each tested their
//! own copy.

use std::future::poll_fn;
use std::task::{Context, Poll, Waker};

use tokio::io::AsyncReadExt as _;

use super::*;
use crate::proxy::matcher_from;

pub(super) fn uri(s: &str) -> http::Uri {
    s.parse().expect("a URI")
}

/// A TCP connector on the system resolver.
pub(super) fn system_tcp() -> HttpConnector {
    HttpConnector::new()
}

/// The rules an environment holding only `pairs` gives.
pub(super) fn rules(pairs: &[(&str, &str)]) -> Arc<Matcher> {
    let pairs: Vec<(String, String)> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    Arc::new(matcher_from(&move |name: &str| {
        pairs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    }))
}

/// A server config presenting a `localhost` certificate from a throwaway CA,
/// a client config that trusts that CA, and the CA as DER.
pub fn tls_pair() -> (
    rustls::ServerConfig,
    rustls::ClientConfig,
    rustls_pki_types::CertificateDer<'static>,
) {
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

    let provider = crate::roots::ring_provider();
    let server = rustls::ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_no_client_auth()
        .with_single_cert(
            vec![server_cert.der().clone()],
            rustls_pki_types::PrivateKeyDer::try_from(server_key.serialize_der()).expect("key"),
        )
        .expect("server config");
    let mut roots = rustls::RootCertStore::empty();
    roots.add(ca_cert.der().clone()).expect("root");
    (
        server,
        crate::roots::config_with_roots(roots),
        ca_cert.der().clone(),
    )
}

/// A connection shut down is closed to its peer, which reads its end, while
/// the connection itself is still held.
#[tokio::test]
async fn a_connection_shut_down_is_closed_to_its_peer() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tcp = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (mut peer, _) = listener.accept().await.unwrap();
    let mut conn = Conn::Forwarded {
        inner: TokioIo::new(tcp),
    };
    poll_fn(|cx| Pin::new(&mut conn).poll_shutdown(cx))
        .await
        .unwrap();
    let mut byte = [0u8; 1];
    let read = tokio::time::timeout(std::time::Duration::from_secs(2), peer.read(&mut byte))
        .await
        .expect("the peer sees the close")
        .unwrap();
    assert_eq!(read, 0, "end of stream");
    drop(conn);
}

/// What rustls has taken but not yet sent is sent by a flush: a TLS write
/// that met a full socket returns with records still buffered, and only
/// `poll_flush` writes them. The writes run with a waker that never wakes,
/// until the socket is full and nothing more is taken; then the peer reads,
/// and must receive every byte that was taken.
#[tokio::test]
async fn a_flush_sends_what_tls_still_holds() {
    let (server, client, _) = tls_pair();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (start, started) = tokio::sync::oneshot::channel::<usize>();
    let reader = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut tls = tokio_rustls::TlsAcceptor::from(Arc::new(server))
            .accept(tcp)
            .await
            .unwrap();
        // Nothing is read until the writer has filled the socket.
        let expected = started.await.unwrap();
        let mut got = vec![0u8; expected];
        tokio::time::timeout(std::time::Duration::from_secs(5), tls.read_exact(&mut got))
            .await
            .map(|r| r.map(|_| expected))
    });

    let tcp = TcpStream::connect(addr).await.unwrap();
    let tls = tokio_rustls::TlsConnector::from(Arc::new(client))
        .connect(
            rustls_pki_types::ServerName::try_from("localhost").unwrap(),
            TokioIo::new(TokioIo::new(tcp)),
        )
        .await
        .unwrap();
    let mut conn = Conn::Stream {
        inner: hyper_rustls::MaybeHttpsStream::Https(TokioIo::new(tls)),
    };

    let chunk = vec![7u8; 64 * 1024];
    let mut taken = 0usize;
    let mut cx = Context::from_waker(Waker::noop());
    while let Poll::Ready(n) = Pin::new(&mut conn).poll_write(&mut cx, &chunk) {
        taken += n.unwrap();
        assert!(taken < 1 << 30, "the socket never filled");
    }
    start.send(taken).unwrap();
    poll_fn(|cx| Pin::new(&mut conn).poll_flush(cx))
        .await
        .unwrap();
    let received = reader.await.unwrap();
    assert!(
        matches!(received, Ok(Ok(n)) if n == taken),
        "{taken} bytes taken; the peer read {received:?}"
    );
}

/// `poll_flush` must not say "done" while bytes the socket has not taken are
/// still inside the TLS layer. The peer completes the handshake and then never
/// reads, so the socket fills, `poll_write` reports `Pending`, and some
/// ciphertext is still unsent; a flush that answers `Ready` at once would let
/// a caller go on believing a request had left the process.
#[tokio::test]
async fn flush_waits_for_the_tls_bytes_the_socket_has_not_taken() {
    let (server_tls, client_tls, _) = tls_pair();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("address").port();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_tls));
    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.expect("accept");
        let _held = acceptor.accept(tcp).await.expect("handshake");
        std::future::pending::<()>().await;
    });

    let mut connector = ProxyConnector::new(client_tls, rules(&[]), system_tcp());
    let conn = connector
        .call(uri(&format!("https://localhost:{port}")))
        .await
        .expect("connect");
    let mut conn = std::pin::pin!(conn);
    let mut cx = Context::from_waker(Waker::noop());

    let chunk = vec![0_u8; 64 * 1024];
    let mut full = false;
    for _ in 0..4_096 {
        match conn.as_mut().poll_write(&mut cx, &chunk) {
            Poll::Ready(written) => {
                written.expect("write");
            }
            Poll::Pending => {
                full = true;
                break;
            }
        }
    }
    assert!(full, "the socket never filled");
    assert!(
        conn.as_mut().poll_flush(&mut cx).is_pending(),
        "flush said done with TLS bytes still unsent"
    );
    server.abort();
}

/// What `tracing` recorded at `WARN` on this thread.
#[cfg(feature = "tracing")]
#[derive(Clone, Default)]
struct Warnings(Arc<std::sync::Mutex<Vec<String>>>);

#[cfg(feature = "tracing")]
impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Warnings {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        struct MessageText(String);
        impl tracing::field::Visit for MessageText {
            fn record_debug(&mut self, f: &tracing::field::Field, v: &dyn std::fmt::Debug) {
                if f.name() == "message" {
                    self.0 = format!("{v:?}");
                }
            }
        }
        if *event.metadata().level() == tracing::Level::WARN {
            let mut message = MessageText(String::new());
            event.record(&mut message);
            self.0.lock().expect("lock").push(message.0);
        }
    }
}

/// By default an unsupported proxy scheme fails closed with an error rather
/// than silently connecting directly.
#[tokio::test]
async fn an_unsupported_proxy_fails_closed_by_default() {
    let tls = crate::roots::config_with_roots(rustls::RootCertStore::empty());
    let mut connector = ProxyConnector::new(
        tls,
        rules(&[
            ("HTTPS_PROXY", "socks5://proxy:1080"),
            ("ALL_PROXY", "https://p:443"),
        ]),
        system_tcp(),
    );
    let err = connector
        .call(uri("https://agent.example/"))
        .await
        .err()
        .expect("unsupported proxy must fail closed");
    assert!(
        err.to_string().contains("socks5://"),
        "error should name the unsupported scheme: {err}"
    );
}

/// With opt-in `allow_direct_on_unsupported_proxy`, an unsupported proxy is
/// named when the first connection is made, and not again: the warning is for
/// the person who configured it, not one line per connection. The connector's
/// `Debug` says what it is.
#[cfg(feature = "tracing")]
#[test]
fn an_unsupported_proxy_is_named_on_the_first_connection_and_only_then() {
    use tracing_subscriber::layer::SubscriberExt as _;

    crate::test_tracing::install();
    let warnings = Warnings::default();
    let _guard =
        tracing::subscriber::set_default(tracing_subscriber::registry().with(warnings.clone()));
    let tls = crate::roots::config_with_roots(rustls::RootCertStore::empty());
    let mut connector = ProxyConnector::new(
        tls,
        rules(&[
            ("HTTPS_PROXY", "socks5://proxy:1080"),
            ("ALL_PROXY", "https://p:443"),
        ]),
        system_tcp(),
    )
    .allow_direct_on_unsupported_proxy();
    assert!(format!("{connector:?}").starts_with("ProxyConnector"));

    // The warning is said by `call` itself; the future is never polled, so
    // nothing connects.
    drop(connector.call(uri("http://c:4318")));
    let said = warnings.0.lock().expect("lock").clone();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("http://c:4318") && said[0].contains("`https://`"),
        "{said:?}"
    );

    drop(connector.call(uri("http://c:4318")));
    drop(connector.call(uri("https://agent.example/")));
    let said = warnings.0.lock().expect("lock").clone();
    assert_eq!(said.len(), 1, "said again: {said:?}");
}

#[tokio::test]
async fn unsupported_proxy_error_and_warning_redact_userinfo_and_query() {
    let secret_uri =
        uri("https://alice:supersecretpass@agent.example:8443/v1/rpc?api_key=sk_live_999&tok=xyz");

    // 1. Fail-closed error must redact userinfo and query string.
    let tls = crate::roots::config_with_roots(rustls::RootCertStore::empty());
    let mut connector = ProxyConnector::new(
        tls,
        rules(&[("HTTPS_PROXY", "socks5://proxy:1080")]),
        system_tcp(),
    );
    let err = connector
        .call(secret_uri.clone())
        .await
        .err()
        .expect("unsupported proxy must fail closed");
    let msg = err.to_string();
    assert!(
        msg.contains("https://agent.example:8443/v1/rpc"),
        "error should retain redacted host and path: {msg}"
    );
    for forbidden in [
        "alice",
        "supersecretpass",
        "api_key",
        "sk_live_999",
        "tok=xyz",
    ] {
        assert!(
            !msg.contains(forbidden),
            "error message leaked sensitive URI part `{forbidden}`: {msg}"
        );
    }

    // IPv6 literal with userinfo and query must preserve bracketed host:port without leaking secrets.
    let ipv6_secret = uri("https://bob:topsecret@[2001:db8::1]:8443/v1/rpc?token=secret_v6");
    let v6_err = connector
        .call(ipv6_secret)
        .await
        .err()
        .expect("unsupported proxy must fail closed for ipv6");
    let v6_msg = v6_err.to_string();
    assert!(
        v6_msg.contains("https://[2001:db8::1]:8443/v1/rpc"),
        "IPv6 redacted URI should preserve bracketed host and port: {v6_msg}"
    );
    for forbidden in ["bob", "topsecret", "secret_v6"] {
        assert!(
            !v6_msg.contains(forbidden),
            "IPv6 error leaked `{forbidden}`: {v6_msg}"
        );
    }

    // 2. Opt-in warning log must also redact userinfo and query string.
    #[cfg(feature = "tracing")]
    {
        use tracing_subscriber::layer::SubscriberExt as _;

        crate::test_tracing::install();
        let warnings = Warnings::default();
        let _guard =
            tracing::subscriber::set_default(tracing_subscriber::registry().with(warnings.clone()));
        let tls = crate::roots::config_with_roots(rustls::RootCertStore::empty());
        let mut fallback_connector = ProxyConnector::new(
            tls,
            rules(&[("HTTPS_PROXY", "socks5://proxy:1080")]),
            system_tcp(),
        )
        .allow_direct_on_unsupported_proxy();
        drop(fallback_connector.call(secret_uri));
        let said = warnings.0.lock().expect("lock").clone();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(
            said[0].contains("https://agent.example:8443/v1/rpc"),
            "warning should retain redacted host and path: {:?}",
            said[0]
        );
        for forbidden in [
            "alice",
            "supersecretpass",
            "api_key",
            "sk_live_999",
            "tok=xyz",
        ] {
            assert!(
                !said[0].contains(forbidden),
                "warning leaked sensitive URI part `{forbidden}`: {:?}",
                said[0]
            );
        }
    }
}
