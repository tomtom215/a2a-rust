// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Server-to-audit integration tests verifying that approvals, quorums,
//! review grants, and operator halts/resumes emit verified audit records
//! through `a2a_protocol_server::AuditSink`.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use a2a_audit::{AuditLog, AuditPlugin, InMemoryAuditStore};
use a2a_protocol_extensions::approval::{ApprovalDecision, ApprovalRequest};
use a2a_protocol_extensions::audit::kind;
use a2a_protocol_server::approval::{ApprovalGate, REVIEW_FOR_HEADER};
use a2a_protocol_server::auth::caller_id;
use a2a_protocol_server::store::InMemoryTaskStore;
use a2a_protocol_server::{
    BearerTokenAuthInterceptor, EventEmitter, HaltScope, RequestHandler, RequestHandlerBuilder,
    SendMessageResult, agent_executor,
};
use a2a_protocol_types::message::Message;
use a2a_protocol_types::params::{MessageSendParams, TaskQueryParams};
use a2a_protocol_types::responses::SendMessageResponse;
use a2a_protocol_types::task::{Task, TaskId, TaskState};

struct Refunds;
agent_executor!(Refunds, |ctx, queue| async {
    let emit = EventEmitter::new(ctx, queue);
    if let Some(a) = ctx.approval() {
        emit.artifact(
            "result",
            vec![a2a_protocol_types::message::Part::text(
                if a.is_approved() {
                    "refunded"
                } else {
                    "declined"
                },
            )],
            None,
            Some(true),
        )
        .await?;
        emit.status(TaskState::Completed).await?;
        return Ok(());
    }
    emit.status(TaskState::Working).await?;
    let req = ApprovalRequest::new("req-1", "refund $50", "sha256:aa");
    emit.request_approval(req, "Approve refund?").await?;
    Ok(())
});

fn auth_headers(token: &str, review_for: Option<&str>) -> HashMap<String, String> {
    let mut h = HashMap::from([("authorization".to_owned(), format!("Bearer {token}"))]);
    if let Some(who) = review_for {
        h.insert(REVIEW_FOR_HEADER.to_owned(), who.to_owned());
    }
    h
}

async fn send_task(h: &RequestHandler, headers: HashMap<String, String>, msg: Message) -> Task {
    match h
        .on_send_message(MessageSendParams::new(msg), false, Some(&headers))
        .await
        .expect("send")
    {
        SendMessageResult::Response(SendMessageResponse::Task(t)) => t,
        other => panic!("expected task response, got {other:?}"),
    }
}

fn decision_message(decision: &ApprovalDecision, task: &Task, id: &str) -> Message {
    let mut msg = Message::user_text(id, "decision");
    msg.task_id = Some(task.id.clone());
    msg.context_id = Some(task.context_id.clone());
    decision.attach(&mut msg);
    msg
}

#[tokio::test]
async fn an_admitted_decision_is_audited_with_the_approver() {
    let log = Arc::new(AuditLog::new(Arc::new(InMemoryAuditStore::new())));
    let h = RequestHandlerBuilder::new(Refunds)
        .without_agent_card()
        .with_interceptor(BearerTokenAuthInterceptor::with_labelled_tokens([
            ("t-alice", "alice"),
            ("t-bob", "bob"),
        ]))
        .with_approval_gate(ApprovalGate::new())
        .with_audit(Arc::clone(&log))
        .share_tasks_across_callers()
        .build()
        .expect("handler");
    let asked = send_task(
        &h,
        auth_headers("t-alice", None),
        Message::user_text("m-1", "refund"),
    )
    .await;
    let req = ApprovalRequest::read(asked.status.message.as_ref().unwrap())
        .unwrap()
        .unwrap();
    let decision = decision_message(&ApprovalDecision::deny(&req), &asked, "m-2");
    let _ = send_task(&h, auth_headers("t-bob", None), decision).await;

    let records = log.export("").await.expect("export");
    let approvals: Vec<_> = records
        .iter()
        .filter(|r| r.kind == kind::APPROVAL)
        .collect();
    assert_eq!(approvals.len(), 1, "{records:#?}");
    let r = approvals[0];
    assert_eq!(r.actor.as_ref().expect("actor").subject, "bearer:bob");
    assert_eq!(r.task_id.as_deref(), Some(asked.id.0.as_str()));
    assert_eq!(r.digests["action"], "sha256:aa");
    assert_eq!(r.detail["requestId"], "req-1");
    assert_eq!(r.detail["decision"], "deny");
    assert_eq!(r.detail["requestedBy"], "bearer:alice");
}

struct QuorumExecutor(Arc<AtomicUsize>);
impl a2a_protocol_server::AgentExecutor for QuorumExecutor {
    fn execute<'a>(
        &'a self,
        ctx: &'a a2a_protocol_server::RequestContext,
        queue: &'a dyn a2a_protocol_server::EventQueueWriter,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = a2a_protocol_types::error::A2aResult<()>> + Send + 'a>,
    > {
        let resumed = Arc::clone(&self.0);
        Box::pin(async move {
            let emit = EventEmitter::new(ctx, queue);
            if ctx.approval().is_some() {
                resumed.fetch_add(1, Ordering::SeqCst);
                emit.status(TaskState::Completed).await?;
                return Ok(());
            }
            emit.status(TaskState::Working).await?;
            let req = ApprovalRequest::new("req-1", "refund $50", "sha256:aa");
            emit.request_approval(req, "Approve?").await?;
            Ok(())
        })
    }
}

