// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A retry hint is not proof that the work was not accepted (2026-11-28
//! review). A relay passes the start to a real server, waits until the child
//! has run, and answers the client in its place with a `429` or a `503`
//! naming a delay, or with a JSON-RPC error carrying a `RetryInfo` detail:
//! what a gateway sends when its upstream reset after it forwarded the
//! request, or a peer whose executor raised a rate-limit error after it
//! stored the task. Each says "try later", none says "nothing was done".
//! So the grant stays reserved, the record open, and a retrying client does
//! not send a start that is not idempotent again.
//!
//! What still proves it is a refusal this SDK's server marks as made before
//! any work (`a2a_protocol_extensions::acceptance`): its rate limiter's refusal
//! returns the grant and settles the record `not_started`.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use a2a_protocol_client::delegation::{Delegation, DelegationOptions};
use a2a_protocol_client::error::ClientError;
use a2a_protocol_client::{ClientBuilder, RetryPolicy};
use a2a_protocol_extensions::budget::{Budget, BudgetHandle};
use a2a_protocol_extensions::delegation_journal::DelegationJournal;
use a2a_protocol_server::rate_limit::{RateLimitConfig, RateLimitInterceptor};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::harness::{Probe, RUNS, client_for, job, serve, serve_built};
use super::refused_after_forwarding::{replying, start_with};

const TOO_MANY_REQUESTS: &[u8] = b"HTTP/1.1 429 Too Many Requests\r\nretry-after: 1\r\n\
content-length: 0\r\nconnection: close\r\n\r\n";

const UNAVAILABLE_WITH_DELAY: &[u8] = b"HTTP/1.1 503 Service Unavailable\r\nretry-after: 1\r\n\
content-length: 0\r\nconnection: close\r\n\r\n";

/// A JSON-RPC error with a `RetryInfo` detail, as a peer's executor might
/// raise it after the task was stored.
fn peer_retry_info() -> &'static [u8] {
    let body = r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32603,"message":"rate limited","data":[{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"1s"}]}}"#;
    let reply = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
         connection: close\r\n\r\n{body}",
        body.len()
    );
    Box::leak(reply.into_bytes().into_boxed_slice())
}

/// A relay to `upstream` that passes each request on, reads the server's
/// whole answer to a unary call (the task is stored and ran), and answers
/// the client with `reply` in its place.
async fn replying_after_the_answer(upstream: SocketAddr, reply: &'static [u8]) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let server = TcpStream::connect(upstream).await.expect("upstream");
            tokio::spawn(async move {
                let (mut cr, mut cw) = client.into_split();
                let (mut sr, mut sw) = server.into_split();
                let up = tokio::spawn(async move { tokio::io::copy(&mut cr, &mut sw).await });
                let mut seen = Vec::new();
                let mut buf = [0u8; 4096];
                while !seen.windows(8).any(|w| w == b"\"result\"") {
                    match sr.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => seen.extend_from_slice(&buf[..n]),
                    }
                }
                let _ = cw.write_all(reply).await;
                let _ = cw.shutdown().await;
                up.abort();
            });
        }
    });
    addr
}

#[tokio::test]
async fn a_429_after_the_child_ran_keeps_the_grant_and_the_record() {
    let err = start_with(client_for(replying(serve().await, TOO_MANY_REQUESTS).await)).await;
    assert!(
        matches!(err, ClientError::UnexpectedStatus { status: 429, .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_503_naming_a_delay_after_the_child_ran_keeps_the_grant_and_the_record() {
    let err = start_with(client_for(
        replying(serve().await, UNAVAILABLE_WITH_DELAY).await,
    ))
    .await;
    assert!(
        matches!(
            err,
            ClientError::UnexpectedStatus {
                status: 503,
                retry_after: Some(_),
                ..
            }
        ),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_retry_info_after_the_child_ran_keeps_the_grant_and_the_record() {
    let err = start_with(client_for(replying(serve().await, peer_retry_info()).await)).await;
    assert!(
        matches!(&err, ClientError::Protocol(e) if e.retry_after().is_some()),
        "{err:?}"
    );
}

/// A client that retries does not send a call that is not idempotent again
/// on a `429`: the send carries no key the agent honours, so a second send
/// would run the work twice.
#[tokio::test]
async fn a_retrying_client_does_not_resend_a_send_after_a_429() {
    let client = ClientBuilder::new(format!(
        "http://{}",
        replying_after_the_answer(serve().await, TOO_MANY_REQUESTS).await
    ))
    .with_retry_policy(RetryPolicy::default().with_max_retries(2))
    .build()
    .expect("client");
    let text = format!("count:{}", uuid::Uuid::new_v4());
    let err = client
        .send_message(job(&text))
        .await
        .expect_err("the relay answered 429");
    assert!(
        matches!(err, ClientError::UnexpectedStatus { status: 429, .. }),
        "{err:?}"
    );
    assert_eq!(
        RUNS.lock().unwrap().get(&text),
        Some(&1),
        "the work ran once: a 429 is not proof it was not done"
    );
}

/// The rate limiter of this SDK's server refuses before any work, and says
/// so: the grant comes back and the record is settled `not_started`.
#[tokio::test]
async fn this_servers_rate_limit_refusal_returns_the_grant_and_settles_the_record() {
    let limiter = RateLimitInterceptor::new(
        RateLimitConfig::default()
            .with_requests_per_window(1)
            .with_window(Duration::from_secs(300)),
    )
    .expect("limiter");
    let client = client_for(serve_built(|b| b.with_interceptor(limiter)).await);
    let first = format!("count:{}", uuid::Uuid::new_v4());
    client
        .send_message(job(&first))
        .await
        .expect("the first call is admitted");

    let journal = Probe::new(false);
    let parent = BudgetHandle::start(&Budget::new().with_meter("tokens", 100).unwrap());
    let grant = parent
        .grant(&Budget::new().with_meter("tokens", 40).unwrap())
        .unwrap();
    let text = format!("count:{}", uuid::Uuid::new_v4());
    let err = Delegation::start_with(
        client,
        job(&text),
        DelegationOptions::new().with_budget(grant).with_journal(
            Arc::clone(&journal) as Arc<dyn DelegationJournal>,
            "sup",
            "worker",
        ),
    )
    .await
    .expect_err("the limiter refused");
    assert!(err.proves_not_accepted(), "{err:?}");
    assert_eq!(RUNS.lock().unwrap().get(&text), None, "no child");
    assert_eq!(parent.remaining("tokens"), Some(100), "the grant came back");
    assert!(journal.open("sup").await.expect("open").is_empty());
    let settled = journal.settled.lock().unwrap().clone();
    assert!(
        matches!(settled.as_slice(), [(_, label)] if label == "not_started"),
        "{settled:?}"
    );
}
