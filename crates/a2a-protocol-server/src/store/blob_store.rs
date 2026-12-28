// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Pluggable object-storage seam for offloading large binary artifact payloads
//! out of relational task rows (PostgreSQL JSONB/TOAST, SQLite text blobs).
//!
//! Implement [`ArtifactBlobStore`] for Amazon S3, Google Cloud Storage,
//! Cloudflare R2, Azure Blob Storage, or an internal artifact service so raw
//! binary parts above [`ArtifactOffloadPolicy::min_inline_bytes`] are stored
//! externally and replaced with a presigned or canonical [`PartContent::Url`]
//! before the task snapshot or event log is persisted.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::RwLock;
use std::time::Duration;

use a2a_protocol_types::artifact::Artifact;
use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::message::PartContent;
use a2a_protocol_types::task::TaskId;
use sha2::{Digest, Sha256};

use super::capability::Durability;

/// Part metadata key recording the storage key of an offloaded binary blob.
pub const BLOB_KEY_METADATA: &str = "a2a.blob.key";
/// Part metadata key recording the lowercase hex SHA-256 digest of an offloaded blob.
pub const BLOB_SHA256_METADATA: &str = "a2a.blob.sha256";
/// Part metadata key recording the byte length of an offloaded blob.
pub const BLOB_BYTES_METADATA: &str = "a2a.blob.bytes";

/// Default inline threshold (`64 KiB`): raw parts at or above this size are
/// offloaded when an [`ArtifactBlobStore`] is attached.
pub const DEFAULT_MIN_INLINE_BYTES: usize = 64 * 1024;

/// Default presigned read URL lifetime (`15 minutes`).
pub const DEFAULT_PRESIGN_TTL: Duration = Duration::from_mins(15);

/// Boxed future returned by [`ArtifactBlobStore`] operations.
pub type BlobStoreFuture<'a, T> = Pin<Box<dyn Future<Output = A2aResult<T>> + Send + 'a>>;

/// Metadata describing an artifact payload stored in an [`ArtifactBlobStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BlobRef {
    /// Backend-specific object key (used for [`ArtifactBlobStore::get_blob`],
    /// [`ArtifactBlobStore::delete_blob`], and [`ArtifactBlobStore::presign_read_url`]).
    pub key: String,
    /// Canonical URI or download URL for the stored object.
    pub uri: String,
    /// Media type associated with the blob, if declared on the part.
    pub media_type: Option<String>,
    /// Exact payload length in bytes.
    pub byte_len: u64,
    /// Lowercase hex SHA-256 content digest.
    pub sha256_hex: String,
}

impl BlobRef {
    /// Creates a new [`BlobRef`].
    #[must_use]
    pub fn new(
        key: impl Into<String>,
        uri: impl Into<String>,
        media_type: Option<String>,
        byte_len: u64,
        sha256_hex: impl Into<String>,
    ) -> Self {
        Self {
            key: key.into(),
            uri: uri.into(),
            media_type,
            byte_len,
            sha256_hex: sha256_hex.into(),
        }
    }
}

/// Parameters for storing a binary artifact part in an [`ArtifactBlobStore`].
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct PutBlobRequest<'a> {
    /// Storage partition (`""` for single-tenant, or tenant/caller partition).
    pub partition: &'a str,
    /// Owning task identifier.
    pub task_id: &'a TaskId,
    /// Artifact identifier within the task.
    pub artifact_id: &'a str,
    /// Zero-based part index within the artifact update.
    pub part_index: usize,
    /// Optional MIME media type from [`Part::media_type`](a2a_protocol_types::message::Part::media_type).
    pub media_type: Option<&'a str>,
    /// Optional filename from [`Part::filename`](a2a_protocol_types::message::Part::filename).
    pub filename: Option<&'a str>,
    /// Raw binary bytes to store.
    pub bytes: &'a [u8],
}

