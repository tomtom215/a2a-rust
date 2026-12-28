// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Shared helper for `erase_caller` across in-memory, SQLite, and PostgreSQL
//! stores.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use a2a_protocol_server::builder::RequestHandlerBuilder;
use a2a_protocol_server::error::ServerError;
use a2a_protocol_server::handler::{RequestHandler, SendMessageResult};
use a2a_protocol_server::push::PushConfigStore;
use a2a_protocol_server::store::TaskStore;
use a2a_protocol_server::store::caller_keys::CallerErasure;
use a2a_protocol_server::{BearerTokenAuthInterceptor, agent_executor};
use a2a_protocol_types::Message;
use a2a_protocol_types::params::{
    GetPushConfigParams, ListTasksParams, MessageSendParams, TaskQueryParams,
};
use a2a_protocol_types::push::TaskPushNotificationConfig;
use a2a_protocol_types::responses::SendMessageResponse;

struct Worker;
agent_executor!(Worker, |_ctx, _queue| async { Ok(()) });

pub type Erase<'a> = Pin<Box<dyn Future<Output = (CallerErasure, CallerErasure)> + 'a>>;

pub fn handler(tasks: Arc<dyn TaskStore>, push: Arc<dyn PushConfigStore>) -> RequestHandler {
    RequestHandlerBuilder::new(Worker)
        .without_agent_card()
        .with_task_store_arc(tasks)
        .with_push_config_store_arc(push)
        .with_push_sender(a2a_protocol_server::push::HttpPushSender::new())
        .with_interceptor(BearerTokenAuthInterceptor::with_labelled_tokens([
            ("alice-token", "alice"),
            ("bob-token", "bob"),
        ]))
        .isolate_tasks_by_caller()
        .build()
        .expect("handler")
}

fn as_caller(token: &str) -> HashMap<String, String> {
    HashMap::from([("authorization".to_owned(), format!("Bearer {token}"))])
}

/// `token`'s caller starts a task in `tenant` and registers a webhook on it;
/// returns the task id.
pub async fn start(h: &RequestHandler, token: &str, tenant: &str) -> String {
    let mut params =
        MessageSendParams::new(Message::user_text(uuid::Uuid::new_v4().to_string(), "hi"));
    params.tenant = Some(tenant.to_owned());
    let id = match h
        .on_send_message(params, false, Some(&as_caller(token)))
        .await
        .expect("send")
    {
        SendMessageResult::Response(SendMessageResponse::Task(t)) => t.id.0,
        other => panic!("expected a task, got {other:?}"),
    };
    let mut config = TaskPushNotificationConfig::new(&id, "https://hooks.example/a");
    config.id = Some("c1".into());
    config.tenant = Some(tenant.to_owned());
    h.on_create_push_config(config, Some(&as_caller(token)))
        .await
        .expect("webhook");
    id
}

/// Whether `token`'s caller still finds task `id`, and its webhook, in `tenant`.
async fn finds(h: &RequestHandler, token: &str, tenant: &str, id: &str) -> (bool, bool) {
    let task = h
        .on_get_task(
            TaskQueryParams::new(id).with_tenant(tenant),
            Some(&as_caller(token)),
        )
        .await;
    assert!(
        matches!(task, Ok(_) | Err(ServerError::TaskNotFound(_))),
        "{task:?}"
    );
    let get =
        GetPushConfigParams::new(id.to_owned(), "c1".to_owned()).with_tenant(tenant.to_owned());
    let webhook = h.on_get_push_config(get, Some(&as_caller(token))).await;
    (task.is_ok(), webhook.is_ok())
}

pub async fn alice_is_erased_and_bob_is_not(h: &RequestHandler, erase: Erase<'_>) {
    let alice_a = start(h, "alice-token", "acme").await;
    let alice_g = start(h, "alice-token", "globex").await;
    let bob = start(h, "bob-token", "acme").await;
    assert_eq!(
        finds(h, "alice-token", "acme", &alice_a).await,
        (true, true)
    );

    let (tasks, webhooks) = erase.await;
    assert_eq!(tasks.partitions, 2, "{tasks:?}");
    assert!(tasks.rows >= 2, "both tasks, with their events: {tasks:?}");
    assert_eq!((webhooks.partitions, webhooks.rows), (2, 2), "{webhooks:?}");

    assert_eq!(
        finds(h, "alice-token", "acme", &alice_a).await,
        (false, false)
    );
    assert_eq!(
        finds(h, "alice-token", "globex", &alice_g).await,
        (false, false)
    );
    assert_eq!(finds(h, "bob-token", "acme", &bob).await, (true, true));
    let listed = h
        .on_list_tasks(
            ListTasksParams::new().with_tenant("acme"),
            Some(&as_caller("alice-token")),
        )
        .await
        .expect("list");
    assert!(listed.tasks.is_empty(), "{listed:?}");
}
