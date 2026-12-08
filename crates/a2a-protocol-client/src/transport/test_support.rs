// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Test support shared by the transports and the token provider.

/// A server that answers every request with `status_line` after
/// `header_delay`, with a `content-length` it never honours: the headers
/// arrive late, the body never does, and the connection stays open.
pub async fn spawn_stalling_server(
    status_line: &'static str,
    header_delay: std::time::Duration,
) -> std::net::SocketAddr {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf).await;
                tokio::time::sleep(header_delay).await;
                let head = format!(
                    "{status_line}\r\ncontent-type: application/json\r\n\
                     content-length: 4096\r\n\r\n"
                );
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.read(&mut buf).await;
            });
        }
    });
    addr
}
