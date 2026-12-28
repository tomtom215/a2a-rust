// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The three ways [`ProxyConnector`] connects, on real sockets: direct, to a
//! forward proxy, and through a `CONNECT` tunnel with TLS inside it. The
//! client's and the server's end-to-end tests drive the same paths through
//! their own clients (`a2a-protocol-client/tests/proxy_and_cert_env.rs`,
//! `a2a-protocol-server/tests/outbound_proxy_and_roots.rs`,
//! `a2a-protocol-server/tests/telemetry_export/proxy.rs`).

use std::future::poll_fn;

use hyper::rt::ReadBuf;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};

use hyper_util::client::legacy::connect::dns::GaiResolver;

use super::tests::{rules, system_tcp, tls_pair, uri};
use super::*;

/// Writes `ping`, shuts the write half, and reads until `pong` or the end.
async fn ping(conn: Conn) -> Vec<u8> {
    let mut conn = std::pin::pin!(conn);
    let sent = poll_fn(|cx| conn.as_mut().poll_write(cx, b"ping"))
        .await
        .expect("write");
    assert_eq!(sent, 4, "poll_write must report the bytes it took");
    poll_fn(|cx| conn.as_mut().poll_flush(cx))
        .await
        .expect("flush");
    poll_fn(|cx| conn.as_mut().poll_shutdown(cx))
        .await
        .expect("shutdown");
    let mut reply = Vec::new();
    while reply.len() < 4 {
        let mut chunk = [0_u8; 4];
        let mut buf = ReadBuf::new(&mut chunk);
        poll_fn(|cx| conn.as_mut().poll_read(cx, buf.unfilled()))
            .await
            .expect("read");
        if buf.filled().is_empty() {
            break;
        }
        reply.extend_from_slice(buf.filled());
    }
    reply
}

/// One request and its reply across a `Conn` to a real socket, to the
/// destination (`proxied` false) or to a forward proxy (`proxied` true).
///
/// The peer reads the request to its end before it answers, and reaches the
/// end only when the client shuts its write half. So the reply arrives only if
/// `poll_write` put the bytes on the socket and said how many, `poll_shutdown`
/// closed the write half, and `poll_read` handed back what the peer sent.
async fn request_and_reply(proxied: bool) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("address").port();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept");
        let mut request = Vec::new();
        socket
            .read_to_end(&mut request)
            .await
            .expect("read the request to its end");
        socket.write_all(b"pong").await.expect("reply");
        request
    });

    let proxy = format!("http://127.0.0.1:{port}");
    let pairs = if proxied {
        vec![("HTTP_PROXY", proxy.as_str())]
    } else {
        vec![]
    };
    let destination = if proxied {
        "http://collector.invalid:4318".to_owned()
    } else {
        proxy.clone()
    };
    let mut connector = ProxyConnector::new(tls_pair().1, rules(&pairs), system_tcp());
    let conn = connector.call(uri(&destination)).await.expect("connect");
    assert_eq!(matches!(conn, Conn::Forwarded { .. }), proxied);
    assert_eq!(conn.connected().is_proxied(), proxied, "absolute URI asked");
    assert_eq!(ping(conn).await, b"pong");
    assert_eq!(server.await.expect("server"), b"ping");
}

#[tokio::test]
async fn a_direct_connection_carries_a_request_and_its_reply() {
    tokio::time::timeout(std::time::Duration::from_secs(10), request_and_reply(false))
        .await
        .expect("the request and its reply crossed within 10 s");
}

#[tokio::test]
async fn a_connection_to_a_forward_proxy_carries_a_request_and_its_reply() {
    tokio::time::timeout(std::time::Duration::from_secs(10), request_and_reply(true))
        .await
        .expect("the request and its reply crossed within 10 s");
}

/// A `CONNECT` proxy on loopback for one connection, which opens the tunnel to
/// `127.0.0.1:target_port` whatever host it is asked for; its port, and the
/// request head it was sent.
async fn connect_proxy(target_port: u16) -> (u16, tokio::task::JoinHandle<Vec<String>>) {
    let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = proxy.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        let (tcp, _) = proxy.accept().await.unwrap();
        let mut tcp = BufReader::new(tcp);
        let mut head = Vec::new();
        loop {
            let mut line = String::new();
            tcp.read_line(&mut line).await.unwrap();
            if line == "\r\n" || line.is_empty() {
                break;
            }
            head.push(line.trim_end().to_owned());
        }
        let mut upstream = tokio::net::TcpStream::connect(("127.0.0.1", target_port))
            .await
            .unwrap();
        let mut client = tcp.into_inner();
        client
            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .await
            .unwrap();
        let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
        head
    });
    (port, task)
}

/// A connector whose rules send `https://` (loopback included) through `proxy`.
fn through(tls: rustls::ClientConfig, proxy: &str) -> ProxyConnector<GaiResolver> {
    ProxyConnector::new(
        tls,
        rules(&[
            ("HTTPS_PROXY", proxy),
            // `localhost` is exempt by default (audit NEW-b-2).
            ("A2A_PROXY_LOOPBACK", "1"),
        ]),
        system_tcp(),
    )
}

