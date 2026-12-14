// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! How an SQL outbox stores a row's event: its JSON, or, with a
//! [`PushConfigCipher`], sealed the way the push-config stores seal configs
//! (`push::cipher`), under a context naming the row, so a sealed body moved
//! to another row does not open.

use std::sync::Arc;

use a2a_protocol_types::error::{A2aError, A2aResult};
use a2a_protocol_types::events::StreamResponse;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use crate::push::PushConfigCipher;

/// Marks a sealed body.
const SEALED_PREFIX: &str = "a2a-sealed:v1:";

/// Sealed or plain, as the store was built.
#[derive(Clone, Default)]
pub struct Body {
    cipher: Option<Arc<dyn PushConfigCipher>>,
}

impl std::fmt::Debug for Body {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Body")
            .field("sealed", &self.cipher.is_some())
            .finish()
    }
}

/// The context a row's body is sealed under.
pub fn context(tenant: &str, caller: Option<&str>, task_id: &str, delivery_id: &str) -> Vec<u8> {
    serde_json::json!(["a2a-push-outbox/v1", tenant, caller, task_id, delivery_id])
        .to_string()
        .into_bytes()
}

/// Why an outbox row's stored payload could not be decoded.
#[derive(Debug)]
pub enum DecodeError {
    /// Permanent payload corruption or unopenable ciphertext (bad base64,
    /// AEAD tag / rotated-out key / moved row, or corrupt JSON). Quarantining
    /// the row prevents head-of-line deadlocking subsequent FIFO deliveries.
    Poison(A2aError),
    /// Outbox encryption configuration mismatch (sealed row read by an
    /// unsealed outbox, or plain row read by a sealing outbox). Left
    /// unquarantined so a misconfigured replica cannot wipe valid fleet rows.
    ConfigMismatch(A2aError),
    /// Transient cipher/KMS unavailability (`err.is_unavailable()`). Released
    /// immediately so the row can be retried once the cipher recovers.
    Transient(A2aError),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Poison(e) | Self::ConfigMismatch(e) | Self::Transient(e) => {
                std::fmt::Display::fmt(e, f)
            }
        }
    }
}

impl Body {
    /// Whether bodies are sealed at rest with a [`PushConfigCipher`].
    pub const fn is_sealed(&self) -> bool {
        self.cipher.is_some()
    }

    /// Seals every body from now on with `cipher`.
    pub fn with_cipher(cipher: Arc<dyn PushConfigCipher>) -> Self {
        Self {
            cipher: Some(cipher),
        }
    }

    /// The text stored for `event`.
    pub async fn encode(&self, event: &StreamResponse, context: &[u8]) -> A2aResult<String> {
        let json = serde_json::to_string(event)
            .map_err(|e| A2aError::internal(format!("push outbox: serialize: {e}")))?;
        match &self.cipher {
            None => Ok(json),
            Some(cipher) => {
                let sealed = cipher.seal(json.into_bytes(), context).await?;
                Ok(format!("{SEALED_PREFIX}{}", STANDARD.encode(sealed)))
            }
        }
    }

    /// The event stored as `stored`. A sealed body without a cipher, and a
    /// plain one with a cipher, are refused: a store that seals never serves
    /// a body it did not seal.
    pub async fn decode(
        &self,
        stored: &str,
        context: &[u8],
    ) -> Result<StreamResponse, DecodeError> {
        let json = match (stored.strip_prefix(SEALED_PREFIX), &self.cipher) {
            (Some(sealed), Some(cipher)) => {
                let sealed = STANDARD.decode(sealed).map_err(|e| {
                    DecodeError::Poison(A2aError::internal(format!(
                        "push outbox: a sealed body is not base64: {e}"
                    )))
                })?;
                cipher.open(sealed, context).await.map_err(|e| {
                    if e.is_unavailable() {
                        DecodeError::Transient(e)
                    } else {
                        DecodeError::Poison(e)
                    }
                })?
            }
            (None, None) => stored.as_bytes().to_vec(),
            (Some(_), None) => {
                return Err(DecodeError::ConfigMismatch(A2aError::internal(
                    "push outbox: a body is sealed, and this outbox has no cipher",
                )));
            }
            (None, Some(_)) => {
                return Err(DecodeError::ConfigMismatch(A2aError::internal(
                    "push outbox: a body is stored unsealed in an outbox that seals them",
                )));
            }
        };
        #[cfg(any(feature = "encryption", feature = "auth-jwt", feature = "tool-loop"))]
        let json = zeroize::Zeroizing::new(json);
        serde_json::from_slice(&json).map_err(|e| {
            DecodeError::Poison(A2aError::internal(format!("push outbox: deserialize: {e}")))
        })
    }
}
