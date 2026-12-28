// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Cancellation at each point a run checks it, the tool set's refusal of
//! a duplicate name, and the loop's `Debug`.

use super::*;

#[tokio::test]
async fn cancellation_between_turns_stops_before_the_next_turn() {
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    let (tool, used) = TestTool::new("service_status", move |_| {
        token.cancel();
        Ok("ok".to_owned())
    });
    let (model, seen) = Scripted::new(vec![
        calls(vec![call("c1", "service_status", "{}")]),
        text("too late"),
    ]);
    let tool_loop = ToolLoop::new(model, tools(vec![tool]));
    let err = tool_loop.run("go", &cancel).await.unwrap_err();
    assert_eq!(err, LoopError::Cancelled);
    assert_eq!(used.load(Ordering::SeqCst), 1);
    assert_eq!(seen.lock().unwrap().len(), 1, "no second turn");
}

#[tokio::test]
async fn cancellation_between_calls_stops_before_the_next_call() {
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    let (first, _) = TestTool::new("first", move |_| {
        token.cancel();
        Ok("ok".to_owned())
    });
    let (second, used) = TestTool::new("second", |_| Ok("ok".to_owned()));
    let (model, _) = Scripted::new(vec![calls(vec![
        call("c1", "first", "{}"),
        call("c2", "second", "{}"),
    ])]);
    let tool_loop = ToolLoop::new(model, tools(vec![first, second]));
    assert_eq!(
        tool_loop.run("go", &cancel).await.unwrap_err(),
        LoopError::Cancelled
    );
    assert_eq!(used.load(Ordering::SeqCst), 0);
}

/// A policy may finish authorizing just as the caller cancels. Even the
/// synchronous part of `Tool::call` must stay behind the cancellation check.
#[tokio::test]
async fn cancellation_during_authorization_prevents_tool_invocation() {
    use crate::tool_loop::policy::{PolicyDecision, PolicyRequest, ToolPolicy};

    struct CancelOnAllow(CancellationToken);
    impl ToolPolicy for CancelOnAllow {
        fn authorize<'a>(
            &'a self,
            _request: &'a PolicyRequest<'a>,
        ) -> Pin<Box<dyn Future<Output = PolicyDecision> + Send + 'a>> {
            self.0.cancel();
            Box::pin(std::future::ready(PolicyDecision::Allow))
        }
    }

    let cancel = CancellationToken::new();
    let (tool, used) = TestTool::new("write", |_| Ok("done".to_owned()));
    let (model, _) = Scripted::new(vec![calls(vec![call("c1", "write", "{}")])]);
    let tool_loop =
        ToolLoop::new(model, tools(vec![tool])).with_policy(CancelOnAllow(cancel.clone()));
    assert_eq!(
        tool_loop.run("go", &cancel).await.unwrap_err(),
        LoopError::Cancelled
    );
    assert!(cancel.is_cancelled());
    assert_eq!(used.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn an_already_cancelled_run_asks_the_model_nothing() {
    let cancel = CancellationToken::new();
    cancel.cancel();
    let (model, seen) = Scripted::new(vec![text("hello")]);
    let tool_loop = ToolLoop::new(model, ToolSet::new());
    assert_eq!(
        tool_loop.run("go", &cancel).await.unwrap_err(),
        LoopError::Cancelled
    );
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn cancellation_abandons_a_turn_in_progress() {
    let cancel = CancellationToken::new();
    let tool_loop = ToolLoop::new(Hanging, ToolSet::new());
    let token = cancel.clone();
    tokio::spawn(async move {
        tokio::task::yield_now().await;
        token.cancel();
    });
    let outcome = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        tool_loop.run("go", &cancel),
    )
    .await
    .expect("the loop returned once cancelled");
    assert_eq!(outcome.unwrap_err(), LoopError::Cancelled);
}

#[test]
fn a_second_tool_of_the_same_name_is_refused_and_the_set_unchanged() {
    let (a, _) = TestTool::new("service_status", |_| Ok("a".to_owned()));
    let (b, _) = TestTool::new("service_status", |_| Ok("b".to_owned()));
    assert!(ToolSet::new().is_empty());
    let mut set = ToolSet::new().with(a).unwrap();
    assert_eq!(
        set.add(b).unwrap_err(),
        DuplicateTool("service_status".to_owned())
    );
    assert_eq!(set.len(), 1);
    let (c, _) = TestTool::new("service_status", |_| Ok("c".to_owned()));
    assert!(set.clone().with(c).is_err());
    let (d, _) = TestTool::new("list_services", |_| Ok("d".to_owned()));
    set.add(d).unwrap();
    assert_eq!(set.names(), ["service_status", "list_services"]);
    assert_eq!(set.len(), 2);
    assert!(!set.is_empty());
}

/// `Debug` names the model, the tools and the turn bound, and leaves the
/// rest out. The mutation gate found it untested: an empty answer survived.
#[test]
fn a_loop_debugs_as_its_model_tools_and_bound() {
    let (model, _) = Scripted::new(Vec::new());
    let (tool, _) = status_tool();
    let tool_loop = ToolLoop::new(model, tools(vec![tool])).with_max_turns(3);
    let debug = format!("{tool_loop:?}");
    assert!(
        debug.starts_with(
            r#"ToolLoop { model: "scripted", tools: ["service_status"], max_turns: 3, "#
        ),
        "{debug}"
    );
    assert!(debug.ends_with(", .. }"), "{debug}");
}
