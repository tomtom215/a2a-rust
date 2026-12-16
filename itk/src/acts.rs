// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The ACTS system-under-test behaviours (ACTS §11.1).
//!
//! The ACTS conformance corpus (a2aproject/a2a-itk, `scenarios/acts/`) drives
//! the agent with plain-text messages that begin with a `tck-*` prefix and
//! expects each to produce a scripted outcome: complete, ask for input, fail,
//! stream an artifact in chunks, and so on. `../acts/sut-behaviors.yaml`
//! declares which prefixes this agent implements; the runner fails any test
//! needing one it does not declare. This module is the implementation, and
//! the two lists are kept identical.
//!
//! A follow-up turn need not repeat the prefix (`"here is more input"`), so
//! the behaviour of a continuation is the one the task's first message chose,
//! read back from the stored task's history.

use std::time::Duration;

use a2a_protocol_server::RequestContext;
use a2a_protocol_server::streaming::EventQueueWriter;
use a2a_protocol_types::artifact::Artifact;
use a2a_protocol_types::error::{A2aError, A2aResult};
use a2a_protocol_types::events::{StreamError, StreamResponse, TaskArtifactUpdateEvent};
use a2a_protocol_types::message::{Message, MessageId, MessageRole, Part};
use a2a_protocol_types::params::MessageSendParams;
use a2a_protocol_types::task::{Task, TaskState};

use crate::ItkExecutor;

/// Every behaviour this agent implements, by prefix. Longest first, so that
/// no prefix shadows a longer one that begins with it.
const BEHAVIOURS: [&str; 24] = [
    "tck-stream-input-required",
    "tck-user-artifact-echo",
    "tck-artifact-file-url",
    "tck-message-response",
    "tck-progress-update",
    "tck-artifact-shared",
    "tck-artifact-owned",
    "tck-input-required",
    "tck-stream-chunked",
    "tck-artifact-text",
    "tck-artifact-data",
    "tck-artifact-file",
    "tck-complete-task",
    "tck-auth-required",
    "tck-client-parse",
    "tck-hold-working",
    "tck-long-running",
    "tck-task-failure",
    "tck-stream-basic",
    "tck-reject-task",
    "tck-live-reject",
    "tck-multi-turn",
    "tck-live-echo",
    "tck-cancel",
];

/// How long `tck-long-running` stays in WORKING (the contract's `delay_ms`).
const LONG_RUNNING: Duration = Duration::from_millis(1000);

/// How long `tck-cancel` waits for its cancel before giving up, so a run
/// whose cancel never arrives does not leave the task running for ever.
const CANCEL_WAIT: Duration = Duration::from_secs(120);

fn texts(message: &Message) -> impl Iterator<Item = &str> {
    message.parts.iter().filter_map(Part::text_content)
}

fn prefix_of(text: &str) -> Option<&'static str> {
    let text = text.trim_start();
    BEHAVIOURS.iter().copied().find(|p| text.starts_with(p))
}

/// The behaviour this turn runs, and whether it is a continuation: from the
/// message's own text, else from the first user message in the stored task's
/// history that names one.
pub(crate) fn behaviour(ctx: &RequestContext) -> Option<(&'static str, bool)> {
    if let Some(user_msg) = ctx.user_message()
        && let Some(p) = texts(user_msg).find_map(prefix_of)
    {
        return Some((p, ctx.stored_task.is_some()));
    }
    let history = ctx.stored_task.as_ref()?.history.as_ref()?;
    history
        .iter()
        .filter(|m| m.role == MessageRole::User)
        .flat_map(texts)
        .find_map(prefix_of)
        .map(|p| (p, true))
}

/// Returns the behaviour prefix associated with `task` from its history.
fn task_behaviour(task: &Task) -> Option<&'static str> {
    let history = task.history.as_ref()?;
    history
        .iter()
        .filter(|m| m.role == MessageRole::User)
        .flat_map(texts)
        .find_map(prefix_of)
}