impl<'a> PutBlobRequest<'a> {
    /// Constructs a [`PutBlobRequest`].
    #[must_use]
    pub const fn new(
        partition: &'a str,
        task_id: &'a TaskId,
        artifact_id: &'a str,
        part_index: usize,
        bytes: &'a [u8],
    ) -> Self {
        Self {
            partition,
            task_id,
            artifact_id,
            part_index,
            media_type: None,
            filename: None,
            bytes,
        }
    }

    /// Attaches an optional media type.
    #[must_use]
    pub const fn with_media_type(mut self, media_type: Option<&'a str>) -> Self {
        self.media_type = media_type;
        self
    }

    /// Attaches an optional filename.
    #[must_use]
    pub const fn with_filename(mut self, filename: Option<&'a str>) -> Self {
        self.filename = filename;
        self
    }
}

/// Policy controlling when binary artifact parts are offloaded to an
/// [`ArtifactBlobStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ArtifactOffloadPolicy {
    /// Raw byte parts whose length is `>= min_inline_bytes` are uploaded to
    /// the blob store and replaced with a `PartContent::Url` reference.
    /// Defaults to [`DEFAULT_MIN_INLINE_BYTES`] (`64 KiB`).
    pub min_inline_bytes: usize,
    /// Requested lifetime for presigned download URLs returned by
    /// [`ArtifactBlobStore::presign_read_url`]. Defaults to
    /// [`DEFAULT_PRESIGN_TTL`] (`15 minutes`).
    pub presign_ttl: Duration,
}

impl Default for ArtifactOffloadPolicy {
    fn default() -> Self {
        Self {
            min_inline_bytes: DEFAULT_MIN_INLINE_BYTES,
            presign_ttl: DEFAULT_PRESIGN_TTL,
        }
    }
}

impl ArtifactOffloadPolicy {
    /// Sets the minimum raw part size (in bytes) eligible for offload.
    #[must_use]
    pub const fn with_min_inline_bytes(mut self, bytes: usize) -> Self {
        self.min_inline_bytes = bytes;
        self
    }

    /// Sets the lifetime requested when presigning read URLs.
    #[must_use]
    pub const fn with_presign_ttl(mut self, ttl: Duration) -> Self {
        self.presign_ttl = ttl;
        self
    }
}

/// Object storage backend for offloading large binary artifact parts out of
/// the primary task database.
pub trait ArtifactBlobStore: Send + Sync + 'static {
    /// Uploads raw artifact bytes and returns a [`BlobRef`] naming the stored
    /// object.
    ///
    /// # Errors
    ///
    /// Returns an error if the upload fails.
    fn put_blob<'a>(&'a self, req: PutBlobRequest<'a>) -> BlobStoreFuture<'a, BlobRef>;

    /// Fetches the raw bytes stored under `key`, or `Ok(None)` if not found.
    ///
    /// # Errors
    ///
    /// Returns an error if the storage read fails.
    fn get_blob<'a>(&'a self, key: &'a str) -> BlobStoreFuture<'a, Option<Vec<u8>>>;

    /// Deletes the object stored under `key` (idempotent if already absent).
    ///
    /// # Errors
    ///
    /// Returns an error if the storage deletion fails.
    fn delete_blob<'a>(&'a self, key: &'a str) -> BlobStoreFuture<'a, ()>;

    /// Generates a time-limited presigned download URL for `key`, if supported
    /// by this backend. Defaults to `Ok(None)`, causing callers to use
    /// [`BlobRef::uri`] directly.
    ///
    /// # Errors
    ///
    /// Returns an error if signing the URL fails.
    fn presign_read_url<'a>(
        &'a self,
        _key: &'a str,
        _ttl: Duration,
    ) -> BlobStoreFuture<'a, Option<String>> {
        Box::pin(async { Ok(None) })
    }

    /// Whether stored blobs survive process restarts. Defaults to
    /// [`Durability::Unknown`].
    fn durability(&self) -> Durability {
        Durability::Unknown
    }
}

