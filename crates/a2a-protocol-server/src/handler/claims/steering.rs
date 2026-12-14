// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Steering messages across replicas (ADR 0036): handing one to the replica
//! that holds a task's claim, and moving what other replicas handed this one
//! into the inboxes of the turns it runs.
//!
//! The sender's replica stores the message for the claim
//! ([`TurnClaimStore::hand_steering`]); the claim's holder looks at what is
//! stored for its claims every renewal interval, and at once when the store
//! signals that a message arrived (PostgreSQL, when notifications are on). A
//! message stays stored until it is in the inbox, so a full inbox delays it
//! and never loses it; the store's queue is bounded by the same capacity, so
//! a task holds at most twice its inbox's capacity.

use std::collections::HashSet;
use std::sync::{Arc, Weak};
use std::time::Duration;

use a2a_protocol_types::task::TaskId;
use tokio::sync::broadcast::error::RecvError;

use super::TurnClaims;
use crate::error::ServerResult;
use crate::handler::RequestHandler;
use crate::metrics::Metrics;
use crate::metrics::control::steering as outcome;
use crate::steering::{Inbox, Refused, Steered, SteeringConfig};
use crate::store::claim::Handed;
use crate::store::tenant::TenantContext;

/// The most messages one look at the store reads, over every claim held.
const PEEK_LIMIT: usize = 256;

#[cfg(feature = "encryption")]
const SEALED_STEERING_PREFIX: &str = "a2a-sealed:v1:";

#[cfg(feature = "encryption")]
fn steering_aad(partition: &str, task_id: &str) -> Vec<u8> {
    serde_json::json!(["a2a-steering/v1", partition, task_id])
        .to_string()
        .into_bytes()
}

/// What a handler that takes steering does about its claims' stores.
pub struct SteeringSync {
    /// Whether to listen for the store's signal that a message arrived,
    /// beside looking every renewal interval.
    pub listen: bool,
    /// Where `received` and `unread` are counted.
    pub metrics: Arc<dyn Metrics>,
    /// Optional AEAD cipher opening sealed steering messages read from the store.
    #[cfg(feature = "encryption")]
    pub cipher: Option<Arc<dyn crate::store::encrypted::ContentCipher>>,
}

impl RequestHandler {
    /// Stores `steered` for the replica that holds the claim on `task_id`,
    /// in the current tenant and caller partition.
    ///
    /// # Errors
    ///
    /// The message cannot be written, or the store's.
    pub(in crate::handler) async fn hand_steering(
        &self,
        task_id: &TaskId,
        steered: &Steered,
        config: &SteeringConfig,
    ) -> ServerResult<Handed> {
        let Some(claims) = &self.turn_claims else {
            return Ok(Handed::Unsupported);
        };
        let partition = TenantContext::partition();
        let message = self
            .encode_steering_payload(&partition, &task_id.0, steered)
            .await?;
        Ok(claims
            .store
            .hand_steering(&partition, &task_id.0, &message, config.inbox_capacity())
            .await?)
    }

    #[cfg_attr(
        not(feature = "encryption"),
        allow(
            clippy::unused_async,
            clippy::unused_async_trait_impl,
            clippy::unused_self
        )
    )]
    async fn encode_steering_payload(
        &self,
        partition: &str,
        task_id: &str,
        steered: &Steered,
    ) -> ServerResult<String> {
        #[cfg(feature = "encryption")]
        if let Some(cipher) = &self.steering_cipher {
            use base64::Engine as _;
            let mut raw = zeroize::Zeroizing::new(serde_json::to_vec(steered)?);
            let aad = steering_aad(partition, task_id);
            let sealed = cipher.seal(std::mem::take(&mut *raw), &aad).await?;
            return Ok(format!(
                "{SEALED_STEERING_PREFIX}{}",
                base64::engine::general_purpose::STANDARD.encode(sealed)
            ));
        }
        let _ = (partition, task_id);
        Ok(serde_json::to_string(steered)?)
    }
}

/// One held turn's inbox together with the `(partition, task_id)` key needed to
/// authenticate sealed steering messages.
struct HeldInbox {
    token: String,
    partition: String,
    task_id: String,
    inbox: Arc<Inbox>,
}

impl TurnClaims {
    /// The claims whose turn has an inbox on this replica.
    fn inboxes(&self) -> Vec<HeldInbox> {
        self.held()
            .iter()
            .filter_map(|(token, held)| {
                let inbox = held.turn.as_ref()?.inbox()?;
                Some(HeldInbox {
                    token: token.clone(),
                    partition: held.partition.clone(),
                    task_id: held.task_id.0.clone(),
                    inbox: Arc::clone(inbox),
                })
            })
            .collect()
    }

