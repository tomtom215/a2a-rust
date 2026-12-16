// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The audit trail of a steering message (ADR 0036): who sent what to which
//! task, and where it went.

#![allow(deprecated)]

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use a2a_audit::audit::record::{AuditRecord, kind};
use a2a_audit::audit::{AuditLog, InMemoryAuditStore};
use a2a_protocol_extensions::steering::{STEERING_EXTENSION_URI, STEERING_METADATA_KEY};
use a2a_protocol_server::dispatch::RestDispatcher;
use a2a_protocol_server::serve::Server;
use a2a_protocol_server::streaming::EventQueueWriter;
use a2a_protocol_server::{
    AgentExecutor, BearerTokenAuthInterceptor, EventEmitter, RequestContext, RequestHandlerBuilder,
    SteeringConfig,
};
use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::task::TaskState;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use serde_json::{Value, json};

const GUARD: Duration = Duration::from_secs(20);

#[derive(Default)]
struct Shared {
    started: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

struct BlockingWorker(Arc<Shared>);

impl AgentExecutor for BlockingWorker {
    fn execute<'a>(
        &'a self,
        ctx: &'a RequestContext,
        queue: &'a dyn EventQueueWriter,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        let shared = Arc::clone(&self.0);
        Box::pin(async move {
            let emit = EventEmitter::new(ctx, queue);
            emit.status(TaskState::Working).await?;
            shared.started.notify_one();
            tokio::select! {
                () = shared.release.notified() => {}
                () = ctx.cancellation_token.cancelled() => return Ok(()),
            }
            emit.status(TaskState::Completed).await
        })
    }
}

async fn http_post(
    addr: SocketAddr,
    path: &str,
    body: &Value,
    headers: &[(&str, &str)],
) -> (u16, Value) {
    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let io = hyper_util::rt::TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.unwrap();
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut req = hyper::Request::post(path)
        .header("host", addr.to_string())
        .header("a2a-version", "1.0")
        .header("content-type", "application/json");
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let bytes = serde_json::to_vec(body).unwrap();
    let resp = sender
        .send_request(req.body(Full::new(Bytes::from(bytes))).unwrap())
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let raw = resp.into_body().collect().await.unwrap().to_bytes();
    let val = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    (status, val)
}

fn steering_message(task_id: &str, text: &str) -> Value {
    json!({
        "messageId": uuid::Uuid::new_v4().to_string(),
        "role": "ROLE_USER",
        "taskId": task_id,
        "parts": [{ "text": text }],
        "extensions": [STEERING_EXTENSION_URI],
        "metadata": { STEERING_METADATA_KEY: { "mode": "steer" } }
    })
}

async fn steered_records(log: &AuditLog, want: usize) -> Vec<AuditRecord> {
    let deadline = std::time::Instant::now() + GUARD;
    loop {
        let records: Vec<AuditRecord> = log
            .export("")
            .await
            .unwrap()
            .into_iter()
            .filter(|r| r.kind == kind::STEERED)
            .collect();
        if records.len() >= want || std::time::Instant::now() > deadline {
            return records;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Who steered which task, with what (by digest), and where it went.
#[tokio::test]
async fn a_delivery_is_recorded_with_who_sent_what_to_which_task() {
    let shared = Arc::new(Shared::default());
    let log = Arc::new(AuditLog::new(Arc::new(InMemoryAuditStore::new())));
    let handler = Arc::new(
        RequestHandlerBuilder::new(BlockingWorker(Arc::clone(&shared)))
            .without_agent_card()
            .with_interceptor(BearerTokenAuthInterceptor::with_labelled_tokens([(
                "alice-token",
                "alice",
            )]))
            .with_audit(Arc::clone(&log))
            .with_steering(SteeringConfig::new().with_inbox_capacity(1))
            .build()
            .unwrap(),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = Server::from_listener(listener);
    tokio::spawn(async move {
        let _ = server
            .serve_with_shutdown(RestDispatcher::new(handler), std::future::pending())
            .await;
    });

    let auth = [("authorization", "Bearer alice-token")];
    let start_body = json!({
        "message": {
            "messageId": "start-1",
            "role": "ROLE_USER",
            "parts": [{ "text": "block" }]
        },
        "configuration": { "returnImmediately": true }
    });
    let (status, resp) = http_post(addr, "/message:send", &start_body, &auth).await;
    assert_eq!(status, 200, "{resp}");
    let task = resp["task"]["id"].as_str().unwrap().to_owned();
    tokio::time::timeout(GUARD, shared.started.notified())
        .await
        .expect("worker started");

    let secret = "the account number is 12345678";
    let message = steering_message(&task, secret);
    let message_id = message["messageId"].as_str().unwrap().to_owned();
    let (status, _) = http_post(addr, "/message:send", &json!({ "message": message }), &auth).await;
    assert_eq!(status, 200);

    // The second finds the inbox full: refused, so not recorded.
    let second = steering_message(&task, "refused");
    let (status, _) = http_post(addr, "/message:send", &json!({ "message": second }), &auth).await;
    assert_eq!(status, 503);

    let records = steered_records(&log, 1).await;
    assert_eq!(records.len(), 1, "one delivery, one record: {records:?}");
    let record = &records[0];
    assert_eq!(record.task_id.as_deref(), Some(task.as_str()));
    assert_eq!(record.message_id.as_deref(), Some(message_id.as_str()));
    assert_eq!(record.actor.as_ref().unwrap().subject, "bearer:alice");
    assert_eq!(record.detail["delivery"], "inbox");
    assert!(
        record.digests["message"].starts_with("sha256:"),
        "{:?}",
        record.digests
    );
    let wire = serde_json::to_string(record).unwrap();
    assert!(
        !wire.contains(secret),
        "content is recorded by digest only: {wire}"
    );
    shared.release.notify_one();
}
