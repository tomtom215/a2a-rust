// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Vendor-neutral durable-execution turn-checkpoint seam.
//!
//! Long-running A2A agents frequently run inside durable workflow engines such
//! as **Temporal**, **Restate**, **Google Cloud Workflows**, or **AWS Step
//! Functions**, or resume across `input-required` / `auth-required` pauses and
//! process restarts.
//!
//! [`TurnCheckpointStore`] exposes a minimal, vendor-neutral persistence seam
//! keyed by `(partition, task_id, turn_seq, step_id)` without pulling any
//! workflow SDK into `a2a-protocol-server`:
//!
//! - **Temporal:** map `task_id` to a Workflow ID, store deterministic
//!   activity output digests / cursor tokens in [`TurnCheckpoint::state_blob`],
//!   and use [`TurnCheckpoint::idempotency_token`] for activity deduplication.
//! - **Restate:** persist durable object / virtual object step checkpoints in
//!   Restate state or side-effect journals keyed by `(task_id, turn_seq, step_id)`.
//! - **Cloud Workflows / Step Functions:** record opaque resume tokens and
//!   callback URLs in [`TurnCheckpoint::metadata`] while sealing sensitive
//!   executor state in [`TurnCheckpoint::state_blob`] with an [`AeadCipher`].

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock};

use a2a_protocol_types::cipher::AeadCipher;
use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::task::TaskId;

use super::capability::Durability;
use super::tenant::TenantContext;

/// Boxed future returned by [`TurnCheckpointStore`] operations.
pub type CheckpointFuture<'a, T> = Pin<Box<dyn Future<Output = A2aResult<T>> + Send + 'a>>;

/// Durable execution checkpoint recorded by an [`AgentExecutor`](crate::AgentExecutor)
/// during a task turn.
///
/// The [`std::fmt::Debug`] implementation redacts [`state_blob`](Self::state_blob)
/// so serialized prompts, model outputs, or tool payloads cannot leak into logs.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TurnCheckpoint {
    /// Task this checkpoint belongs to.
    pub task_id: TaskId,
    /// Storage partition (`""` for single-tenant, or `TenantContext::partition()`).
    pub partition: String,
    /// Monotonic 1-based turn sequence number within the task.
    pub turn_seq: u64,
    /// Deterministic step or activity identifier within the turn.
    pub step_id: String,
    /// Optional idempotency token preventing duplicate external side effects on
    /// replay.
    pub idempotency_token: Option<String>,
    /// Opaque serialized executor / workflow state bytes.
    pub state_blob: Vec<u8>,
    /// Unix epoch milliseconds when the checkpoint was recorded.
    pub recorded_at_ms: i64,
    /// Optional non-secret workflow routing metadata (for example workflow run
    /// ID or engine identifier).
    pub metadata: Option<serde_json::Value>,
}

impl std::fmt::Debug for TurnCheckpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TurnCheckpoint")
            .field("task_id", &self.task_id)
            .field("partition", &self.partition)
            .field("turn_seq", &self.turn_seq)
            .field("step_id", &self.step_id)
            .field("idempotency_token", &self.idempotency_token)
            .field(
                "state_blob",
                &format_args!("<redacted, {} bytes>", self.state_blob.len()),
            )
            .field("recorded_at_ms", &self.recorded_at_ms)
            .field("metadata", &self.metadata)
            .finish()
    }
}

impl TurnCheckpoint {
    /// Creates a new turn checkpoint using the current [`TenantContext::partition()`].
    #[must_use]
    pub fn new(
        task_id: TaskId,
        turn_seq: u64,
        step_id: impl Into<String>,
        state_blob: Vec<u8>,
        recorded_at_ms: i64,
    ) -> Self {
        Self {
            task_id,
            partition: TenantContext::partition(),
            turn_seq,
            step_id: step_id.into(),
            idempotency_token: None,
            state_blob,
            recorded_at_ms,
            metadata: None,
        }
    }

    /// Sets an explicit partition override.
    #[must_use]
    pub fn with_partition(mut self, partition: impl Into<String>) -> Self {
        self.partition = partition.into();
        self
    }

    /// Attaches an idempotency token for deterministic replay deduplication.
    #[must_use]
    pub fn with_idempotency_token(mut self, token: impl Into<String>) -> Self {
        self.idempotency_token = Some(token.into());
        self
    }

    /// Attaches non-secret workflow routing metadata.
    #[must_use]
    pub fn with_metadata(mut self, metadata: serde_json::Value) -> Self {
        self.metadata = Some(metadata);
        self
    }
}

/// Computes canonical AEAD associated data binding a checkpoint's `state_blob`
/// to `(partition, task_id, turn_seq, step_id)`.
#[must_use]
pub fn checkpoint_aad(partition: &str, task_id: &TaskId, turn_seq: u64, step_id: &str) -> Vec<u8> {
    serde_json::json!([
        "a2a-turn-checkpoint/v1",
        partition,
        task_id.0,
        turn_seq,
        step_id
    ])
    .to_string()
    .into_bytes()
}

