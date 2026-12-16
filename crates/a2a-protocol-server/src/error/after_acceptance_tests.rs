// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! R-012: an error that follows the acceptance of a request carries nothing
//! a client reads as proof that the request was not accepted: this SDK's
//! mark of a refusal before any work, a halt's detail, or a refusal of
//! idempotency keys. Each path by which such an error reaches the caller,
//! and one refusal before any work that keeps its mark.

use a2a_protocol_types::error::{A2aError, A2aResult, ErrorCode};
use a2a_protocol_types::message::{Message, MessageId, MessageRole, Part};
use a2a_protocol_types::params::{
    CancelTaskParams, MessageSendParams, SendMessageConfiguration, TaskQueryParams,
};
use a2a_protocol_types::push::TaskPushNotificationConfig;
use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};

use super::ServerError;
use crate::agent_executor;
use crate::builder::RequestHandlerBuilder;
use crate::call_context::CallContext;
use crate::interceptor::ServerInterceptor;

type Fut<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// An error carrying all three signals, as a peer's refusal an interceptor
/// or a hook passed on would.
fn signalled() -> A2aError {
    let keys = a2a_protocol_extensions::idempotency::keys_unsupported("x")
        .data
        .expect("detail")[0]
        .clone();
    a2a_protocol_extensions::acceptance::refused_before_work(A2aError::with_data(
        ErrorCode::UnsupportedOperation,
        "the peer refused",
        serde_json::json!([a2a_protocol_extensions::halt::halted_detail(), keys]),
    ))
}

/// The caller's error as the bindings serialise it, with the signals in it.
fn signals(e: &ServerError) -> Vec<&'static str> {
    let wire = e.to_a2a_error();
    let mut found = Vec::new();
    if a2a_protocol_extensions::acceptance::is_not_accepted(&wire) {
        found.push("NOT_ACCEPTED");
    }
    if a2a_protocol_extensions::halt::is_halted(&wire) {
        found.push("HALTED");
    }
    if a2a_protocol_extensions::idempotency::refuses_keys(&wire) {
        found.push("KEYS");
    }
    found
}

fn send() -> MessageSendParams {
    MessageSendParams::new(Message::new(
        MessageId::new(uuid::Uuid::new_v4().to_string()),
        MessageRole::User,
        vec![Part::text("go")],
    ))
}

struct Done;
agent_executor!(Done, |_ctx, _queue| async { Ok(()) });

/// Refuses in `after` (when `after`) or in `before` with [`signalled`].
struct Hook {
    after: bool,
}

impl ServerInterceptor for Hook {
    fn before<'a>(&'a self, _ctx: &'a CallContext) -> Fut<'a, A2aResult<()>> {
        let after = self.after;
        Box::pin(async move { if after { Ok(()) } else { Err(signalled()) } })
    }

    fn after<'a>(&'a self, _ctx: &'a CallContext) -> Fut<'a, A2aResult<()>> {
        let after = self.after;
        Box::pin(async move { if after { Err(signalled()) } else { Ok(()) } })
    }
}

/// An `after` hook runs once the call succeeded: for a send, once the task
/// is stored and its executor started. Its refusal keeps none of the three
/// signals, on a send and on a read, with internal errors exposed or not.
#[tokio::test]
async fn an_after_hooks_refusal_carries_no_signal() {
    for expose in [false, true] {
        let mut builder = RequestHandlerBuilder::new(Done)
            .without_agent_card()
            .with_interceptor(Hook { after: true });
        if expose {
            builder = builder.expose_internal_errors();
        }
        let h = builder.build().expect("builds");
        let sent = h.on_send_message(send(), false, None).await;
        let e = sent.expect_err("the after hook refuses");
        assert_eq!(signals(&e), Vec::<&str>::new(), "send, expose {expose}");
        h.task_store
            .save(&Task::new(
                TaskId::new("t"),
                ContextId::new("c"),
                TaskStatus::new(TaskState::Working),
            ))
            .await
            .expect("seed");
        let read = h.on_get_task(TaskQueryParams::new("t"), None).await;
        let e = read.expect_err("the after hook refuses");
        assert_eq!(signals(&e), Vec::<&str>::new(), "read, expose {expose}");
    }
}

