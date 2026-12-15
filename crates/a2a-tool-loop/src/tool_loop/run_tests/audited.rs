// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A tool call is on the audit record before it runs, and does not run if it
//! cannot be put there (adversarial review A3, 2026-11-12).

use super::strict::{Gate, identity, mutating, run_as};
use super::*;
use crate::tool_loop::AuditedPolicy;
use a2a_audit::audit::{Appended, AuditLog, AuditStore, BoxFuture, InMemoryAuditStore, LegalHold};
use a2a_protocol_extensions::audit::{AuditRecord, Checkpoint};
use a2a_protocol_types::error::{A2aError, A2aResult};
use std::sync::Mutex as StdMutex;
use std::sync::atomic::AtomicBool;

/// Local flaky `AuditStore` double for testing fail-closed tool-policy recording.
pub(super) struct Flaky {
    pub inner: Arc<InMemoryAuditStore>,
    pub down: AtomicBool,
    pub stored: std::sync::atomic::AtomicUsize,
}

impl Flaky {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(InMemoryAuditStore::new()),
            down: AtomicBool::new(false),
            stored: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    pub fn set_down(&self, down: bool) {
        self.down.store(down, Ordering::SeqCst);
    }

    fn check(&self) -> A2aResult<()> {
        if self.down.load(Ordering::SeqCst) {
            Err(A2aError::internal("the audit store is down"))
        } else {
            Ok(())
        }
    }
}

impl AuditStore for Flaky {
    fn head<'a>(&'a self, c: &'a str) -> BoxFuture<'a, A2aResult<Option<(u64, String)>>> {
        Box::pin(async move {
            self.check()?;
            self.inner.head(c).await
        })
    }
    fn append<'a>(&'a self, r: &'a AuditRecord) -> BoxFuture<'a, A2aResult<Appended>> {
        Box::pin(async move {
            self.check()?;
            let appended = self.inner.append(r).await?;
            self.stored.fetch_add(1, Ordering::SeqCst);
            Ok(appended)
        })
    }
    fn read<'a>(
        &'a self,
        c: &'a str,
        a: u64,
        l: usize,
    ) -> BoxFuture<'a, A2aResult<Vec<AuditRecord>>> {
        self.inner.read(c, a, l)
    }
    fn chains(&self) -> BoxFuture<'_, A2aResult<Vec<String>>> {
        self.inner.chains()
    }
    fn put_checkpoint<'a>(&'a self, c: &'a Checkpoint) -> BoxFuture<'a, A2aResult<()>> {
        self.inner.put_checkpoint(c)
    }
    fn checkpoints<'a>(&'a self, c: &'a str) -> BoxFuture<'a, A2aResult<Vec<Checkpoint>>> {
        self.inner.checkpoints(c)
    }
    fn last_before<'a>(
        &'a self,
        c: &'a str,
        ms: i64,
    ) -> BoxFuture<'a, A2aResult<Option<(u64, String)>>> {
        self.inner.last_before(c, ms)
    }
    fn delete_through<'a>(&'a self, c: &'a str, s: u64) -> BoxFuture<'a, A2aResult<u64>> {
        self.inner.delete_through(c, s)
    }
    fn place_hold<'a>(&'a self, h: &'a LegalHold) -> BoxFuture<'a, A2aResult<()>> {
        self.inner.place_hold(h)
    }
    fn release_hold<'a>(&'a self, c: &'a str) -> BoxFuture<'a, A2aResult<bool>> {
        self.inner.release_hold(c)
    }
    fn holds(&self) -> BoxFuture<'_, A2aResult<Vec<LegalHold>>> {
        self.inner.holds()
    }
}

fn required_log(store: &Arc<Flaky>) -> Arc<AuditLog> {
    Arc::new(AuditLog::new(Arc::clone(store) as Arc<dyn AuditStore>).require_record(true))
}

const SECRET: &str = "ssn-078-05-1120";

