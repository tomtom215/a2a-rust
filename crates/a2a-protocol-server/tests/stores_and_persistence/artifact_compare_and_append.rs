// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Release audit F5: compare-and-append artifact deltas on SQLite and in-memory
//! stores.

#[path = "../support/artifact_compare_and_append.rs"]
mod shared;

use std::sync::Arc;

use a2a_protocol_server::store::TaskStore;
use a2a_protocol_types::task::TaskId;
use shared::{append_to_a_replaced_artifact, ids_and_texts, stale_part_append, stale_push, texts};

/// The same three cases on SQLite, two pools on one database file: two
/// processes on one host.
#[cfg(feature = "sqlite")]
mod sqlite {
    use super::*;
    use a2a_protocol_server::store::SqliteTaskStore;

    struct File(std::path::PathBuf);

    impl File {
        fn new(tag: &str) -> Self {
            let f =
                Self(std::env::temp_dir().join(format!("a2a-cas-{tag}-{}.db", std::process::id())));
            f.remove();
            f
        }
        fn url(&self) -> String {
            format!("sqlite://{}", self.0.display())
        }
        async fn replica(&self) -> Arc<dyn TaskStore> {
            Arc::new(SqliteTaskStore::new(&self.url()).await.expect("store"))
        }
        fn remove(&self) {
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
            }
        }
    }

    impl Drop for File {
        fn drop(&mut self) {
            self.remove();
        }
    }

    #[tokio::test]
    async fn a_stale_part_append_is_rewritten_whole() {
        let file = File::new("parts");
        let (a, b) = (file.replica().await, file.replica().await);
        stale_part_append(&*a, &*b).await;
        let stored = a
            .get(&TaskId::new("t-cas"))
            .await
            .expect("get")
            .expect("stored");
        assert_eq!(texts(&stored), [["p0", "b1"]]);
    }

    #[tokio::test]
    async fn a_stale_push_is_rewritten_whole() {
        let file = File::new("push");
        let (a, b) = (file.replica().await, file.replica().await);
        stale_push(&*a, &*b).await;
        let stored = a
            .get(&TaskId::new("t-cas"))
            .await
            .expect("get")
            .expect("stored");
        let ids: Vec<&str> = stored
            .artifacts
            .iter()
            .flatten()
            .map(|a| a.id.0.as_str())
            .collect();
        assert_eq!(ids, ["first", "from-b"]);
    }

    #[tokio::test]
    async fn a_part_for_a_replaced_artifact_is_not_appended_to_its_successor() {
        let file = File::new("replaced");
        let (a, b) = (file.replica().await, file.replica().await);
        append_to_a_replaced_artifact(&*a, &*b).await;
        let stored = a
            .get(&TaskId::new("t-cas"))
            .await
            .expect("get")
            .expect("stored");
        assert_eq!(
            ids_and_texts(&stored),
            (
                vec!["art".to_owned()],
                vec![vec!["p0".to_owned(), "b1".to_owned()]]
            )
        );
    }

    #[cfg(feature = "encryption")]
    #[tokio::test]
    async fn an_encrypted_record_stays_readable() {
        use a2a_protocol_server::store::TaskRepository;
        use a2a_protocol_server::store::encrypted::{
            AES_256_KEY_LEN, Aes256GcmCipher, EncryptedTaskStore,
        };
        let file = File::new("sealed");
        let cipher: Arc<dyn a2a_protocol_server::store::encrypted::AeadCipher> =
            Aes256GcmCipher::new("k1", [7; AES_256_KEY_LEN])
                .expect("cipher")
                .into_arc();
        let a = EncryptedTaskStore::from_arc(file.replica().await, Arc::clone(&cipher));
        let b = EncryptedTaskStore::from_arc(file.replica().await, cipher);
        stale_part_append(&a, &b).await;
        let stored = a
            .get(&TaskId::new("t-cas"))
            .await
            .expect("the record decrypts")
            .expect("stored");
        assert_eq!(texts(&stored), [["p0", "b1"]]);
    }
}

/// The in-memory store applies the same deltas in place, and two handlers in
/// one process can share it: the same two cases against one shared store.
mod in_memory {
    use super::*;
    use a2a_protocol_server::store::InMemoryTaskStore;

    #[tokio::test]
    async fn a_stale_part_append_is_rewritten_whole() {
        let shared: Arc<dyn TaskStore> = Arc::new(InMemoryTaskStore::new());
        stale_part_append(&*shared, &*shared).await;
        let stored = shared
            .get(&TaskId::new("t-cas"))
            .await
            .expect("get")
            .expect("stored");
        assert_eq!(texts(&stored), [["p0", "b1"]]);
    }

    #[tokio::test]
    async fn a_part_for_a_replaced_artifact_is_not_appended_to_its_successor() {
        let shared: Arc<dyn TaskStore> = Arc::new(InMemoryTaskStore::new());
        append_to_a_replaced_artifact(&*shared, &*shared).await;
        let stored = shared
            .get(&TaskId::new("t-cas"))
            .await
            .expect("get")
            .expect("stored");
        assert_eq!(
            ids_and_texts(&stored),
            (
                vec!["art".to_owned()],
                vec![vec!["p0".to_owned(), "b1".to_owned()]]
            )
        );
    }

    #[tokio::test]
    async fn a_stale_push_is_rewritten_whole() {
        let shared: Arc<dyn TaskStore> = Arc::new(InMemoryTaskStore::new());
        stale_push(&*shared, &*shared).await;
        let stored = shared
            .get(&TaskId::new("t-cas"))
            .await
            .expect("get")
            .expect("stored");
        let ids: Vec<&str> = stored
            .artifacts
            .iter()
            .flatten()
            .map(|a| a.id.0.as_str())
            .collect();
        assert_eq!(ids, ["first", "from-b"]);
    }
}