/// Durable storage trait for executor turn checkpoints.
///
/// All read and delete methods scope to the active [`TenantContext::partition()`].
pub trait TurnCheckpointStore: Send + Sync + 'static {
    /// Persists `checkpoint` idempotently by `(partition, task_id, turn_seq, step_id)`.
    ///
    /// # Errors
    ///
    /// Returns an error if sealing or persistence fails.
    fn save_checkpoint<'a>(&'a self, checkpoint: &'a TurnCheckpoint) -> CheckpointFuture<'a, ()>;

    /// Loads the highest-ordered checkpoint recorded for `task_id` in the
    /// active partition, or `Ok(None)` if none exists.
    ///
    /// # Errors
    ///
    /// Returns an error if storage read or decryption fails.
    fn load_latest_checkpoint<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> CheckpointFuture<'a, Option<TurnCheckpoint>>;

    /// Lists all checkpoints for `task_id` in the active partition, ordered by
    /// `(turn_seq ASC, step_id ASC)`.
    ///
    /// # Errors
    ///
    /// Returns an error if storage read or decryption fails.
    fn list_checkpoints<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> CheckpointFuture<'a, Vec<TurnCheckpoint>>;

    /// Deletes all checkpoints for `task_id` in the active partition and
    /// returns how many were removed.
    ///
    /// # Errors
    ///
    /// Returns an error if storage deletion fails.
    fn delete_checkpoints<'a>(&'a self, task_id: &'a TaskId) -> CheckpointFuture<'a, u64>;

    /// Whether checkpoints survive process restarts. Defaults to
    /// [`Durability::Unknown`].
    fn durability(&self) -> Durability {
        Durability::Unknown
    }

    /// Whether checkpoint `state_blob` payloads are sealed at rest with an
    /// [`AeadCipher`]. Defaults to `false`.
    fn seals_content(&self) -> bool {
        false
    }
}

type PartitionTaskKey = (String, String);
type StepKey = (u64, String);

/// Partition-isolated in-memory [`TurnCheckpointStore`] with optional
/// [`AeadCipher`] sealing at rest.
#[derive(Default)]
pub struct InMemoryTurnCheckpointStore {
    entries: RwLock<BTreeMap<PartitionTaskKey, BTreeMap<StepKey, TurnCheckpoint>>>,
    cipher: Option<Arc<dyn AeadCipher>>,
}

impl std::fmt::Debug for InMemoryTurnCheckpointStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InMemoryTurnCheckpointStore")
            .field("sealed", &self.cipher.is_some())
            .finish_non_exhaustive()
    }
}

impl InMemoryTurnCheckpointStore {
    /// Creates an empty in-memory checkpoint store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Seals every stored [`TurnCheckpoint::state_blob`] with `cipher` under
    /// [`checkpoint_aad`].
    #[must_use]
    pub fn with_cipher(mut self, cipher: Arc<dyn AeadCipher>) -> Self {
        self.cipher = Some(cipher);
        self
    }
}

impl TurnCheckpointStore for InMemoryTurnCheckpointStore {
    fn save_checkpoint<'a>(&'a self, checkpoint: &'a TurnCheckpoint) -> CheckpointFuture<'a, ()> {
        Box::pin(async move {
            let mut stored = checkpoint.clone();
            let active = TenantContext::partition();
            if stored.partition.is_empty() {
                stored.partition = active;
            } else if !active.is_empty() && stored.partition != active {
                return Err(a2a_protocol_types::error::A2aError::invalid_params(
                    "turn checkpoint partition does not match active tenant partition",
                ));
            }
            if let Some(cipher) = &self.cipher {
                let aad = checkpoint_aad(
                    &stored.partition,
                    &stored.task_id,
                    stored.turn_seq,
                    &stored.step_id,
                );
                stored.state_blob = cipher.seal(stored.state_blob, &aad).await?;
            }
            let task_key = (stored.partition.clone(), stored.task_id.0.clone());
            let step_key = (stored.turn_seq, stored.step_id.clone());
            self.entries
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entry(task_key)
                .or_default()
                .insert(step_key, stored);
            Ok(())
        })
    }

