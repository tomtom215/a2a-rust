// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The gate's fixtures: the executor and store it serves with, the metric
//! reader and webhook it observes through, and the book's catalogue.

use std::collections::BTreeSet;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use a2a_protocol_sdk::server::store::InMemoryTaskStore;
use a2a_protocol_sdk::server::{EventEmitter, agent_executor};
use a2a_protocol_sdk::types::params::ListTasksParams;
use a2a_protocol_sdk::types::responses::TaskListResponse;
use a2a_protocol_sdk::types::{
    A2aError, A2aResult, Message, MessageRole, MessageSendParams, Part, Task, TaskId, TaskState,
};
use opentelemetry_sdk::metrics::ManualReader;
use opentelemetry_sdk::metrics::data::ResourceMetrics;
use opentelemetry_sdk::metrics::reader::MetricReader;
use opentelemetry_sdk::trace::SpanData;

/// What each executor run saw as its trace context, keyed by the message text
/// (which names the binding the call came in on).
pub static SEEN: Mutex<Vec<(String, Option<String>)>> = Mutex::new(Vec::new());

pub struct Recorder;

agent_executor!(Recorder, |ctx, queue| async {
    let text = ctx.message.text().unwrap_or_default().to_owned();
    let downstream = ctx.trace_context().map(|t| t.span_id().to_owned());
    SEEN.lock().expect("lock").push((text, downstream));
    let emit = EventEmitter::new(ctx, queue);
    emit.status(TaskState::Working).await?;
    emit.artifact("out", vec![Part::text("done")], None, Some(true))
        .await?;
    emit.status(TaskState::Completed).await
});

/// An in-memory store that refuses to persist any non-initial state of a task
/// in the context `persist-fail`, so the persistence-error path runs; answers
/// "not now" to the first such save in the context `persist-retry`, so the
/// turn writes it again and `a2a.server.store_retries` records; and
/// fails every read of the task [`STORE_DOWN`], so a call fails on the
/// server's side. It names a database, as a SQL store does, so its
/// operations are spanned and measured in `db.client.operation.duration`.
pub struct FailingStore(pub InMemoryTaskStore);

/// Set once the `persist-retry` save has been refused.
static RETRIED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The task id whose every read fails.
pub const STORE_DOWN: &str = "store-down";

pub type Fut<'a, T> = Pin<Box<dyn std::future::Future<Output = A2aResult<T>> + Send + 'a>>;

impl a2a_protocol_sdk::server::store::TaskRepository for FailingStore {
    fn save<'a>(&'a self, task: &'a Task) -> Fut<'a, ()> {
        if task.context_id.0 == "persist-fail" && task.status.state != TaskState::Submitted {
            return Box::pin(async { Err(A2aError::internal("injected persistence failure")) });
        }
        if task.context_id.0 == "persist-retry"
            && task.status.state != TaskState::Submitted
            && !RETRIED.swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            return Box::pin(async { Err(A2aError::unavailable("injected lost connection")) });
        }
        self.0.save(task)
    }
    fn get<'a>(&'a self, id: &'a TaskId) -> Fut<'a, Option<Task>> {
        if id.as_ref() == STORE_DOWN {
            return Box::pin(async { Err(A2aError::internal("injected store outage")) });
        }
        self.0.get(id)
    }
    fn list<'a>(&'a self, params: &'a ListTasksParams) -> Fut<'a, TaskListResponse> {
        self.0.list(params)
    }
    fn insert_if_absent<'a>(&'a self, task: &'a Task) -> Fut<'a, bool> {
        self.0.insert_if_absent(task)
    }
    fn delete<'a>(&'a self, id: &'a TaskId) -> Fut<'a, ()> {
        self.0.delete(id)
    }
    fn database(&self) -> Option<a2a_protocol_sdk::server::store::StoreDatabase> {
        Some(a2a_protocol_sdk::server::store::StoreDatabase::new("e2e"))
    }
}

impl a2a_protocol_sdk::server::store::TaskStore for FailingStore {}