#[tokio::test]
async fn each_approval_toward_a_quorum_is_audited() {
    let log = Arc::new(AuditLog::new(Arc::new(InMemoryAuditStore::new())));
    let resumed = Arc::new(AtomicUsize::new(0));
    let h = RequestHandlerBuilder::new(QuorumExecutor(Arc::clone(&resumed)))
        .without_agent_card()
        .with_interceptor(BearerTokenAuthInterceptor::with_labelled_tokens([
            ("t-alice", "alice"),
            ("t-bob", "bob"),
            ("t-carol", "carol"),
        ]))
        .with_approval_gate(ApprovalGate::new().with_quorum(2))
        .with_plugin(AuditPlugin::new(Arc::clone(&log)))
        .share_tasks_across_callers()
        .build()
        .expect("handler");
    let task = send_task(
        &h,
        auth_headers("t-alice", None),
        Message::user_text("m-1", "go"),
    )
    .await;
    let req = ApprovalRequest::read(task.status.message.as_ref().unwrap())
        .unwrap()
        .unwrap();
    let approve = ApprovalDecision::approve(&req);
    let _ = send_task(
        &h,
        auth_headers("t-bob", None),
        decision_message(&approve, &task, "a-1"),
    )
    .await;
    let _ = send_task(
        &h,
        auth_headers("t-carol", None),
        decision_message(&approve, &task, "a-2"),
    )
    .await;
    assert_eq!(resumed.load(Ordering::SeqCst), 1);

    let records = log.export("").await.expect("export");
    let approvals: Vec<_> = records
        .iter()
        .filter(|r| r.kind == kind::APPROVAL)
        .collect();
    assert_eq!(approvals.len(), 2, "{records:#?}");
    for (r, who, so_far, reached) in [
        (
            approvals[0],
            "bearer:bob",
            serde_json::json!(["bearer:bob"]),
            false,
        ),
        (
            approvals[1],
            "bearer:carol",
            serde_json::json!(["bearer:bob", "bearer:carol"]),
            true,
        ),
    ] {
        assert_eq!(r.actor.as_ref().expect("actor").subject, who);
        assert_eq!(r.task_id.as_deref(), Some(task.id.0.as_str()));
        assert_eq!(r.digests["action"], "sha256:aa");
        assert_eq!(r.detail["requestId"], "req-1");
        assert_eq!(r.detail["decision"], "approve");
        assert_eq!(r.detail["required"], 2);
        assert_eq!(r.detail["approvedBy"], so_far);
        assert_eq!(r.detail["reachedExecutor"], reached);
    }
}

#[tokio::test]
async fn a_single_approval_records_no_quorum() {
    let log = Arc::new(AuditLog::new(Arc::new(InMemoryAuditStore::new())));
    let resumed = Arc::new(AtomicUsize::new(0));
    let h = RequestHandlerBuilder::new(QuorumExecutor(Arc::clone(&resumed)))
        .without_agent_card()
        .with_interceptor(BearerTokenAuthInterceptor::with_labelled_tokens([
            ("t-alice", "alice"),
            ("t-bob", "bob"),
        ]))
        .with_approval_gate(ApprovalGate::new())
        .with_audit(Arc::clone(&log))
        .share_tasks_across_callers()
        .build()
        .expect("handler");
    let task = send_task(
        &h,
        auth_headers("t-alice", None),
        Message::user_text("m-1", "go"),
    )
    .await;
    let req = ApprovalRequest::read(task.status.message.as_ref().unwrap())
        .unwrap()
        .unwrap();
    let _ = send_task(
        &h,
        auth_headers("t-bob", None),
        decision_message(&ApprovalDecision::approve(&req), &task, "a-1"),
    )
    .await;

    let records = log.export("").await.expect("export");
    let approvals: Vec<_> = records
        .iter()
        .filter(|r| r.kind == kind::APPROVAL)
        .collect();
    assert_eq!(approvals.len(), 1, "{records:#?}");
    assert_eq!(approvals[0].detail["decision"], "approve");
    for field in ["required", "approvedBy", "reachedExecutor"] {
        assert!(
            !approvals[0].detail.contains_key(field),
            "{field}: {:?}",
            approvals[0].detail
        );
    }
}

