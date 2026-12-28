// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Signing what the server serves, and verifying what it is sent.
//!
//! With a signer configured
//! ([`RequestHandlerBuilder::with_content_signer`](crate::RequestHandlerBuilder::with_content_signer),
//! feature `signing`), every artifact, status message and direct reply the
//! server sends is signed (`a2a_protocol_extensions::provenance`) over exactly
//! what is sent: the events of a stream, a push, and the tasks and messages
//! `SendMessage`, `GetTask`, `ListTasks` and `CancelTask` return.
//!
//! On the way out, not when the executor writes: an artifact streamed in
//! chunks is merged by the store, and the merge keeps no chunk's signature
//! valid (the SQLite and PostgreSQL append deltas write the new parts
//! alone). Signed as it is served, each chunk on the stream verifies as that
//! chunk, and the stored artifact `GetTask` returns verifies as the whole.
//!
//! What is signed is what only the executor writes: artifacts, status
//! messages and direct replies. Not a task's history: a caller's message is
//! stored there as it arrived, and a caller may send one with role `agent`,
//! so signing agent-role history would sign the caller's words as the agent's
//! (found by review). Left as it is: content already carrying a signature,
//! such as another agent's artifact forwarded unchanged, whose signature is
//! the point.

use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::message::Message;
use a2a_protocol_types::responses::{SendMessageResponse, TaskListResponse};
use a2a_protocol_types::task::Task;

/// What the server signs content with: nothing, unless a signer or key provider
/// is set.
#[derive(Clone, Default)]
pub struct Outbound {
    #[cfg(feature = "signing")]
    signer: Option<OutboundSigner>,
}

#[cfg(feature = "signing")]
#[derive(Clone)]
enum OutboundSigner {
    Signer(std::sync::Arc<dyn a2a_protocol_types::signing::JwsSigner>),
    Provider(std::sync::Arc<dyn a2a_protocol_types::signing::KeyProvider>),
}

impl std::fmt::Debug for Outbound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Outbound")
            .field("signs", &self.signs())
            .finish()
    }
}

impl Outbound {
    /// Signing with any [`JwsSigner`](a2a_protocol_types::signing::JwsSigner)
    /// (local [`ContentSigner`](a2a_protocol_extensions::provenance::ContentSigner),
    /// [`LocalJwsSigner`](a2a_protocol_types::signing::LocalJwsSigner), or a
    /// remote KMS/HSM signer).
    #[cfg(feature = "signing")]
    pub fn signing(signer: impl a2a_protocol_types::signing::JwsSigner + 'static) -> Self {
        Self {
            signer: Some(OutboundSigner::Signer(std::sync::Arc::new(signer))),
        }
    }

    /// Signing with a rotating [`KeyProvider`](a2a_protocol_types::signing::KeyProvider).
    #[cfg(feature = "signing")]
    pub fn signing_with_provider(
        provider: std::sync::Arc<dyn a2a_protocol_types::signing::KeyProvider>,
    ) -> Self {
        Self {
            signer: Some(OutboundSigner::Provider(provider)),
        }
    }

    /// Whether anything is signed.
    #[cfg_attr(not(feature = "signing"), allow(clippy::unused_self))]
    pub const fn signs(&self) -> bool {
        #[cfg(feature = "signing")]
        {
            self.signer.is_some()
        }
        #[cfg(not(feature = "signing"))]
        {
            false
        }
    }

    /// Signs the content `event` carries.
    ///
    /// # Errors
    ///
    /// When content carries provenance that is not provenance, or cannot be
    /// signed.
    pub async fn sign_event(&self, event: &mut StreamResponse) -> A2aResult<()> {
        if !self.signs() {
            return Ok(());
        }
        match event {
            StreamResponse::Message(message) => self.sign(message).await,
            StreamResponse::StatusUpdate(update) => {
                if let Some(message) = update.status.message.as_mut() {
                    self.sign(message).await?;
                }
                Ok(())
            }
            StreamResponse::ArtifactUpdate(update) => self.sign(&mut update.artifact).await,
            StreamResponse::Task(task) => self.sign_task(task).await,
            // `StreamResponse` is `#[non_exhaustive]`; an event this does
            // not know carries no content it knows how to sign.
            _ => Ok(()),
        }
    }

