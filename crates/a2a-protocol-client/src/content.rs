// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Verifying the provenance signatures on what an agent sends back
//! (ADR 0027).
//!
//! With keys set
//! ([`ClientBuilder::with_content_keys`](crate::ClientBuilder::with_content_keys),
//! feature `signing`), what the client receives is checked: in a stream's
//! events, and in the tasks and messages `send_message`, `get_task`,
//! `list_tasks` and `cancel_task` return.
//!
//! - Artifacts, status messages and direct replies, which only the agent
//!   writes, are verified whatever role a message claims; unsigned, they
//!   pass unless signatures are required.
//! - History messages are verified when they carry a signature and never
//!   required to: a task's history holds the caller's own messages, which
//!   no agent signs.
//!
//! Content whose signature does not verify, because it was altered or
//! signed by a key not in the set, fails the call with
//! [`ClientError::ContentNotVerified`]. Anyone able to alter content can
//! also remove its signature, so unsigned content is unverified, whoever
//! sent it. Only the content is covered: a task's state, an event's
//! `append` and `lastChunk`, and which task an artifact is attached to are
//! not signed.

use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::responses::{SendMessageResponse, TaskListResponse};
use a2a_protocol_types::task::Task;

use crate::error::ClientResult;

/// What received content is checked against: nothing, unless keys are set.
#[derive(Clone, Default)]
pub struct ContentKeys {
    #[cfg(feature = "signing")]
    keys: Option<std::sync::Arc<a2a_protocol_types::signing::Jwks>>,
    #[cfg(feature = "signing")]
    require_signed: bool,
    /// What the agent's cards are verified against: the keys the public card
    /// was verified with, which an extended card must verify against too
    /// (adversarial review N10, 2026-11-13).
    #[cfg(feature = "signing")]
    card: Option<std::sync::Arc<a2a_protocol_types::signing::Jwks>>,
    /// Signature policy enforced on content provenance and extended cards.
    #[cfg(feature = "signing")]
    signature_policy: a2a_protocol_types::SignaturePolicy,
}

impl std::fmt::Debug for ContentKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut d = f.debug_struct("ContentKeys");
        #[cfg(feature = "signing")]
        d.field("keys", &self.keys.as_ref().map(|k| k.keys.len()))
            .field("require_signed", &self.require_signed)
            .field("card_keys", &self.card.as_ref().map(|k| k.keys.len()))
            .field("signature_policy", &self.signature_policy);
        d.finish()
    }
}

impl ContentKeys {
    /// Checking content against `keys`, keeping the rest.
    #[cfg(feature = "signing")]
    #[must_use]
    pub fn with_keys(mut self, keys: a2a_protocol_types::signing::Jwks) -> Self {
        self.keys = Some(std::sync::Arc::new(keys));
        self
    }

    /// Verifying the agent's extended card against `keys`.
    #[cfg(feature = "signing")]
    #[must_use]
    pub fn with_card_keys(mut self, keys: a2a_protocol_types::signing::Jwks) -> Self {
        self.card = Some(std::sync::Arc::new(keys));
        self
    }

    /// Enforces `policy` when verifying content provenance and extended cards.
    #[cfg(feature = "signing")]
    #[must_use]
    pub const fn with_signature_policy(
        mut self,
        policy: a2a_protocol_types::SignaturePolicy,
    ) -> Self {
        self.signature_policy = policy;
        self
    }

    /// Verifies an extended card, as received, before anything is read from
    /// it: against the keys the client's card was verified with, when it was;
    /// a card with no signature, or none that verifies, is refused. With no
    /// card keys there is nothing to verify against, and the card passes.
    #[cfg(feature = "signing")]
    pub fn extended_card(&self, raw: &serde_json::Value) -> ClientResult<()> {
        let Some(keys) = &self.card else {
            return Ok(());
        };
        crate::discovery::verify_card_signatures(
            raw,
            &crate::discovery::CardFetchOptions::default()
                .with_signature_keys((**keys).clone())
                .with_signature_policy(self.signature_policy),
        )
    }