/// Ownership policy for client writes to existing artifacts:
/// - `tck-artifact-shared` allows collaborative client updates to agent artifacts.
/// - Everything else rejects client writes to non-user artifacts with `InvalidParamsError`.
pub(crate) fn allow_user_artifact_update(
    task: &Task,
    existing: &Artifact,
    _update: &TaskArtifactUpdateEvent,
) -> A2aResult<()> {
    if task_behaviour(task) == Some("tck-artifact-shared") {
        return Ok(());
    }
    if existing.role != Some(MessageRole::User) {
        return Err(A2aError::invalid_params(format!(
            "artifact '{}' is owned by the agent and cannot be modified by the client",
            existing.id
        )));
    }
    Ok(())
}

/// Live-input admission policy for `tck-live-reject`: declines any uplink message
/// containing the word `"reject"` (case-insensitive) with a caller-only `StreamError`.
#[allow(clippy::result_large_err)]
pub(crate) fn admit_live_input(task: &Task, params: &MessageSendParams) -> Result<(), StreamError> {
    if task_behaviour(task) == Some("tck-live-reject")
        && let Some(msg) = params.message.as_ref()
        && texts(msg).any(|t| {
            t.split_whitespace().any(|w| {
                w.trim_matches(|c: char| !c.is_alphanumeric())
                    .eq_ignore_ascii_case("reject")
            })
        })
    {
        return Err(StreamError::new("INVALID_PARAMS")
            .with_message("message declined by tck-live-reject")
            .with_reference_id(msg.id.0.clone()));
    }
    Ok(())
}

fn agent_message(ctx: &RequestContext, text: &str) -> Message {
    Message::new(
        MessageId::new(format!("acts-{}", crate::uuid_v4())),
        MessageRole::Agent,
        vec![Part::text(text)],
    )
    .with_task_id(ctx.task_id.clone())
    .with_context_id(ctx.context_id.clone())
}

async fn status(
    ctx: &RequestContext,
    queue: &dyn EventQueueWriter,
    state: TaskState,
    text: &str,
) -> A2aResult<()> {
    queue
        .write(ItkExecutor::status_event(ctx, state, Some(text.to_owned())))
        .await
}

async fn artifact(
    ctx: &RequestContext,
    queue: &dyn EventQueueWriter,
    id: &str,
    part: Part,
    append: bool,
    last_chunk: bool,
) -> A2aResult<()> {
    queue
        .write(StreamResponse::ArtifactUpdate(
            TaskArtifactUpdateEvent::new(
                ctx.task_id.clone(),
                ctx.context_id.clone(),
                Artifact::new(id, vec![part]),
            )
            .with_append(append)
            .with_last_chunk(last_chunk),
        ))
        .await
}