    /// Signs a task's status message and artifacts; its history is left as
    /// stored (see the module docs).
    ///
    /// # Errors
    ///
    /// As [`sign_event`](Self::sign_event).
    pub async fn sign_task(&self, task: &mut Task) -> A2aResult<()> {
        if !self.signs() {
            return Ok(());
        }
        if let Some(message) = task.status.message.as_mut() {
            self.sign(message).await?;
        }
        for artifact in task.artifacts.iter_mut().flatten() {
            self.sign(artifact).await?;
        }
        Ok(())
    }

    /// Signs every task in a page.
    ///
    /// # Errors
    ///
    /// As [`sign_event`](Self::sign_event).
    pub async fn sign_page(&self, page: &mut TaskListResponse) -> A2aResult<()> {
        if !self.signs() {
            return Ok(());
        }
        for task in &mut page.tasks {
            self.sign_task(task).await?;
        }
        Ok(())
    }

    /// Signs what a blocking `SendMessage` returns.
    ///
    /// # Errors
    ///
    /// As [`sign_event`](Self::sign_event).
    pub async fn sign_response(&self, response: &mut SendMessageResponse) -> A2aResult<()> {
        if !self.signs() {
            return Ok(());
        }
        match response {
            SendMessageResponse::Task(task) => self.sign_task(task).await,
            SendMessageResponse::Message(message) => self.sign(message).await,
            // `#[non_exhaustive]`, as above.
            _ => Ok(()),
        }
    }

    #[cfg(feature = "signing")]
    async fn sign<C: a2a_protocol_extensions::provenance::Content + Send>(
        &self,
        content: &mut C,
    ) -> A2aResult<()> {
        use a2a_protocol_extensions::provenance::{
            provenance_of, sign_content_async, sign_content_with_provider,
        };
        let Some(signer) = &self.signer else {
            return Ok(());
        };
        if provenance_of(content)?.is_some_and(|p| p.signature.is_some()) {
            return Ok(());
        }
        match signer {
            OutboundSigner::Signer(s) => sign_content_async(content, &**s).await,
            OutboundSigner::Provider(p) => sign_content_with_provider(content, &**p).await,
        }
    }

    #[cfg(not(feature = "signing"))]
    #[allow(clippy::unnecessary_wraps, clippy::unused_self)]
    fn sign<C>(&self, _content: &mut C) -> impl std::future::Future<Output = A2aResult<()>> {
        std::future::ready(Ok(()))
    }
}

/// What the server checks an arriving message's signature against: nothing,
/// unless keys are set.
#[derive(Clone, Default)]
pub struct Inbound {
    #[cfg(feature = "signing")]
    keys: Option<std::sync::Arc<a2a_protocol_types::signing::Jwks>>,
    #[cfg(feature = "signing")]
    require_signed: bool,
    #[cfg(feature = "signing")]
    signature_policy: a2a_protocol_types::SignaturePolicy,
}

impl std::fmt::Debug for Inbound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut d = f.debug_struct("Inbound");
        #[cfg(feature = "signing")]
        {
            d.field("keys", &self.keys.as_ref().map(|k| k.keys.len()))
                .field("require_signed", &self.require_signed);
            if self.signature_policy != a2a_protocol_types::SignaturePolicy::HybridOrClassical {
                d.field("signature_policy", &self.signature_policy);
            }
        }
        d.finish()
    }
}

impl Inbound {
    /// Checking against `keys`.
    #[cfg(all(test, feature = "signing"))]
    pub fn verifying(keys: a2a_protocol_types::signing::Jwks) -> Self {
        Self::default().with_keys(keys)
    }