    /// Returns `true` when this client verifies extended agent card signatures
    /// against a raw JSON payload before deserializing fields.
    #[cfg_attr(not(feature = "signing"), allow(clippy::unused_self))]
    pub(crate) const fn has_card_keys(&self) -> bool {
        #[cfg(feature = "signing")]
        {
            self.card.is_some()
        }
        #[cfg(not(feature = "signing"))]
        {
            false
        }
    }

    /// Refusing unsigned content as well.
    #[cfg(feature = "signing")]
    pub const fn requiring_signatures(mut self) -> Self {
        self.require_signed = true;
        self
    }

    /// Checks the content `event` carries.
    pub fn event(&self, event: &StreamResponse) -> ClientResult<()> {
        match event {
            StreamResponse::Message(message) => self.check(message, "message", true),
            StreamResponse::StatusUpdate(update) => {
                update.status.message.as_ref().map_or(Ok(()), |message| {
                    self.check(message, "status message", true)
                })
            }
            StreamResponse::ArtifactUpdate(update) => {
                self.check(&update.artifact, "artifact", true)
            }
            StreamResponse::MessageUpdate(update) => {
                self.check(&update.message, "message update", false)
            }
            StreamResponse::Task(task) => self.task(task),
            _ => Ok(()),
        }
    }

    /// Checks a task's status message, artifacts and history.
    pub fn task(&self, task: &Task) -> ClientResult<()> {
        if let Some(message) = &task.status.message {
            self.check(message, "status message", true)?;
        }
        for artifact in task.artifacts.iter().flatten() {
            self.check(artifact, "artifact", true)?;
        }
        for message in task.history.iter().flatten() {
            self.check(message, "history message", false)?;
        }
        for entry in task.timeline.iter().flatten() {
            match entry.entry.as_ref() {
                Some(a2a_protocol_types::task::TimelineEntryContent::Message(message)) => {
                    self.check(message, "timeline message", false)?;
                }
                Some(a2a_protocol_types::task::TimelineEntryContent::Status(status)) => {
                    if let Some(message) = &status.message {
                        self.check(message, "timeline status message", false)?;
                    }
                }
                None | Some(_) => {}
            }
        }
        Ok(())
    }

    /// Checks every task in a page.
    pub fn page(&self, page: &TaskListResponse) -> ClientResult<()> {
        page.tasks.iter().try_for_each(|task| self.task(task))
    }

    /// Checks what a blocking send returned.
    pub fn response(&self, response: &SendMessageResponse) -> ClientResult<()> {
        match response {
            SendMessageResponse::Task(task) => self.task(task),
            SendMessageResponse::Message(message) => self.check(message, "message", true),
            _ => Ok(()),
        }
    }

    #[cfg(feature = "signing")]
    fn check<C: a2a_protocol_extensions::provenance::Content + Clone>(
        &self,
        content: &C,
        what: &str,
        required: bool,
    ) -> ClientResult<()> {
        use a2a_protocol_extensions::provenance::{provenance_of, verify_content_with_policy};

        use crate::error::ClientError;
        let Some(keys) = &self.keys else {
            return Ok(());
        };
        let signed = provenance_of(content)
            .map_err(|e| ClientError::ContentNotVerified(format!("{what}: {}", e.message)))?
            .is_some_and(|p| p.signature.is_some());
        if !signed {
            return if self.require_signed && required {
                Err(ClientError::ContentNotVerified(format!(
                    "{what} carries no provenance signature, and this client requires one"
                )))
            } else {
                Ok(())
            };
        }
        verify_content_with_policy(content, keys, self.signature_policy)
            .map(drop)
            .map_err(|e| ClientError::ContentNotVerified(format!("{what}: {}", e.message)))
    }

    #[cfg(not(feature = "signing"))]
    #[allow(clippy::unnecessary_wraps, clippy::unused_self)] // the signing build's shape
    const fn check<C>(&self, _content: &C, _what: &str, _required: bool) -> ClientResult<()> {
        Ok(())
    }
}

#[cfg(test)]
#[path = "content_tests.rs"]
mod tests;