/// Runs `behaviour` for this turn.
pub(crate) async fn run(
    ctx: &RequestContext,
    queue: &dyn EventQueueWriter,
    behaviour: &'static str,
    continuation: bool,
) -> A2aResult<()> {
    use TaskState::{AuthRequired, Canceled, Completed, Failed, InputRequired, Rejected, Working};

    if behaviour == "tck-message-response" {
        // A direct reply: no task exists, so it names none (DM-FMT-003).
        let mut reply = agent_message(ctx, "tck-message-response ok");
        reply.task_id = None;
        return queue.write(StreamResponse::Message(reply)).await;
    }

    status(ctx, queue, Working, "working").await?;
    match behaviour {
        "tck-client-parse" => {
            let parsed = match crate::acts_client_parse::request(&ctx.message) {
                Ok(req) => crate::acts_client_parse::parse(req).await,
                Err(e) => Err(e),
            };
            match parsed {
                Ok(value) => {
                    artifact(ctx, queue, "parsed", Part::data(value), false, true).await?;
                    status(ctx, queue, Completed, "parsed").await
                }
                Err(e) => status(ctx, queue, Failed, &e).await,
            }
        }
        "tck-complete-task" => status(ctx, queue, Completed, "task completed").await,
        "tck-input-required" if continuation => {
            status(ctx, queue, Completed, "input received").await
        }
        "tck-input-required" => status(ctx, queue, InputRequired, "more input needed").await,
        "tck-auth-required" => status(ctx, queue, AuthRequired, "authentication needed").await,
        "tck-reject-task" => status(ctx, queue, Rejected, "task rejected").await,
        "tck-task-failure" => status(ctx, queue, Failed, "task failed on request").await,
        "tck-multi-turn" => {
            let done = texts(&ctx.message)
                .any(|t| t.split_whitespace().any(|w| w.eq_ignore_ascii_case("done")));
            if done {
                status(ctx, queue, Completed, "conversation complete").await
            } else {
                status(ctx, queue, InputRequired, "send 'done' to finish").await
            }
        }
        "tck-cancel" => {
            tokio::select! {
                () = ctx.cancellation_token.cancelled() => {
                    status(ctx, queue, Canceled, "task canceled").await
                }
                () = tokio::time::sleep(CANCEL_WAIT) => {
                    status(ctx, queue, Failed, "no cancel arrived").await
                }
            }
        }
        "tck-long-running" => {
            tokio::select! {
                () = ctx.cancellation_token.cancelled() => {
                    status(ctx, queue, Canceled, "task canceled").await
                }
                () = tokio::time::sleep(LONG_RUNNING) => {
                    status(ctx, queue, Completed, "long-running task completed").await
                }
            }
        }
        "tck-artifact-text" => {
            artifact(
                ctx,
                queue,
                "text",
                Part::text("generated text content"),
                false,
                true,
            )
            .await?;
            status(ctx, queue, Completed, "artifact produced").await
        }
        "tck-artifact-data" => {
            let data = serde_json::json!({"key": "value", "count": 1});
            artifact(ctx, queue, "data", Part::data(data), false, true).await?;
            status(ctx, queue, Completed, "artifact produced").await
        }
        "tck-artifact-file" => {
            let part = Part::raw(b"document content".as_slice())
                .with_filename("document.txt")
                .with_media_type("text/plain");
            artifact(ctx, queue, "file", part, false, true).await?;
            status(ctx, queue, Completed, "artifact produced").await
        }
        "tck-artifact-file-url" => {
            let part = Part::url("https://example.com/document.txt")
                .with_filename("document.txt")
                .with_media_type("text/plain");
            artifact(ctx, queue, "file-url", part, false, true).await?;
            status(ctx, queue, Completed, "artifact produced").await
        }
        "tck-stream-basic" => {
            artifact(
                ctx,
                queue,
                "stream",
                Part::text("streamed content"),
                false,
                true,
            )
            .await?;
            status(ctx, queue, Completed, "stream complete").await
        }
        "tck-stream-chunked" => {
            let chunks = ["chunk one ", "chunk two ", "chunk three"];
            for (i, chunk) in chunks.iter().enumerate() {
                artifact(
                    ctx,
                    queue,
                    "chunked",
                    Part::text(*chunk),
                    i > 0,
                    i + 1 == chunks.len(),
                )
                .await?;
            }
            status(ctx, queue, Completed, "stream complete").await
        }
        "tck-progress-update" => {
            status(ctx, queue, Working, "progress step 1").await?;
            status(ctx, queue, Working, "progress step 2").await?;
            status(ctx, queue, Completed, "progress complete").await
        }
        "tck-hold-working" => {
            let delay_ms = ctx
                .user_message()
                .and_then(|m| {
                    texts(m)
                        .next()
                        .and_then(|t| t.split_whitespace().nth(1))
                        .and_then(|s| s.parse::<u64>().ok())
                })
                .unwrap_or(5000);
            tokio::select! {
                () = ctx.cancellation_token.cancelled() => {
                    status(ctx, queue, Canceled, "task canceled").await
                }
                () = tokio::time::sleep(Duration::from_millis(delay_ms)) => {
                    status(ctx, queue, Completed, "hold complete").await
                }
            }
        }
        "tck-stream-input-required" if continuation => {
            status(ctx, queue, Completed, "resumed and completed").await
        }
        "tck-stream-input-required" => status(ctx, queue, InputRequired, "waiting for input").await,
        "tck-user-artifact-echo" => {
            let done = ctx.user_message().is_some_and(|m| {
                texts(m).any(|t| t.split_whitespace().any(|w| w.eq_ignore_ascii_case("done")))
            });
            if done {
                return status(ctx, queue, Completed, "user artifact echo complete").await;
            }
            let received: Vec<&str> = ctx
                .artifact_updates()
                .iter()
                .flat_map(|u| u.artifact.parts.iter().filter_map(Part::text_content))
                .collect();
            let reply = if received.is_empty() {
                "no-artifact".to_owned()
            } else {
                format!("artifact-received:{}", received.join(", "))
            };
            status(ctx, queue, InputRequired, &reply).await
        }
        "tck-artifact-owned" | "tck-artifact-shared" => {
            if continuation {
                let done = ctx.user_message().is_some_and(|m| {
                    texts(m).any(|t| t.split_whitespace().any(|w| w.eq_ignore_ascii_case("done")))
                });
                if done {
                    return status(ctx, queue, Completed, "artifact task complete").await;
                }
                let received: Vec<&str> = ctx
                    .artifact_updates()
                    .iter()
                    .flat_map(|u| u.artifact.parts.iter().filter_map(Part::text_content))
                    .collect();
                let reply = if received.is_empty() {
                    "artifact updated".to_owned()
                } else {
                    format!("artifact-received:{}", received.join(", "))
                };
                return status(ctx, queue, InputRequired, &reply).await;
            }
            let art_id = ctx
                .user_message()
                .and_then(|m| {
                    texts(m)
                        .next()
                        .and_then(|t| t.split_whitespace().nth(1))
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| "agent-artifact".to_owned());
            artifact(
                ctx,
                queue,
                &art_id,
                Part::text("agent content"),
                false,
                true,
            )
            .await?;
            status(ctx, queue, InputRequired, "artifact written").await
        }
        "tck-live-echo" | "tck-live-reject" => {
            let Some(inbox) = ctx.inbox() else {
                return status(ctx, queue, Failed, "live inbox unavailable").await;
            };
            let mut accepted: usize = 0;
            let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
            loop {
                tokio::select! {
                    () = ctx.cancellation_token.cancelled() => {
                        return status(ctx, queue, Canceled, "task canceled").await;
                    }
                    () = tokio::time::sleep_until(deadline) => {
                        return status(ctx, queue, Completed, "live exchange timed out").await;
                    }
                    steered = inbox.recv() => {
                        let Some(steered) = steered else {
                            return status(ctx, queue, Completed, "live inbox closed").await;
                        };
                        if let Some(msg) = steered.user_message() {
                            let is_done = texts(msg).any(|t| {
                                t.split_whitespace().any(|w| w.eq_ignore_ascii_case("done"))
                            });
                            if is_done {
                                return status(ctx, queue, Completed, "live-echo done").await;
                            }
                            accepted += 1;
                            status(ctx, queue, Working, &format!("live-echo:{accepted}")).await?;
                        }
                    }
                }
            }
        }
        other => {
            status(
                ctx,
                queue,
                Failed,
                &format!("behaviour {other} is declared but not handled"),
            )
            .await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::BEHAVIOURS;

    /// `acts/sut-behaviors.yaml` is what the runner believes; `BEHAVIOURS`
    /// is what this agent does. A prefix in one and not the other either
    /// fails tests the agent would pass or claims support it lacks.
    #[test]
    fn the_contract_file_declares_exactly_the_implemented_behaviours() {
        let contract = include_str!("../../acts/sut-behaviors.yaml");
        let mut declared: Vec<&str> = contract
            .lines()
            .filter_map(|l| l.trim().strip_prefix("- prefix: "))
            .map(|p| p.trim_matches('"'))
            .collect();
        declared.sort_unstable();
        let mut implemented = BEHAVIOURS.to_vec();
        implemented.sort_unstable();
        assert_eq!(declared, implemented);
    }

    #[test]
    fn no_prefix_shadows_a_longer_one() {
        for (i, short) in BEHAVIOURS.iter().enumerate() {
            for long in &BEHAVIOURS[i + 1..] {
                assert!(
                    !long.starts_with(short),
                    "{short} precedes {long}, which it would shadow"
                );
            }
        }
    }
}