/// A `before` hook's refusal is before any work: its signals stay.
#[tokio::test]
async fn a_before_hooks_refusal_keeps_its_signals() {
    let h = RequestHandlerBuilder::new(Done)
        .without_agent_card()
        .with_interceptor(Hook { after: false })
        .build()
        .expect("builds");
    let e = h
        .on_send_message(send(), false, None)
        .await
        .expect_err("refused");
    assert_eq!(signals(&e), ["NOT_ACCEPTED", "HALTED", "KEYS"]);
}

struct RefusesCancel;
agent_executor!(RefusesCancel,
    execute: |_ctx, _queue| async { Ok(()) },
    cancel: |_ctx, _queue| async { Err(signalled()) }
);

/// The cancel hook runs once the cancellation is fired and recorded.
#[tokio::test]
async fn a_cancel_hooks_refusal_carries_no_signal() {
    let h = RequestHandlerBuilder::new(RefusesCancel)
        .without_agent_card()
        .build()
        .expect("builds");
    h.task_store
        .save(&Task::new(
            TaskId::new("t"),
            ContextId::new("c"),
            TaskStatus::new(TaskState::Working),
        ))
        .await
        .expect("seed");
    let e = h
        .on_cancel_task(CancelTaskParams::new("t"), None)
        .await
        .expect_err("the hook refuses");
    assert_eq!(signals(&e), Vec::<&str>::new());
}

struct Accepts;
impl crate::push::PushSender for Accepts {
    fn send<'a>(
        &'a self,
        _url: &'a str,
        _event: &'a a2a_protocol_types::events::StreamResponse,
        _config: &'a TaskPushNotificationConfig,
    ) -> Fut<'a, A2aResult<()>> {
        Box::pin(async { Ok(()) })
    }
}

fn with_inline_push(mut params: MessageSendParams, task: Option<&str>) -> MessageSendParams {
    params.message.as_mut().unwrap().task_id = task.map(TaskId::new);
    params.configuration = Some(
        SendMessageConfiguration::new().with_task_push_notification_config(
            TaskPushNotificationConfig::for_url("https://example.com/hook"),
        ),
    );
    params
}

/// A new task's inline push config is registered after its row is saved:
/// refused at the server's cap there, the send is not a refusal before any
/// work. A continuation's is registered before anything is saved, and its
/// refusal keeps the mark.
#[tokio::test]
async fn an_inline_push_config_refused_after_the_save_carries_no_mark() {
    let h = RequestHandlerBuilder::new(Done)
        .without_agent_card()
        .with_push_sender(Accepts)
        .with_handler_limits(crate::limits::HandlerLimits::default().with_max_total_push_configs(1))
        .build()
        .expect("builds");
    h.task_store
        .save(&Task::new(
            TaskId::new("t"),
            ContextId::new("c"),
            TaskStatus::new(TaskState::InputRequired),
        ))
        .await
        .expect("seed");
    h.on_create_push_config(
        TaskPushNotificationConfig::new("t".to_owned(), "https://example.com/hook".to_owned())
            .with_id("cfg-t"),
        None,
    )
    .await
    .expect("under the cap");

    let created = h
        .on_send_message(with_inline_push(send(), None), false, None)
        .await;
    let e = created.expect_err("at the cap");
    assert_eq!(e.to_a2a_error().code, ErrorCode::InternalError, "{e:?}");
    assert_eq!(signals(&e), Vec::<&str>::new(), "{e:?}");

    let continued = h
        .on_send_message(with_inline_push(send(), Some("t")), false, None)
        .await;
    let e = continued.expect_err("at the cap");
    assert_eq!(signals(&e), ["NOT_ACCEPTED"], "{e:?}");
}