fn one_transfer() -> Vec<Result<ModelTurn, ModelError>> {
    vec![
        calls(vec![call(
            "c1",
            "transfer",
            &format!(r#"{{"service":"{SECRET}"}}"#),
        )]),
        text("done"),
    ]
}

/// The record is in the store when the tool starts, names the tool, the
/// caller, the task and a digest of the arguments, and holds no argument.
#[tokio::test]
async fn an_allowed_call_is_on_the_record_before_it_runs() {
    let store = Flaky::new();
    let seen_by_the_tool = Arc::new(StdMutex::new(None));
    let (transfer, used) = TestTool::new("transfer", {
        let store = Arc::clone(&store);
        let seen = Arc::clone(&seen_by_the_tool);
        move |_| {
            *seen.lock().unwrap() = Some(store.stored.load(Ordering::SeqCst));
            Ok("done".to_owned())
        }
    });
    let log = required_log(&store);
    let (model, _) = Scripted::new(one_transfer());
    let tool_loop = ToolLoop::new(model, tools(vec![transfer]))
        .with_policy(AuditedPolicy::new(Arc::clone(&log)));
    run_as(&tool_loop, &identity("alice")).await.unwrap();

    assert_eq!(used.load(Ordering::SeqCst), 1);
    assert_eq!(
        *seen_by_the_tool.lock().unwrap(),
        Some(1),
        "the record was not in the store when the tool began"
    );
    let records = log.export("").await.unwrap();
    assert_eq!(records.len(), 1);
    let r = &records[0];
    assert_eq!(r.kind, "tool.action");
    assert_eq!(r.task_id.as_deref(), Some("task-1"));
    assert_eq!(r.actor.as_ref().map(|a| a.subject.as_str()), Some("alice"));
    assert_eq!(r.detail["tool"], "transfer");
    assert_eq!(r.detail["toolCallId"], "c1");
    assert_eq!(r.detail["decision"], "allow");
    assert_eq!(r.detail["recoveredFromText"], false);
    let digest = r
        .digests
        .get("arguments")
        .expect("a digest of the arguments");
    assert!(digest.starts_with("sha256:"), "{digest}");
    let everything = serde_json::to_string(r).unwrap();
    assert!(!everything.contains(SECRET), "an argument was recorded");
    assert!(log.verify("").await.unwrap().is_intact());
}

/// A store that refuses the record stops the call: the tool does not run, the
/// model is told in words it can act on, and the run goes on.
#[tokio::test]
async fn a_call_that_cannot_be_recorded_does_not_run() {
    let store = Flaky::new();
    store.set_down(true);
    let (transfer, used) = mutating();
    let log = required_log(&store);
    let (model, seen) = Scripted::new(one_transfer());
    let tool_loop = ToolLoop::new(model, tools(vec![transfer]))
        .with_policy(AuditedPolicy::new(Arc::clone(&log)));
    let answer = run_as(&tool_loop, &identity("alice")).await.unwrap();

    assert_eq!(used.load(Ordering::SeqCst), 0, "an unrecorded action ran");
    assert_eq!(answer.text, "done");
    let told = results(&seen.lock().unwrap().clone(), 1);
    assert!(told[0].1.contains("could not be recorded"), "{told:?}");
    assert_eq!(log.failures(), 1);
    assert_eq!(
        log.pending_outcomes(),
        0,
        "an action that did not run is not owed a record later"
    );
}

/// A call that is not recorded is not retried into the record later either:
/// healing the store afterwards writes nothing for the call that did not run.
#[tokio::test(start_paused = true)]
async fn a_refused_action_is_not_written_after_the_store_heals() {
    let store = Flaky::new();
    store.set_down(true);
    let (transfer, _) = mutating();
    let log = required_log(&store);
    let (model, _) = Scripted::new(one_transfer());
    let tool_loop = ToolLoop::new(model, tools(vec![transfer]))
        .with_policy(AuditedPolicy::new(Arc::clone(&log)));
    run_as(&tool_loop, &identity("alice")).await.unwrap();
    store.set_down(false);
    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    assert_eq!(log.export("").await.unwrap().len(), 0);
}

/// An inner policy decides first; its denial is recorded as a denial and the
/// call does not run. Its allowance is recorded and the call runs.
#[tokio::test]
async fn the_wrapped_policy_decides_and_both_verdicts_are_recorded() {
    let store = Flaky::new();
    let log = required_log(&store);
    let asked = Arc::new(StdMutex::new(Vec::new()));
    for (who, runs, decision) in [("mallory", 0, "deny"), ("alice", 1, "allow")] {
        let (transfer, used) = mutating();
        let (model, _) = Scripted::new(vec![
            calls(vec![call("c1", "transfer", "{}")]),
            text("done"),
        ]);
        let tool_loop = ToolLoop::new(model, tools(vec![transfer])).with_policy(
            AuditedPolicy::new(Arc::clone(&log)).wrapping(Gate {
                asked: Arc::clone(&asked),
            }),
        );
        run_as(&tool_loop, &identity(who)).await.unwrap();
        assert_eq!(used.load(Ordering::SeqCst), runs, "{who}");
        let last = log.export("").await.unwrap().pop().unwrap();
        assert_eq!(last.detail["decision"], decision, "{who}");
        assert_eq!(last.actor.as_ref().map(|a| a.subject.as_str()), Some(who));
    }
    assert_eq!(asked.lock().unwrap().len(), 2, "the inner policy was asked");
}

/// A call the model wrote as text is recorded as such.
#[tokio::test]
async fn a_call_recovered_from_text_is_recorded_as_recovered() {
    let store = Flaky::new();
    let log = required_log(&store);
    let (transfer, used) = mutating();
    let (model, _) = Scripted::new(vec![
        text(r#"{"name": "transfer", "arguments": {}}"#),
        text("done"),
    ]);
    let tool_loop = ToolLoop::new(model, tools(vec![transfer]))
        .with_policy(AuditedPolicy::new(Arc::clone(&log)));
    run_as(&tool_loop, &identity("alice")).await.unwrap();
    assert_eq!(used.load(Ordering::SeqCst), 1);
    let r = log.export("").await.unwrap().pop().unwrap();
    assert_eq!(r.detail["recoveredFromText"], true);
}

/// A denial the store cannot take is not turned into a different answer: the
/// model is told the inner policy's reason, and the record is kept for when
/// the store answers, as for any record of a required log.
#[tokio::test(start_paused = true)]
async fn a_denial_the_store_refuses_is_kept_and_the_reason_is_unchanged() {
    let store = Flaky::new();
    let log = required_log(&store);
    store.set_down(true);
    let (transfer, used) = mutating();
    let (model, seen) = Scripted::new(vec![
        calls(vec![call("c1", "transfer", "{}")]),
        text("done"),
    ]);
    let tool_loop = ToolLoop::new(model, tools(vec![transfer])).with_policy(
        AuditedPolicy::new(Arc::clone(&log)).wrapping(Gate {
            asked: Arc::default(),
        }),
    );
    run_as(&tool_loop, &identity("mallory")).await.unwrap();
    assert_eq!(used.load(Ordering::SeqCst), 0);
    let told = results(&seen.lock().unwrap().clone(), 1);
    assert!(told[0].1.contains("mallory may not transfer"), "{told:?}");
    assert_eq!(
        log.pending_outcomes(),
        1,
        "the denial is waiting for the store"
    );

    store.set_down(false);
    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    let r = log.export("").await.unwrap().pop().unwrap();
    assert_eq!(r.detail["decision"], "deny");
}

/// Its debug form names it and says whether another policy answers first, and
/// shows nothing of either.
#[test]
fn the_audited_policy_debug_names_itself_and_whether_it_wraps_one() {
    let log = Arc::new(AuditLog::new(
        Arc::new(a2a_audit::audit::InMemoryAuditStore::new()) as Arc<dyn AuditStore>,
    ));
    let alone = format!("{:?}", AuditedPolicy::new(Arc::clone(&log)));
    assert!(alone.starts_with("AuditedPolicy"), "{alone}");
    assert!(alone.contains("wraps_a_policy: false"), "{alone}");
    let gate = Gate {
        asked: Arc::new(StdMutex::new(Vec::new())),
    };
    let wrapping = format!("{:?}", AuditedPolicy::new(log).wrapping(gate));
    assert!(wrapping.contains("wraps_a_policy: true"), "{wrapping}");
}