/// An `https://` destination through an `http://` proxy: the proxy is asked to
/// `CONNECT` to the destination's host and port, with the credentials from
/// the proxy URL, and the TLS handshake inside the tunnel verifies the
/// destination's certificate, not the proxy's.
#[tokio::test]
async fn an_https_destination_is_tunnelled_with_tls_inside() {
    let (server_tls, client_tls, _) = tls_pair();
    let target = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target_port = target.local_addr().unwrap().port();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_tls));
    let destination = tokio::spawn(async move {
        let (tcp, _) = target.accept().await.unwrap();
        let mut tls = acceptor
            .accept(tcp)
            .await
            .expect("handshake inside the tunnel");
        let mut request = Vec::new();
        tls.read_to_end(&mut request).await.unwrap();
        tls.write_all(b"pong").await.unwrap();
        tls.shutdown().await.unwrap();
        request
    });
    let (proxy_port, proxy) = connect_proxy(target_port).await;

    let mut connector = through(
        client_tls,
        &format!("http://user:secret@127.0.0.1:{proxy_port}"),
    );
    let conn = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        connector.call(uri(&format!("https://localhost:{target_port}/"))),
    )
    .await
    .expect("within 10 s")
    .expect("tunnelled");
    assert!(matches!(
        conn,
        Conn::Stream {
            inner: hyper_rustls::MaybeHttpsStream::Https(_)
        }
    ));
    assert!(!conn.connected().is_proxied(), "a tunnel takes origin-form");
    assert_eq!(ping(conn).await, b"pong");
    assert_eq!(destination.await.unwrap(), b"ping");
    let head = proxy.await.unwrap();
    assert_eq!(
        head[0],
        format!("CONNECT localhost:{target_port} HTTP/1.1"),
        "{head:?}"
    );
    // base64("user:secret")
    assert!(
        head.iter()
            .any(|h| h.eq_ignore_ascii_case("proxy-authorization: Basic dXNlcjpzZWNyZXQ=")),
        "{head:?}"
    );
}

/// A tunnel to a destination whose certificate the configuration does not
/// trust fails: going through a proxy verifies the destination as a direct
/// connection does.
#[tokio::test]
async fn a_tunnelled_destination_is_verified() {
    let (server_tls, _, _) = tls_pair();
    let (_, other_ca_client, _) = tls_pair();
    let target = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target_port = target.local_addr().unwrap().port();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_tls));
    tokio::spawn(async move {
        let (tcp, _) = target.accept().await.unwrap();
        let _ = acceptor.accept(tcp).await;
    });
    let (proxy_port, proxy) = connect_proxy(target_port).await;
    let mut connector = through(other_ca_client, &format!("http://127.0.0.1:{proxy_port}"));
    let refused = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        connector.call(uri(&format!("https://localhost:{target_port}/"))),
    )
    .await
    .expect("within 10 s");
    let Err(err) = refused else {
        panic!("an untrusted certificate through a tunnel was accepted");
    };
    let chain = format!("{err:?}");
    assert!(chain.contains("InvalidCertificate"), "{chain}");
    let head = proxy.await.unwrap();
    assert!(head[0].starts_with("CONNECT localhost:"), "{head:?}");
}

/// Uppercase and mixed-case `HTTPS://` destinations through an `http://` proxy
/// MUST still open a `CONNECT` tunnel with TLS inside — never silently
/// downgrade to a plaintext forwarded connection.
#[tokio::test]
async fn an_uppercase_https_destination_is_tunnelled_with_tls_inside() {
    for scheme in ["HTTPS", "HtTpS"] {
        let (server_tls, client_tls, _) = tls_pair();
        let target = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target_port = target.local_addr().unwrap().port();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_tls));
        let destination = tokio::spawn(async move {
            let (tcp, _) = target.accept().await.unwrap();
            let mut tls = acceptor
                .accept(tcp)
                .await
                .expect("TLS handshake inside the tunnel");
            let mut request = Vec::new();
            tls.read_to_end(&mut request).await.unwrap();
            tls.write_all(b"pong").await.unwrap();
            tls.shutdown().await.unwrap();
            request
        });
        let (proxy_port, proxy) = connect_proxy(target_port).await;

        let mut connector = through(client_tls, &format!("http://127.0.0.1:{proxy_port}"));
        let conn = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            connector.call(uri(&format!("{scheme}://localhost:{target_port}/"))),
        )
        .await
        .expect("within 10 s")
        .expect("tunnelled");
        assert!(
            matches!(
                conn,
                Conn::Stream {
                    inner: hyper_rustls::MaybeHttpsStream::Https(_)
                }
            ),
            "{scheme}:// through proxy must negotiate TLS, not downgrade to plaintext"
        );
        assert!(
            !conn.connected().is_proxied(),
            "{scheme}: tunnelled, not forwarded"
        );
        assert_eq!(ping(conn).await, b"pong");
        assert_eq!(destination.await.unwrap(), b"ping");
        let head = proxy.await.unwrap();
        assert_eq!(
            head[0],
            format!("CONNECT localhost:{target_port} HTTP/1.1"),
            "{head:?}"
        );
    }
}