#[tokio::test]
async fn an_answer_given_through_a_grant_is_audited_as_one() {
    let log = Arc::new(AuditLog::new(Arc::new(InMemoryAuditStore::new())));
    let h = RequestHandlerBuilder::new(Refunds)
        .without_agent_card()
        .with_interceptor(BearerTokenAuthInterceptor::with_labelled_tokens([
            ("t-alice", "alice"),
            ("t-bob", "bob"),
        ]))
        .with_approval_gate(
            ApprovalGate::new()
                .with_approvers([caller_id::bearer("bob")])
                .with_review_grants(),
        )
        .with_audit(Arc::clone(&log))
        .build()
        .expect("handler");
    let task = send_task(
        &h,
        auth_headers("t-alice", None),
        Message::user_text("m-1", "go"),
    )
    .await;
    let req = ApprovalRequest::read(task.status.message.as_ref().unwrap())
        .unwrap()
        .unwrap();
    let _ = send_task(
        &h,
        auth_headers("t-bob", Some("bearer:alice")),
        decision_message(&ApprovalDecision::approve(&req), &task, "m-2"),
    )
    .await;

    let records = log.export("").await.unwrap();
    let approval = records
        .iter()
        .find(|r| r.kind == "approval")
        .expect("an approval record");
    assert_eq!(approval.detail["reviewFor"], "bearer:alice");
    assert_eq!(
        approval.actor.as_ref().map(|a| a.subject.as_str()),
        Some("bearer:bob")
    );
}

struct Sleeper;
agent_executor!(Sleeper, |ctx, queue| async {
    EventEmitter::new(ctx, queue)
        .status(TaskState::Working)
        .await?;
    ctx.cancellation_token.cancelled().await;
    Ok(())
});

async fn start_async_task(h: &RequestHandler, tenant: &str) -> String {
    let mut params = MessageSendParams::new(Message::user_text(
        format!("msg-{}", uuid::Uuid::new_v4()),
        "work",
    ));
    params.tenant = Some(tenant.to_owned());
    params.configuration =
        serde_json::from_value(serde_json::json!({ "returnImmediately": true })).ok();
    match h.on_send_message(params, false, None).await.expect("start") {
        SendMessageResult::Response(SendMessageResponse::Task(t)) => t.id.0,
        other => panic!("unexpected result: {other:?}"),
    }
}

async fn wait_state(h: &RequestHandler, tenant: &str, id: &str, want: TaskState) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let q = TaskQueryParams::new(TaskId::new(id).0).with_tenant(tenant.to_owned());
        if let Ok(task) = h.on_get_task(q, None).await
            && task.status.state == want
        {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "task {id} did not reach {want:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn a_halt_and_a_resume_are_recorded_with_the_operator() {
    let log = Arc::new(AuditLog::new(Arc::new(InMemoryAuditStore::new())));
    let h = RequestHandlerBuilder::new(Sleeper)
        .without_agent_card()
        .with_task_store(InMemoryTaskStore::new())
        .with_audit(Arc::clone(&log))
        .build()
        .expect("handler");
    let id = start_async_task(&h, "acme").await;
    wait_state(&h, "acme", &id, TaskState::Working).await;
    h.halt(HaltScope::Tenant("acme".into()), "oncall", "runaway spend")
        .await;
    h.resume(HaltScope::Tenant("acme".into()), "oncall")
        .await
        .unwrap();

    let records = log.export("acme").await.expect("export");
    let halts: Vec<_> = records.iter().filter(|r| r.kind == kind::HALT).collect();
    assert_eq!(halts.len(), 2, "{records:#?}");
    for r in &halts {
        let actor = r.actor.as_ref().expect("actor");
        assert_eq!(actor.subject, "oncall");
        assert_eq!(actor.scheme.as_deref(), Some("operator"));
        assert_eq!(r.detail["scope"], "tenant");
    }
    assert_eq!(halts[0].detail["action"], "halt");
    assert_eq!(halts[0].detail["reason"], "runaway spend");
    assert_eq!(halts[0].detail["stopped"], serde_json::json!([id]));
    assert_eq!(halts[1].detail["action"], "resume");
    assert!(halts[1].detail.get("stopped").is_none());

    wait_state(&h, "acme", &id, TaskState::Canceled).await;
    let records = log.export("acme").await.expect("export");
    assert!(
        records.iter().any(
            |r| r.kind == kind::TASK_EVENT && r.state.as_deref() == Some("TASK_STATE_CANCELED")
        ),
        "{records:#?}"
    );
    assert!(log.verify("acme").await.expect("verify").is_intact());
}

#[tokio::test]
async fn a_root_halt_is_recorded_with_its_root() {
    let log = Arc::new(AuditLog::new(Arc::new(InMemoryAuditStore::new())));
    let h = RequestHandlerBuilder::new(Sleeper)
        .without_agent_card()
        .with_task_store(InMemoryTaskStore::new())
        .with_audit(Arc::clone(&log))
        .build()
        .expect("handler");
    h.halt(HaltScope::root("acme", "job-9"), "oncall", "loops")
        .await;
    assert!(
        h.resume(HaltScope::root("acme", "job-9"), "oncall")
            .await
            .unwrap()
    );
    let records = log.export("acme").await.expect("export");
    let halts: Vec<_> = records.iter().filter(|r| r.kind == kind::HALT).collect();
    assert_eq!(halts.len(), 2, "{records:#?}");
    for r in &halts {
        assert_eq!(r.detail["scope"], "root");
        assert_eq!(r.detail["root"], "job-9");
    }
    assert_eq!(halts[0].detail["action"], "halt");
    assert_eq!(halts[1].detail["action"], "resume");
}