/// Process-local in-memory [`ArtifactBlobStore`] for tests and local
/// development.
#[derive(Debug, Default)]
pub struct InMemoryArtifactBlobStore {
    blobs: RwLock<HashMap<String, Vec<u8>>>,
    base_url: Option<String>,
}

impl InMemoryArtifactBlobStore {
    /// Creates an empty in-memory blob store emitting `mem://a2a-blobs/<key>`
    /// URIs.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Configures a base HTTPS URL (for example `"https://blobs.example.com"`)
    /// so [`presign_read_url`](ArtifactBlobStore::presign_read_url) returns
    /// deterministic presigned URLs for tests and local sandboxes.
    #[must_use]
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = Some(base_url.into().trim_end_matches('/').to_owned());
        self
    }

    /// Returns the number of blobs currently held in memory.
    #[must_use]
    pub fn len(&self) -> usize {
        self.blobs
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Returns `true` when no blobs are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

impl ArtifactBlobStore for InMemoryArtifactBlobStore {
    fn put_blob<'a>(&'a self, req: PutBlobRequest<'a>) -> BlobStoreFuture<'a, BlobRef> {
        let digest = sha256_hex(req.bytes);
        let partition_prefix = if req.partition.is_empty() {
            "default".to_owned()
        } else {
            sha256_hex(req.partition.as_bytes())[..16].to_owned()
        };
        let key = format!(
            "{partition_prefix}/{}/{}/{}-{}",
            req.task_id.0,
            req.artifact_id,
            req.part_index,
            &digest[..16]
        );
        let uri = match &self.base_url {
            Some(base) => format!("{base}/{key}"),
            None => format!("mem://a2a-blobs/{key}"),
        };
        let byte_len = req.bytes.len() as u64;
        let media_type = req.media_type.map(str::to_owned);
        let data = req.bytes.to_vec();
        Box::pin(async move {
            self.blobs
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(key.clone(), data);
            Ok(BlobRef::new(key, uri, media_type, byte_len, digest))
        })
    }

    fn get_blob<'a>(&'a self, key: &'a str) -> BlobStoreFuture<'a, Option<Vec<u8>>> {
        let key = key.to_owned();
        Box::pin(async move {
            Ok(self
                .blobs
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&key)
                .cloned())
        })
    }

    fn delete_blob<'a>(&'a self, key: &'a str) -> BlobStoreFuture<'a, ()> {
        let key = key.to_owned();
        Box::pin(async move {
            self.blobs
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&key);
            Ok(())
        })
    }

    fn presign_read_url<'a>(
        &'a self,
        key: &'a str,
        ttl: Duration,
    ) -> BlobStoreFuture<'a, Option<String>> {
        let url = self
            .base_url
            .as_ref()
            .map(|base| format!("{base}/{key}?ttl={}", ttl.as_secs()));
        Box::pin(async move { Ok(url) })
    }

    fn durability(&self) -> Durability {
        Durability::Volatile
    }
}

