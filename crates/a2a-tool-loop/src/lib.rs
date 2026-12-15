// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Bounded LLM tool-calling loop, OpenAI-compatible chat model client, durable
//! step journals, approval/audit tool policies, and OpenTelemetry `GenAI`
//! instrumentation for A2A agents.

#![deny(missing_docs)]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(clippy::all, clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
#![cfg_attr(test, allow(clippy::too_many_lines, clippy::unreachable))]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

#[macro_use]
mod trace;

pub(crate) mod crypto {
    #[cfg(not(all(feature = "crypto-ring", not(feature = "crypto-aws-lc-rs"))))]
    #[allow(unused_imports)]
    pub use aws_lc_rs::{aead, digest, error, hkdf, hmac, rand, signature};
    #[cfg(all(feature = "crypto-ring", not(feature = "crypto-aws-lc-rs")))]
    #[allow(unused_imports)]
    pub use ring::{aead, digest, error, hkdf, hmac, rand, signature};
}

pub(crate) mod telemetry;
pub mod tool_loop;

#[cfg(feature = "postgres")]
pub use tool_loop::PostgresStepJournal;
#[cfg(feature = "sqlite")]
pub use tool_loop::SqliteStepJournal;
pub use tool_loop::{
    ANSWER_ARTIFACT_ID, ActionReceipt, Answer, ApprovalNeeded, ArgumentCheck, CHECKPOINT_VERSION,
    ChatMessage, ChatRequest, DEFAULT_CHECKPOINT_LIMIT, DEFAULT_MAX_CALLS_PER_TURN,
    DEFAULT_MAX_RESPONSE_BYTES, DEFAULT_MAX_TURNS, DEFAULT_REQUEST_LIMIT, DEFAULT_RESULT_LIMIT,
    DEFAULT_TIMEOUT, DuplicateTool, ERROR_BODY_LIMIT, FINISH_REASON_LENGTH,
    FINISH_REASON_METADATA_KEY, FLUSH_AFTER, FLUSH_BYTES, FinalAnswer, InMemoryStepJournal,
    InferenceLimit, JournalEntry, JournalError, JournalFuture, LimitedModel, LoopError, ModelError,
    ModelRetry, ModelTurn, OpenAiChatModel, PendingApproval, Pins, PolicyDecision, PolicyRequest,
    ReceiptState, RunCheckpoint, RunOwner, RunSummary, SEALED_CHECKPOINT_PREFIX, StepJournal,
    TRACE_ARTIFACT_ID, TRACE_LINE_LIMIT, TextCallRecovery, TextSink, TokenUsage, Tool, ToolCall,
    ToolError, ToolInvocation, ToolLoop, ToolLoopExecutor, ToolModel, ToolPolicy, ToolSet,
    ToolSpec, TraceContent, TrustedIdentity, call_digest, draft_artifact_id,
};
#[cfg(feature = "audit")]
pub use tool_loop::{AuditedPolicy, GdprStepJournal};