/// `ManualReader` is not `Clone`, and the provider takes its reader by value.
#[derive(Clone, Debug)]
pub struct SharedReader(pub Arc<ManualReader>);

impl MetricReader for SharedReader {
    fn register_pipeline(&self, pipeline: std::sync::Weak<opentelemetry_sdk::metrics::Pipeline>) {
        self.0.register_pipeline(pipeline);
    }
    fn collect(&self, rm: &mut ResourceMetrics) -> opentelemetry_sdk::error::OTelSdkResult {
        self.0.collect(rm)
    }
    fn force_flush(&self) -> opentelemetry_sdk::error::OTelSdkResult {
        self.0.force_flush()
    }
    fn shutdown_with_timeout(&self, timeout: Duration) -> opentelemetry_sdk::error::OTelSdkResult {
        self.0.shutdown_with_timeout(timeout)
    }
    fn temporality(
        &self,
        kind: opentelemetry_sdk::metrics::InstrumentKind,
    ) -> opentelemetry_sdk::metrics::Temporality {
        self.0.temporality(kind)
    }
}

/// The `traceparent` of each POST the webhook received, `None` for one that
/// carried none.
pub static WEBHOOK_TRACEPARENTS: Mutex<Vec<Option<String>>> = Mutex::new(Vec::new());

/// A webhook that accepts every POST, so a push delivery completes, and
/// counts what it received — once it has read the request's headers into
/// [`WEBHOOK_TRACEPARENTS`].
pub async fn webhook(hits: Arc<std::sync::atomic::AtomicUsize>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            let hits = Arc::clone(&hits);
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = vec![0_u8; 64 * 1024];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]);
                let traceparent = head.lines().find_map(|l| {
                    let (name, value) = l.split_once(':')?;
                    name.eq_ignore_ascii_case("traceparent")
                        .then(|| value.trim().to_owned())
                });
                WEBHOOK_TRACEPARENTS.lock().expect("lock").push(traceparent);
                hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = s
                    .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n")
                    .await;
            });
        }
    });
    format!("http://{addr}/hook")
}

pub fn message(text: &str, context: Option<&str>) -> MessageSendParams {
    let mut msg = Message::new(
        format!("m-{text}"),
        MessageRole::User,
        vec![Part::text(text)],
    );
    msg.context_id = context.map(Into::into);
    MessageSendParams::new(msg)
}

/// The catalogue adopters build dashboards from, read from the page itself.
pub fn book_catalogue() -> BTreeSet<String> {
    let page = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../book/src/deployment/observability.md"
    ))
    .expect("observability page");
    let section = page
        .split("## The catalogue")
        .nth(1)
        .expect("a catalogue section");
    section
        .lines()
        .skip_while(|l| !l.starts_with("| Metric |"))
        .skip(2)
        .take_while(|l| l.starts_with('|'))
        .filter_map(|l| l.split('`').nth(1).map(str::to_owned))
        .collect()
}

pub fn attr(span: &SpanData, key: &str) -> Option<String> {
    span.attributes
        .iter()
        .find(|kv| kv.key.as_str() == key)
        .map(|kv| kv.value.to_string())
}

/// Each data point of an f64 histogram: its attributes, and its maximum.
pub fn histogram_points(
    metric: &opentelemetry_sdk::metrics::data::Metric,
    gaps: &mut Vec<String>,
) -> Vec<(std::collections::BTreeMap<String, String>, f64)> {
    let opentelemetry_sdk::metrics::data::AggregatedMetrics::F64(
        opentelemetry_sdk::metrics::data::MetricData::Histogram(h),
    ) = metric.data()
    else {
        gaps.push(format!("{} is not an f64 histogram", metric.name()));
        return Vec::new();
    };
    if metric.unit() != "s" {
        gaps.push(format!(
            "{} has unit {:?}, not \"s\"",
            metric.name(),
            metric.unit()
        ));
    }
    h.data_points()
        .map(|p| {
            let attributes = p
                .attributes()
                .map(|kv| (kv.key.to_string(), kv.value.to_string()))
                .collect();
            (attributes, p.max().unwrap_or_default())
        })
        .collect()
}
