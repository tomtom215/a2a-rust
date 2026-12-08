// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! D-1, revised 2026-11-28: a refusal that arrives after the request was
//! forwarded and the child made. A relay passes the start to a real server,
//! waits until the child has run, and answers the client in its place with
//! a gateway's `403`, or with the JSON-RPC `InvalidParams` error a peer
//! answers when its executor fails after the task was stored (the Python
//! `a2a-sdk` maps the executor's `A2AError` to its code). Neither says the
//! child does not exist, so the grant stays reserved and the record open.
//! Before, each was taken for a refusal: the grant was refunded and the
//! record settled `not_started`, with a child running.

use std::net::SocketAddr;
use std::sync::Arc;

use a2a_protocol_client::delegation::{Delegation, DelegationOptions};
use a2a_protocol_client::error::ClientError;
use a2a_protocol_extensions::budget::{Budget, BudgetHandle};
use a2a_protocol_extensions::delegation_journal::{DelegationJournal, InMemoryDelegationJournal};
use tokio::net::{TcpListener, TcpStream};

use super::harness::{RUNS, client_for, job, serve};
use super::substituted_503::substitute;

const GATEWAY_403: &[u8] =
    b"HTTP/1.1 403 Forbidden\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";

const PEER_INVALID_PARAMS: &[u8] = b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
content-length: 78\r\nconnection: close\r\n\r\n\
{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32602,\"message\":\"Invalid params\"}}";

/// A relay to `upstream` that answers each request with `reply` once the
/// child has run.
pub(super) async fn replying(upstream: SocketAddr, reply: &'static [u8]) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let server = TcpStream::connect(upstream).await.expect("upstream");
            tokio::spawn(substitute(client, server, reply));
        }
    });
    addr
}

/// Starts a budgeted, journaled delegation through a relay answering
/// `reply`; the error, and checks that one child ran, the grant stayed
/// reserved and the record open.
async fn start_through(reply: &'static [u8]) -> ClientError {
    start_with(client_for(replying(serve().await, reply).await)).await
}

/// [`start_through`] with a client of the caller's: its relay is the caller's
/// too.
pub(super) async fn start_with(client: Arc<a2a_protocol_client::A2aClient>) -> ClientError {
    let journal: Arc<dyn DelegationJournal> = Arc::new(InMemoryDelegationJournal::new());
    let parent = BudgetHandle::start(&Budget::new().with_meter("tokens", 100).unwrap());
    let grant = parent
        .grant(&Budget::new().with_meter("tokens", 40).unwrap())
        .unwrap();
    let text = format!("count:{}", uuid::Uuid::new_v4());
    let err = Delegation::start_with(
        client,
        job(&text),
        DelegationOptions::new().with_budget(grant).with_journal(
            Arc::clone(&journal),
            "sup",
            "worker",
        ),
    )
    .await
    .expect_err("the relay refused");
    assert_eq!(
        RUNS.lock().unwrap().get(&text),
        Some(&1),
        "one child, which ran"
    );
    assert_eq!(
        parent.remaining("tokens"),
        Some(60),
        "{err}: the grant stays reserved"
    );
    let open = journal.open("sup").await.expect("open");
    assert_eq!(open.len(), 1, "{err}: the record stays open: {open:?}");
    assert!(open[0].outcome.is_none(), "{:?}", open[0].outcome);
    err
}

#[tokio::test]
async fn a_gateways_403_after_the_child_ran_keeps_the_grant_and_the_record() {
    let err = start_through(GATEWAY_403).await;
    assert!(
        matches!(err, ClientError::UnexpectedStatus { status: 403, .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_peers_invalid_params_after_the_child_ran_keeps_the_grant_and_the_record() {
    let err = start_through(PEER_INVALID_PARAMS).await;
    assert!(
        matches!(&err, ClientError::Protocol(e)
            if e.code == a2a_protocol_types::ErrorCode::InvalidParams),
        "{err:?}"
    );
}