    fn load_latest_checkpoint<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> CheckpointFuture<'a, Option<TurnCheckpoint>> {
        Box::pin(async move {
            let task_key = (TenantContext::partition(), task_id.0.clone());
            let candidate = {
                let map = self
                    .entries
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                map.get(&task_key)
                    .and_then(|steps| steps.values().next_back().cloned())
            };
            let Some(mut cp) = candidate else {
                return Ok(None);
            };
            if let Some(cipher) = &self.cipher {
                let aad = checkpoint_aad(&cp.partition, &cp.task_id, cp.turn_seq, &cp.step_id);
                cp.state_blob = cipher.open(cp.state_blob, &aad).await?;
            }
            Ok(Some(cp))
        })
    }

    fn list_checkpoints<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> CheckpointFuture<'a, Vec<TurnCheckpoint>> {
        Box::pin(async move {
            let task_key = (TenantContext::partition(), task_id.0.clone());
            let items: Vec<TurnCheckpoint> = {
                let map = self
                    .entries
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                map.get(&task_key)
                    .map(|steps| steps.values().cloned().collect())
                    .unwrap_or_default()
            };
            let Some(cipher) = &self.cipher else {
                return Ok(items);
            };
            let mut opened = Vec::with_capacity(items.len());
            for mut cp in items {
                let aad = checkpoint_aad(&cp.partition, &cp.task_id, cp.turn_seq, &cp.step_id);
                cp.state_blob = cipher.open(cp.state_blob, &aad).await?;
                opened.push(cp);
            }
            Ok(opened)
        })
    }

    fn delete_checkpoints<'a>(&'a self, task_id: &'a TaskId) -> CheckpointFuture<'a, u64> {
        Box::pin(async move {
            let task_key = (TenantContext::partition(), task_id.0.clone());
            let removed = self
                .entries
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&task_key)
                .map_or(0, |steps| steps.len() as u64);
            Ok(removed)
        })
    }

    fn durability(&self) -> Durability {
        Durability::Volatile
    }

    fn seals_content(&self) -> bool {
        self.cipher.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_redacts_state_blob() {
        let cp = TurnCheckpoint::new(
            TaskId::new("t-1"),
            1,
            "tool-call-1",
            b"super-secret-prompt".to_vec(),
            1_700_000_000_000,
        );
        let dbg = format!("{cp:?}");
        assert!(!dbg.contains("super-secret-prompt"), "leaked secret: {dbg}");
        assert!(dbg.contains("<redacted, 19 bytes>"), "{dbg}");
    }

    #[tokio::test]
    async fn checkpoint_store_isolates_partitions_and_orders_turns() {
        let store = InMemoryTurnCheckpointStore::new();
        let id = TaskId::new("t-shared");
        TenantContext::scope("tenant-a", async {
            let cp1 = TurnCheckpoint::new(id.clone(), 1, "step-1", b"state-1".to_vec(), 100);
            let cp2 = TurnCheckpoint::new(id.clone(), 2, "step-1", b"state-2".to_vec(), 200);
            store.save_checkpoint(&cp1).await.unwrap();
            store.save_checkpoint(&cp2).await.unwrap();
            let latest = store.load_latest_checkpoint(&id).await.unwrap().unwrap();
            assert_eq!(latest.turn_seq, 2);
            assert_eq!(latest.state_blob, b"state-2");
            assert_eq!(store.list_checkpoints(&id).await.unwrap().len(), 2);

            // Cross-tenant partition override inside an active tenant scope fails closed.
            let forged = TurnCheckpoint::new(id.clone(), 3, "step-1", b"forged".to_vec(), 300)
                .with_partition("tenant-b");
            assert!(store.save_checkpoint(&forged).await.is_err());
        })
        .await;

        TenantContext::scope("tenant-b", async {
            assert!(store.load_latest_checkpoint(&id).await.unwrap().is_none());
            assert_eq!(store.delete_checkpoints(&id).await.unwrap(), 0);
        })
        .await;

        TenantContext::scope("tenant-a", async {
            assert_eq!(store.delete_checkpoints(&id).await.unwrap(), 2);
            assert!(store.load_latest_checkpoint(&id).await.unwrap().is_none());
        })
        .await;
    }

    #[cfg(feature = "encryption")]
    #[tokio::test]
    async fn checkpoint_store_seals_blobs_with_aead_cipher() {
        use crate::store::encrypted::Aes256GcmCipher;
        let cipher = Aes256GcmCipher::new("cp-k1", [0x42; 32])
            .expect("cipher")
            .into_arc();
        let store = InMemoryTurnCheckpointStore::new().with_cipher(cipher);
        assert!(store.seals_content());
        let id = TaskId::new("t-sealed");
        let cp = TurnCheckpoint::new(id.clone(), 1, "activity-1", b"sensitive-state".to_vec(), 42);
        store.save_checkpoint(&cp).await.unwrap();

        // Confirm raw stored bytes do not contain plaintext.
        {
            let map = store.entries.read().unwrap();
            let raw = map.values().next().unwrap().values().next().unwrap();
            assert_ne!(raw.state_blob, b"sensitive-state");
        }
        let loaded = store.load_latest_checkpoint(&id).await.unwrap().unwrap();
        assert_eq!(loaded.state_blob, b"sensitive-state");
    }
}
