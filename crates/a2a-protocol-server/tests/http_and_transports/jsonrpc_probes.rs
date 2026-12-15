// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! `JsonRpcDispatcher` answers `GET /health`, `GET /ready` and, with load
//! reporting, `GET /load`, as `RestDispatcher` does (DEC-11, plan DVX-06,
//! devex audit item 8). Until 2026-11-29 it answered none of them, and the
//! book told the reader to route the paths in front of it. JSON-RPC is
//! `POST` on the base path, so the probes and the calls do not collide.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use a2a_protocol_server::RequestHandler;
use a2a_protocol_server::agent_executor;
use a2a_protocol_server::builder::RequestHandlerBuilder;
use a2a_protocol_server::dispatch::JsonRpcDispatcher;
use a2a_protocol_server::serve::Server;
use a2a_protocol_server::store::{InMemoryTaskStore, TaskStore};
use a2a_protocol_types::error::{A2aError, A2aResult};
use a2a_protocol_types::params::ListTasksParams;
use a2a_protocol_types::responses::TaskListResponse;
use a2a_protocol_types::task::{Task, TaskId};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Exec;
agent_executor!(Exec, |_ctx, _q| async { Ok(()) });

/// A store that reports itself unhealthy, as a database that is gone does.
struct Unhealthy(InMemoryTaskStore);

type Fut<'a, T> = Pin<Box<dyn Future<Output = A2aResult<T>> + Send + 'a>>;

impl a2a_protocol_server::store::TaskRepository for Unhealthy {
    fn save<'a>(&'a self, task: &'a Task) -> Fut<'a, ()> {
        self.0.save(task)
    }
    fn get<'a>(&'a self, id: &'a TaskId) -> Fut<'a, Option<Task>> {
        self.0.get(id)
    }
    fn list<'a>(&'a self, p: &'a ListTasksParams) -> Fut<'a, TaskListResponse> {
        self.0.list(p)
    }
    fn insert_if_absent<'a>(&'a self, task: &'a Task) -> Fut<'a, bool> {
        self.0.insert_if_absent(task)
    }
    fn delete<'a>(&'a self, id: &'a TaskId) -> Fut<'a, ()> {
        self.0.delete(id)
    }
    fn health(&self) -> Fut<'_, ()> {
        Box::pin(async { Err(A2aError::unavailable("connection refused to db.internal")) })
    }
}

impl a2a_protocol_server::store::TaskStore for Unhealthy {}

fn handler(store: impl TaskStore, load: bool) -> Arc<RequestHandler> {
    let builder = RequestHandlerBuilder::new(Exec)
        .without_agent_card()
        .with_task_store(store);
    let builder = if load {
        builder.with_load_reporting()
    } else {
        builder
    };
    Arc::new(builder.build().expect("handler"))
}

async fn serve(handler: Arc<RequestHandler>) -> u16 {
    let server = Server::bind("127.0.0.1:0").await.expect("bind");
    let port = server.local_addr().expect("addr").port();
    tokio::spawn(
        server.serve_with_shutdown(JsonRpcDispatcher::new(handler), std::future::pending()),
    );
    port
}

/// The status and the body of one request.
async fn request(port: u16, method: &str, path: &str, body: &str) -> (u16, String) {
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect");
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
         Content-Type: application/json\r\nA2A-Version: 1.0\r\n\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).await.expect("write");
    let mut out = String::new();
    s.read_to_string(&mut out).await.expect("read");
    let status = out
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    (status, out)
}

#[tokio::test]
async fn health_is_a_constant_and_ready_follows_the_store() {
    let port = serve(handler(Unhealthy(InMemoryTaskStore::new()), false)).await;
    let (status, body) = request(port, "GET", "/health", "").await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#"{"status":"ok"}"#), "{body}");
    let (status, body) = request(port, "GET", "/ready", "").await;
    assert_eq!(status, 503, "{body}");
    assert!(body.contains("not_ready"), "{body}");
    assert!(
        !body.contains("db.internal"),
        "the store's message is not echoed: {body}"
    );

    let port = serve(handler(InMemoryTaskStore::new(), false)).await;
    let (status, body) = request(port, "GET", "/ready", "").await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""ready""#), "{body}");
}

#[tokio::test]
async fn ready_answers_draining_after_begin_draining() {
    let h = handler(InMemoryTaskStore::new(), false);
    let port = serve(Arc::clone(&h)).await;
    h.begin_draining();
    let (status, body) = request(port, "GET", "/ready", "").await;
    assert_eq!(status, 503, "{body}");
    assert!(body.contains("draining"), "{body}");
}

#[tokio::test]
async fn load_is_served_only_with_load_reporting() {
    let port = serve(handler(InMemoryTaskStore::new(), true)).await;
    let (status, body) = request(port, "GET", "/load", "").await;
    assert_eq!(status, 200, "{body}");
    let port = serve(handler(InMemoryTaskStore::new(), false)).await;
    // No route: the request goes on to JSON-RPC, which answers its errors
    // in an HTTP 200, as it does for any other request it cannot take.
    let (_, body) = request(port, "GET", "/load", "").await;
    assert!(
        body.contains(r#""jsonrpc":"2.0""#) && body.contains(r#""error""#),
        "no load route without load reporting: {body}"
    );
}

/// The calls are where they were: a `POST` to the base path is JSON-RPC.
#[tokio::test]
async fn a_post_to_the_base_path_is_still_json_rpc() {
    let port = serve(handler(InMemoryTaskStore::new(), false)).await;
    let call = r#"{"jsonrpc":"2.0","id":1,"method":"GetTask","params":{"id":"absent"}}"#;
    let (status, body) = request(port, "POST", "/", call).await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""jsonrpc":"2.0""#), "{body}");
    assert!(body.contains("-32001"), "TaskNotFound: {body}");
}