/// Offloads every `PartContent::Raw` part in `artifact` whose size meets
/// `policy.min_inline_bytes`, rewriting it in place to a `PartContent::Url`
/// backed by `blob_store` and recording digest/key metadata on the part.
///
/// Returns the number of parts offloaded.
///
/// # Errors
///
/// Returns an error if uploading a blob or generating a presigned URL fails.
pub async fn offload_artifact_raw_parts(
    blob_store: &dyn ArtifactBlobStore,
    policy: &ArtifactOffloadPolicy,
    partition: &str,
    task_id: &TaskId,
    artifact: &mut Artifact,
) -> A2aResult<usize> {
    let mut offloaded = 0usize;
    for (idx, part) in artifact.parts.iter_mut().enumerate() {
        let PartContent::Raw(ref bytes) = part.content else {
            continue;
        };
        if bytes.len() < policy.min_inline_bytes {
            continue;
        }
        let req = PutBlobRequest::new(partition, task_id, &artifact.id.0, idx, bytes.as_ref())
            .with_media_type(part.media_type.as_deref())
            .with_filename(part.filename.as_deref());
        let blob_ref = blob_store.put_blob(req).await?;
        let url = blob_store
            .presign_read_url(&blob_ref.key, policy.presign_ttl)
            .await?
            .unwrap_or(blob_ref.uri);
        part.content = PartContent::Url(url);
        let meta = part
            .metadata
            .get_or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
        if let Some(obj) = meta.as_object_mut() {
            obj.insert(
                BLOB_KEY_METADATA.to_owned(),
                serde_json::Value::String(blob_ref.key),
            );
            obj.insert(
                BLOB_SHA256_METADATA.to_owned(),
                serde_json::Value::String(blob_ref.sha256_hex),
            );
            obj.insert(
                BLOB_BYTES_METADATA.to_owned(),
                serde_json::Value::Number(blob_ref.byte_len.into()),
            );
        }
        offloaded += 1;
    }
    Ok(offloaded)
}

/// Offloads large binary artifact parts inside a [`StreamResponse`] before
/// persisting it to the event log and task snapshot.
///
/// # Errors
///
/// Propagates any [`ArtifactBlobStore`] error.
pub async fn offload_stream_response_raw_parts(
    blob_store: &dyn ArtifactBlobStore,
    policy: &ArtifactOffloadPolicy,
    partition: &str,
    task_id: &TaskId,
    response: &mut StreamResponse,
) -> A2aResult<usize> {
    match response {
        StreamResponse::ArtifactUpdate(update) => {
            offload_artifact_raw_parts(blob_store, policy, partition, task_id, &mut update.artifact)
                .await
        }
        StreamResponse::Task(task) => {
            let mut total = 0usize;
            if let Some(artifacts) = task.artifacts.as_mut() {
                for artifact in artifacts {
                    total += offload_artifact_raw_parts(
                        blob_store, policy, partition, task_id, artifact,
                    )
                    .await?;
                }
            }
            Ok(total)
        }
        _ => Ok(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use a2a_protocol_types::message::Part;

    #[tokio::test]
    async fn offloads_large_raw_parts_and_keeps_small_parts_inline() {
        let blobs = InMemoryArtifactBlobStore::new().with_base_url("https://blobs.example.com");
        let policy = ArtifactOffloadPolicy::default()
            .with_min_inline_bytes(16)
            .with_presign_ttl(Duration::from_secs(300));
        let mut artifact = Artifact::new(
            "art-1",
            vec![
                Part::raw(b"tiny".to_vec()),
                Part::raw(vec![0xAB; 64]).with_media_type("application/octet-stream"),
            ],
        );

        let count = offload_artifact_raw_parts(
            &blobs,
            &policy,
            "tenant-a",
            &TaskId::new("t-1"),
            &mut artifact,
        )
        .await
        .expect("offload");
        assert_eq!(count, 1);
        assert!(matches!(artifact.parts[0].content, PartContent::Raw(_)));
        let PartContent::Url(ref url) = artifact.parts[1].content else {
            panic!("expected large raw part to be rewritten to URL");
        };
        assert!(url.starts_with("https://blobs.example.com/"));
        assert!(url.ends_with("?ttl=300"));

        let key = artifact.parts[1]
            .metadata
            .as_ref()
            .and_then(|m| m.get(BLOB_KEY_METADATA))
            .and_then(serde_json::Value::as_str)
            .expect("blob key metadata");
        let stored = blobs.get_blob(key).await.expect("get").expect("present");
        assert_eq!(stored, vec![0xAB; 64]);
        blobs.delete_blob(key).await.expect("delete");
        assert!(blobs.get_blob(key).await.expect("get").is_none());
    }
}