    /// Moves what the store holds for this replica's claims into their
    /// turns' inboxes, oldest first, and deletes it from the store once it is
    /// there. A message that does not fit stays stored for the next look,
    /// with every later message for the same claim, so order is kept. One
    /// that cannot be read, or whose turn ended, is deleted and not retried.
    /// Failures are logged: the next look tries again.
    pub(super) async fn deliver_steering(&self) {
        let Some(sync) = &self.steering else { return };
        // One look at a time, so a signal and a poll do not both deliver one.
        let _serial = self.steering_look.lock().await;
        let inboxes = self.inboxes();
        if inboxes.is_empty() {
            return;
        }
        let tokens: Vec<String> = inboxes.iter().map(|h| h.token.clone()).collect();
        let pending = match self
            .store
            .peek_steering(&self.owner, &tokens, PEEK_LIMIT)
            .await
        {
            Ok(pending) => pending,
            Err(_e) => {
                trace_warn!(error = %_e, "steering messages not read; retrying next interval");
                return;
            }
        };
        let mut done = Vec::new();
        let mut full = HashSet::new();
        for item in pending {
            if full.contains(&item.token) {
                continue;
            }
            let Some(held) = inboxes.iter().find(|h| h.token == item.token) else {
                continue;
            };
            match decode_steering_payload(sync, &held.partition, &held.task_id, &item.message).await
            {
                Err(_e) => {
                    trace_warn!(error = %_e, "a stored steering message could not be decoded; dropped");
                    done.push(item.seq);
                }
                Ok(steered) => match held.inbox.try_push(steered) {
                    Ok(()) => {
                        sync.metrics.on_steering(outcome::RECEIVED);
                        done.push(item.seq);
                    }
                    Err(Refused::Full) => {
                        full.insert(item.token);
                    }
                    Err(Refused::Closed) => {
                        sync.metrics.on_steering(outcome::UNREAD);
                        done.push(item.seq);
                    }
                },
            }
        }
        if !done.is_empty()
            && let Err(_e) = self.store.ack_steering(&done).await
        {
            trace_warn!(error = %_e, "delivered steering messages not deleted from the store");
        }
    }
}

#[cfg_attr(not(feature = "encryption"), allow(clippy::unused_async))]
async fn decode_steering_payload(
    sync: &SteeringSync,
    partition: &str,
    task_id: &str,
    raw: &str,
) -> Result<Steered, String> {
    #[cfg(feature = "encryption")]
    if let Some(cipher) = &sync.cipher {
        use base64::Engine as _;
        let encoded = raw.strip_prefix(SEALED_STEERING_PREFIX).ok_or_else(|| {
            "unsealed steering payload refused when cipher is configured".to_owned()
        })?;
        let sealed = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|e| format!("invalid sealed steering base64: {e}"))?;
        let aad = steering_aad(partition, task_id);
        let plaintext = zeroize::Zeroizing::new(
            cipher
                .open(sealed, &aad)
                .await
                .map_err(|e| format!("steering decryption failed: {e}"))?,
        );
        return serde_json::from_slice(&plaintext).map_err(|e| e.to_string());
    }
    let _ = (sync, partition, task_id);
    serde_json::from_str::<Steered>(raw).map_err(|e| e.to_string())
}

/// Looks at the store for steering messages every `every`, and when the
/// store signals one, until the handler is dropped.
pub(super) async fn steering_loop(claims: Weak<TurnClaims>, every: Duration) {
    let mut signals = claims
        .upgrade()
        .filter(|claims| claims.steering.as_ref().is_some_and(|s| s.listen))
        .and_then(|claims| claims.store.steering_signals());
    let mut tick = tokio::time::interval(every);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        match signals.as_mut() {
            Some(rx) => tokio::select! {
                _ = tick.tick() => {}
                signal = rx.recv() => {
                    // A burst the channel dropped is looked at all the same.
                    if matches!(signal, Err(RecvError::Closed)) {
                        signals = None;
                    }
                }
            },
            None => {
                tick.tick().await;
            }
        }
        let Some(claims) = claims.upgrade() else {
            return;
        };
        // Bounded by the time to live, as a renewal is: a statement stuck on
        // a dead connection must not stop the looks that follow.
        let _ = tokio::time::timeout(claims.ttl, claims.deliver_steering()).await;
    }
}
