// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Shared helper for `cancel_keeps_concurrent_writes` across in-memory,
//! SQLite, and PostgreSQL stores.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use a2a_protocol_server::executor::AgentExecutor;
use a2a_protocol_server::request_context::RequestContext;
use a2a_protocol_server::store::{HistoryLimit, TaskStore};
use a2a_protocol_server::streaming::EventQueueWriter;
use a2a_protocol_server::{EventEmitter, RequestHandlerBuilder, SendMessageResult};
use a2a_protocol_types::Message;
use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::params::{CancelTaskParams, ListTasksParams, MessageSendParams};
use a2a_protocol_types::responses::{SendMessageResponse, TaskListResponse};
use a2a_protocol_types::task::{Task, TaskId, TaskState};

/// Parks the task at `INPUT_REQUIRED`; its cancel hook only says it ran.
struct Parks(Arc<AtomicBool>);

impl AgentExecutor for Parks {
    fn execute<'a>(
        &'a self,
        ctx: &'a RequestContext,
        queue: &'a dyn EventQueueWriter,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            EventEmitter::new(ctx, queue)
                .status(TaskState::InputRequired)
                .await
        })
    }

    fn cancel<'a>(
        &'a self,
        _ctx: &'a RequestContext,
        _queue: &'a dyn EventQueueWriter,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        self.0.store(true, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }
}

/// Once the cancel hook has run, the first write of `Canceled` is preceded by
/// a message appended to the stored task: another replica's write landing
/// between cancel's read and its write.
struct AppendsBeforeCancelsWrite {
    inner: Arc<dyn TaskStore>,
    hook_ran: Arc<AtomicBool>,
}

impl AppendsBeforeCancelsWrite {
    /// Writes the other replica's message first when `task` is cancel's write.
    async fn interleave(&self, task: &Task) -> A2aResult<()> {
        if task.status.state == TaskState::Canceled && self.hook_ran.swap(false, Ordering::SeqCst) {
            let stored = self.inner.get(&task.id).await?.expect("task is stored");
            self.inner
                .save_appending_history(
                    &stored,
                    &[Message::agent_text("from-replica-b", "written meanwhile")],
                    HistoryLimit::new(1024, usize::MAX),
                )
                .await?;
        }
        Ok(())
    }
}

impl a2a_protocol_server::store::TaskRepository for AppendsBeforeCancelsWrite {
    fn save<'a>(
        &'a self,
        task: &'a Task,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            self.interleave(task).await?;
            self.inner.save(task).await
        })
    }
    fn save_status_delta<'a>(
        &'a self,
        task: &'a Task,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            self.interleave(task).await?;
            self.inner.save_status_delta(task).await
        })
    }
    fn try_save_status_delta<'a>(
        &'a self,
        task: &'a Task,
    ) -> Pin<Box<dyn Future<Output = A2aResult<bool>> + Send + 'a>> {
        Box::pin(async move {
            self.interleave(task).await?;
            self.inner.try_save_status_delta(task).await
        })
    }
    fn get<'a>(
        &'a self,
        id: &'a TaskId,
    ) -> Pin<Box<dyn Future<Output = A2aResult<Option<Task>>> + Send + 'a>> {
        self.inner.get(id)
    }
    fn list<'a>(
        &'a self,
        params: &'a ListTasksParams,
    ) -> Pin<Box<dyn Future<Output = A2aResult<TaskListResponse>> + Send + 'a>> {
        self.inner.list(params)
    }
    fn insert_if_absent<'a>(
        &'a self,
        task: &'a Task,
    ) -> Pin<Box<dyn Future<Output = A2aResult<bool>> + Send + 'a>> {
        self.inner.insert_if_absent(task)
    }
    fn delete<'a>(
        &'a self,
        id: &'a TaskId,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        self.inner.delete(id)
    }
}

impl a2a_protocol_server::store::TaskStore for AppendsBeforeCancelsWrite {}

pub async fn cancel_keeps_the_concurrent_write(inner: Arc<dyn TaskStore>) {
    let hook_ran = Arc::new(AtomicBool::new(false));
    let handler = RequestHandlerBuilder::new(Parks(Arc::clone(&hook_ran)))
        .without_agent_card()
        .with_task_store(AppendsBeforeCancelsWrite {
            inner: Arc::clone(&inner),
            hook_ran,
        })
        .build()
        .expect("handler");
    let task_id = match handler
        .on_send_message(
            MessageSendParams::new(Message::user_text("m1", "start")),
            false,
            None,
        )
        .await
        .expect("send")
    {
        SendMessageResult::Response(SendMessageResponse::Task(t)) => {
            assert_eq!(t.status.state, TaskState::InputRequired);
            t.id
        }
        other => panic!("expected a task, got {other:?}"),
    };

    let canceled = handler
        .on_cancel_task(CancelTaskParams::new(task_id.0.clone()), None)
        .await
        .expect("cancel");
    assert_eq!(canceled.status.state, TaskState::Canceled);

    let stored = inner.get(&task_id).await.expect("get").expect("stored");
    assert_eq!(stored.status.state, TaskState::Canceled);
    let ids: Vec<&str> = stored
        .history
        .iter()
        .flatten()
        .map(|m| m.id.0.as_str())
        .collect();
    assert!(
        ids.contains(&"from-replica-b"),
        "cancel's write erased the message written meanwhile: {ids:?}"
    );
}
