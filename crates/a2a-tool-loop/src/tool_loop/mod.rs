// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Tool calling: a model, the tools it may call, and the bounded loop
//! between them, run as an A2A task (ADR 0022; feature `tool-loop`).
//!
//! A2A has no tool concept. It carries messages, tasks and artifacts
//! between agents; tool calling happens inside one task, between the
//! executor and its model. This module is that layer:
//!
//! ```text
//!  A2A client ──SendMessage──→ ToolLoopExecutor           one A2A task
//!                                   │
//!                                   ▼
//!                              ToolLoop::run               many model turns
//!                            ┌──────┴───────┐
//!                    model turn N   ──→  tool calls? ──no──→ answer + trace
//!                            ▲              │ yes
//!                            └── results ── ToolSet
//! ```
//!
//! - [`ToolModel`]: one completion turn, provider-neutral.
//!   [`OpenAiChatModel`] is the bundled one, for the chat-completions API
//!   (`OpenAI`, llama.cpp's llama-server, vLLM, Ollama).
//! - [`Tool`] and [`ToolSet`]: what the model may call. Each call carries
//!   an idempotency key, and a call repeated within a run to a tool that is
//!   not read-only is answered from the first (ADR 0026).
//! - [`ToolLoop`]: turns until the model answers without a call, bounded by
//!   [`with_max_turns`](ToolLoop::with_max_turns), with a tool's error sent
//!   back to the model as that call's result, and a call written as text
//!   recovered as a call.
//! - [`InferenceLimit`] and [`LimitedModel`]: at most so many turns in
//!   flight at one provider, shared by every loop that uses it; and
//!   [`ModelRetry`], a rate-limited turn sent again after the provider's
//!   `Retry-After`, inside the caller's budget (ADR 0048).
//! - [`ToolLoopExecutor`]: the loop as an [`AgentExecutor`](a2a_protocol_server::AgentExecutor),
//!   with the answer and a `tool-trace` artifact.
//!
//! Each model turn and each tool call has its own span, named as the
//! OpenTelemetry `GenAI` conventions name them (`chat {model}`,
//! `execute_tool {name}`) and opened inside the executor's `invoke_agent`
//! span. They record no prompt, argument or result.
//!
//! ```rust,no_run
//! use std::future::Future;
//! use std::pin::Pin;
//! use a2a_tool_loop::{
//!     OpenAiChatModel, Tool, ToolError, ToolInvocation, ToolLoop, ToolLoopExecutor, ToolSet,
//! };
//! use a2a_protocol_server::RequestHandlerBuilder;
//!
//! struct Clock;
//! impl Tool for Clock {
//!     fn name(&self) -> &str { "utc_now" }
//!     fn description(&self) -> &str { "The current UTC time, RFC 3339." }
//!     fn parameters(&self) -> serde_json::Value {
//!         serde_json::json!({"type": "object", "properties": {}})
//!     }
//!     fn read_only(&self) -> bool { true }
//!     fn call<'a>(
//!         &'a self,
//!         _call: ToolInvocation,
//!     ) -> Pin<Box<dyn Future<Output = Result<String, ToolError>> + Send + 'a>> {
//!         Box::pin(async { Ok("2026-10-20T12:00:00Z".to_owned()) })
//!     }
//! }
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let model = OpenAiChatModel::new("http://127.0.0.1:8080/v1", "qwen3:1.7b")?;
//! let tools = ToolSet::new().with(Clock)?;
//! let executor = ToolLoopExecutor::new(
//!     ToolLoop::new(model, tools).with_preamble("Call the tools yourself to answer."),
//! );
//! let handler = RequestHandlerBuilder::new(executor).without_agent_card().build()?;
//! # drop(handler); Ok(()) }
//! ```

mod answer;
#[cfg(any(feature = "audit", feature = "audit-ring"))]
mod audited;
mod drafts;
mod executor;
#[cfg(any(feature = "audit", feature = "audit-ring"))]
mod gdpr_adapter;
mod idempotency;
mod journal;
pub(crate) mod journal_codec;
mod journaling;
mod limit;
mod limits;
mod loop_error;
mod model;
mod openai;
mod openai_parse;
mod openai_stream;
mod policy;
mod recover;
mod retry;
mod run;
mod run_support;
mod schema;
mod steering;
mod tool;
mod trace;
mod turn;

pub use answer::{Answer, FINISH_REASON_LENGTH, FINISH_REASON_METADATA_KEY};
#[cfg(any(feature = "audit", feature = "audit-ring"))]
pub use audited::AuditedPolicy;
pub use drafts::{FLUSH_AFTER, FLUSH_BYTES, draft_artifact_id};
pub use executor::{ANSWER_ARTIFACT_ID, TRACE_ARTIFACT_ID, ToolLoopExecutor};
#[cfg(any(feature = "audit", feature = "audit-ring"))]
pub use gdpr_adapter::GdprStepJournal;
#[cfg(feature = "postgres")]
pub use journal::PostgresStepJournal;
#[cfg(feature = "sqlite")]
pub use journal::SqliteStepJournal;
pub use journal::{
    ActionReceipt, CHECKPOINT_VERSION, FinalAnswer, InMemoryStepJournal, JournalEntry,
    JournalError, JournalFuture, PendingApproval, Pins, ReceiptState, RunCheckpoint, RunOwner,
    RunSummary, SEALED_CHECKPOINT_PREFIX, StepJournal,
};
pub use limit::{InferenceLimit, LimitedModel};
pub use limits::{DEFAULT_CHECKPOINT_LIMIT, DEFAULT_REQUEST_LIMIT, DEFAULT_RESULT_LIMIT};
pub use loop_error::ApprovalNeeded;
pub use model::{
    ChatMessage, ChatRequest, ModelError, ModelTurn, TextSink, TokenUsage, ToolCall, ToolModel,
    ToolSpec,
};
pub use openai::{DEFAULT_MAX_RESPONSE_BYTES, DEFAULT_TIMEOUT, ERROR_BODY_LIMIT, OpenAiChatModel};
pub use policy::{
    PolicyDecision, PolicyRequest, TextCallRecovery, ToolPolicy, TraceContent, TrustedIdentity,
    call_digest,
};
pub use retry::ModelRetry;
pub use run::{DEFAULT_MAX_CALLS_PER_TURN, DEFAULT_MAX_TURNS, LoopError, ToolLoop};
pub use schema::ArgumentCheck;
pub use tool::{DuplicateTool, Tool, ToolError, ToolInvocation, ToolSet};
pub use trace::TRACE_LINE_LIMIT;