    /// Sets `keys` while preserving `require_signed` and `signature_policy`.
    #[cfg(feature = "signing")]
    pub fn with_keys(mut self, keys: a2a_protocol_types::signing::Jwks) -> Self {
        self.keys = Some(std::sync::Arc::new(keys));
        self
    }

    /// Refusing unsigned messages as well.
    #[cfg(feature = "signing")]
    pub const fn requiring_signatures(mut self) -> Self {
        self.require_signed = true;
        self
    }

    /// Enforces `policy` when verifying inbound provenance signatures.
    #[cfg(feature = "signing")]
    pub const fn with_signature_policy(
        mut self,
        policy: a2a_protocol_types::SignaturePolicy,
    ) -> Self {
        self.signature_policy = policy;
        self
    }

    /// What `message`'s signature shows.
    ///
    /// # Errors
    ///
    /// `InvalidParams` when its provenance is malformed, its signature does
    /// not verify against the keys or violates the configured
    /// [`SignaturePolicy`](a2a_protocol_types::SignaturePolicy), or it is
    /// unsigned and signatures are required.
    #[cfg(feature = "signing")]
    pub fn check(&self, message: &Message) -> A2aResult<crate::request_context::ContentCheck> {
        use a2a_protocol_extensions::provenance::{provenance_of, verify_content_with_policy};
        use a2a_protocol_types::error::A2aError;

        use crate::request_context::ContentCheck;
        let Some(keys) = &self.keys else {
            return Ok(ContentCheck::NotChecked);
        };
        let signed = provenance_of(message)?.is_some_and(|p| p.signature.is_some());
        if !signed {
            if self.require_signed {
                return Err(A2aError::invalid_params(
                    "this agent accepts only signed messages: the message carries no \
                     provenance signature (a2a-rust.com/provenance)",
                ));
            }
            return Ok(ContentCheck::Unsigned);
        }
        verify_content_with_policy(message, keys, self.signature_policy)
            .map(ContentCheck::Verified)
            .map_err(|e| {
                A2aError::invalid_params(format!(
                    "the message's provenance signature does not verify: {}",
                    e.message
                ))
            })
    }

    /// What `message`'s signature shows: without `signing`, never checked.
    // Equivalent mutant: cargo-mutants replaces the body with
    // `Ok(Default::default())`, and `ContentCheck`'s default is `NotChecked`,
    // the value written here. The gate also builds with every feature, where
    // this function is compiled out. No test can distinguish the two (ADR
    // 0006).
    #[cfg(not(feature = "signing"))]
    #[allow(clippy::unnecessary_wraps, clippy::unused_self)] // the signing build's shape
    pub const fn check(
        &self,
        _message: &Message,
    ) -> A2aResult<crate::request_context::ContentCheck> {
        Ok(crate::request_context::ContentCheck::NotChecked)
    }
}

/// A [`PushSender`](crate::push::PushSender) that signs each event before
/// handing it on.
#[cfg(feature = "signing")]
pub struct SigningPushSender {
    pub inner: std::sync::Arc<dyn crate::push::PushSender>,
    pub outbound: Outbound,
}

#[cfg(feature = "signing")]
impl crate::push::PushSender for SigningPushSender {
    fn send<'a>(
        &'a self,
        url: &'a str,
        event: &'a StreamResponse,
        config: &'a a2a_protocol_types::push::TaskPushNotificationConfig,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            let mut signed = event.clone();
            crate::projection::event(&mut signed, crate::projection::push_version(config));
            self.outbound.sign_event(&mut signed).await?;
            self.inner.send(url, &signed, config).await
        })
    }

    fn allows_private_urls(&self) -> bool {
        self.inner.allows_private_urls()
    }

    fn allows_webhook_url(&self, url: &str) -> bool {
        self.inner.allows_webhook_url(url)
    }

    fn requires_https(&self) -> bool {
        self.inner.requires_https()
    }

    fn max_delivery_duration(&self) -> Option<std::time::Duration> {
        self.inner.max_delivery_duration()
    }
}

#[cfg(test)]
#[path = "provenance_tests.rs"]
mod tests;
