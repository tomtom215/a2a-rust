// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Live PostgreSQL audit WAL replay idempotency, legacy migration, and sharded privacy tests.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use a2a_audit::audit::{
    Appended, AuditLog, AuditStore, AuditWalConfig, AuditWalSpool, BoxFuture, LegalHold, Sealer,
};
#[cfg(feature = "encryption")]
use a2a_audit::audit::{NamedAppend, SubjectKey};
use a2a_protocol_extensions::audit::{AuditRecord, Checkpoint, kind};
#[cfg(feature = "encryption")]
use a2a_protocol_extensions::audit::{CheckpointSigner, SigningAlg};
use a2a_protocol_types::error::{A2aError, A2aResult};
#[cfg(feature = "encryption")]
use ring::rand::SystemRandom;
#[cfg(feature = "encryption")]
use ring::signature::Ed25519KeyPair;

fn temp_wal(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!("a2a-w1-02-{label}-{}.ndjson", uuid::Uuid::new_v4()))
}

#[tokio::test]
#[ignore = "requires live PostgreSQL via A2A_TEST_POSTGRES_URL"]
async fn p0_4b_postgres_wal_replay_idempotent_and_legacy_migration() {
    use a2a_audit::audit::PostgresAuditStore;
    use sqlx::postgres::PgPoolOptions;

    let admin_url = std::env::var("A2A_TEST_POSTGRES_URL")
        .expect("A2A_TEST_POSTGRES_URL must point at a live PostgreSQL server");
    let (base, _) = admin_url.rsplit_once('/').expect("database in URL");
    let db_name = format!("a2a_test_w1_02_{}", uuid::Uuid::new_v4().simple());
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&admin_url)
        .await
        .expect("admin pool");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE DATABASE \"{db_name}\""
    )))
    .execute(&admin)
    .await
    .expect("create scratch db");
    let db_url = format!("{base}/{db_name}");

    // Seed a legacy pre-0.17 `a2a_audit_records` table WITHOUT `wal_record_id` column!
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&db_url)
        .await
        .expect("scratch pool");
    sqlx::query(
        "CREATE TABLE a2a_audit_records (
            chain   TEXT   NOT NULL,
            seq     BIGINT NOT NULL CHECK (seq > 0),
            time_ms BIGINT NOT NULL,
            hash    TEXT   NOT NULL,
            record  TEXT   NOT NULL,
            PRIMARY KEY (chain, seq)
        )",
    )
    .execute(&pool)
    .await
    .expect("create legacy table");

    // `PostgresAuditStore::from_pool` must idempotently migrate `wal_record_id` + unique index!
    let pg = PostgresAuditStore::from_pool(pool)
        .await
        .expect("migrate legacy pg audit store");

    struct TogglePg {
        inner: PostgresAuditStore,
        fail: AtomicBool,
        allow: Mutex<usize>,
    }
    impl AuditStore for TogglePg {
        fn head<'a>(&'a self, c: &'a str) -> BoxFuture<'a, A2aResult<Option<(u64, String)>>> {
            self.inner.head(c)
        }
        fn append<'a>(&'a self, r: &'a AuditRecord) -> BoxFuture<'a, A2aResult<Appended>> {
            self.inner.append(r)
        }
        fn append_next<'a>(
            &'a self,
            chain: &'a str,
            seal: &'a Sealer<'a>,
        ) -> BoxFuture<'a, A2aResult<Option<AuditRecord>>> {
            let blocked = {
                let left = self.allow.lock().unwrap();
                *left == 0 && self.fail.load(Ordering::SeqCst)
            };
            if blocked {
                return Box::pin(async {
                    Err(A2aError::unavailable(
                        "postgres audit store: ERROR 25006: read-only transaction",
                    ))
                });
            }
            Box::pin(async move {
                let res = self.inner.append_next(chain, seal).await?;
                if res.is_some() {
                    let mut left = self.allow.lock().unwrap();
                    *left = left.saturating_sub(1);
                }
                Ok(res)
            })
        }
        fn read<'a>(
            &'a self,
            c: &'a str,
            a: u64,
            l: usize,
        ) -> BoxFuture<'a, A2aResult<Vec<AuditRecord>>> {
            self.inner.read(c, a, l)
        }
        fn chains(&self) -> BoxFuture<'_, A2aResult<Vec<String>>> {
            self.inner.chains()
        }
        fn put_checkpoint<'a>(&'a self, cp: &'a Checkpoint) -> BoxFuture<'a, A2aResult<()>> {
            self.inner.put_checkpoint(cp)
        }
        fn checkpoints<'a>(&'a self, c: &'a str) -> BoxFuture<'a, A2aResult<Vec<Checkpoint>>> {
            self.inner.checkpoints(c)
        }
        fn last_before<'a>(
            &'a self,
            c: &'a str,
            ms: i64,
        ) -> BoxFuture<'a, A2aResult<Option<(u64, String)>>> {
            self.inner.last_before(c, ms)
        }
        fn delete_through<'a>(&'a self, c: &'a str, s: u64) -> BoxFuture<'a, A2aResult<u64>> {
            self.inner.delete_through(c, s)
        }
        fn place_hold<'a>(&'a self, h: &'a LegalHold) -> BoxFuture<'a, A2aResult<()>> {
            self.inner.place_hold(h)
        }
        fn release_hold<'a>(&'a self, c: &'a str) -> BoxFuture<'a, A2aResult<bool>> {
            self.inner.release_hold(c)
        }
        fn holds(&self) -> BoxFuture<'_, A2aResult<Vec<LegalHold>>> {
            self.inner.holds()
        }
        fn find_by_wal_record_id<'a>(
            &'a self,
            c: &'a str,
            wid: &'a str,
        ) -> BoxFuture<'a, A2aResult<Option<AuditRecord>>> {
            self.inner.find_by_wal_record_id(c, wid)
        }
    }

    let wal_path = temp_wal("p0-4b-pg-idempotent");
    let toggle = Arc::new(TogglePg {
        inner: pg.clone(),
        fail: AtomicBool::new(true),
        allow: Mutex::new(0),
    });
    let wal = AuditWalSpool::open(
        &wal_path,
        AuditWalConfig::default()
            .with_compact_after_drained(32)
            .with_fsync(false),
    )
    .expect("open wal");
    let log = Arc::new(
        AuditLog::new(Arc::clone(&toggle) as Arc<dyn AuditStore>)
            .require_record(true)
            .with_wal_spool(wal),
    );

    for i in 0..3u32 {
        let mut r = AuditRecord::new("pg-tenant", kind::CALL);
        r.method = Some(format!("pg-op-{i}"));
        assert!(log.append_or_spool(r).await.is_err());
    }
    // Drain 2 of 3 records (< compact_after_drained=32) then crash before WAL compaction!
    *toggle.allow.lock().unwrap() = 2;
    assert_eq!(log.flush_pending().await, 1);
    drop(log);
    drop(toggle);

    // Restart over raw PostgresAuditStore with the uncompacted WAL (3 entries on disk).
    let reopened = AuditWalSpool::open(&wal_path, AuditWalConfig::default().with_fsync(false))
        .expect("reopen wal");
    assert_eq!(reopened.recovered_count(), 3);
    let restarted = Arc::new(
        AuditLog::new(Arc::new(pg.clone()) as Arc<dyn AuditStore>)
            .require_record(true)
            .with_wal_spool(reopened),
    );
    assert_eq!(restarted.flush_pending().await, 0);

    let exported = restarted.export("pg-tenant").await.expect("export pg");
    assert_eq!(
        exported.len(),
        3,
        "PG18 WAL replay after crash mid-drain MUST produce exactly 3 rows (0 duplicates): {exported:#?}"
    );
    assert!(
        restarted
            .verify("pg-tenant")
            .await
            .expect("verify")
            .is_intact()
    );

    // Also verify two concurrent replicas racing with the exact same explicit `walRecordId`!
    let mut raced = AuditRecord::new("pg-tenant", kind::CALL);
    raced.method = Some("concurrent-same-wal-id".into());
    raced.detail.insert(
        a2a_audit::audit::WAL_RECORD_ID_KEY.to_owned(),
        "race-wal-id-1".into(),
    );
    let r_a = Arc::new(AuditLog::new(Arc::new(pg.clone()) as Arc<dyn AuditStore>));
    let r_b = Arc::new(AuditLog::new(Arc::new(pg) as Arc<dyn AuditStore>));
    let (res_a, res_b) = tokio::join!(r_a.append(raced.clone()), r_b.append(raced),);
    let (sa, sb) = (res_a.expect("race a"), res_b.expect("race b"));
    assert_eq!(
        sa.seq, sb.seq,
        "concurrent duplicate walRecordId must resolve to the same seq"
    );
    assert_eq!(
        restarted.export("pg-tenant").await.expect("export 2").len(),
        4
    );
    assert!(
        restarted
            .verify("pg-tenant")
            .await
            .expect("verify 2")
            .is_intact()
    );

    drop(r_a);
    drop(r_b);
    drop(restarted);
    let _ = std::fs::remove_file(&wal_path);

    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS \"{db_name}\" WITH (FORCE)"
    )))
    .execute(&admin)
    .await
    .expect("drop scratch db");
    admin.close().await;
}

#[cfg(feature = "encryption")]
#[tokio::test]
#[ignore = "requires live PostgreSQL via A2A_TEST_POSTGRES_URL"]
async fn review_p0_4b_postgres_sharded_privacy_wal_replay_and_erasure() {
    use a2a_audit::audit::{AuditPrivacy, PostgresAuditStore};
    use a2a_protocol_extensions::audit::{Actor, replica_chain};
    use a2a_protocol_server::store::encrypted::{AeadCipher, Aes256GcmCipher};
    use sqlx::postgres::PgPoolOptions;

    let admin_url = std::env::var("A2A_TEST_POSTGRES_URL")
        .expect("A2A_TEST_POSTGRES_URL must point at a live PostgreSQL server");
    let (base, _) = admin_url.rsplit_once('/').expect("database in URL");
    let db_name = format!("a2a_test_w1_02_priv_{}", uuid::Uuid::new_v4().simple());
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&admin_url)
        .await
        .expect("admin pool");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE DATABASE \"{db_name}\""
    )))
    .execute(&admin)
    .await
    .expect("create scratch db");
    let db_url = format!("{base}/{db_name}");

    let pg = PostgresAuditStore::new(&db_url)
        .await
        .expect("pg audit store");
    let wal_path = temp_wal("pg-sharded-priv-replay");
    let wal_cipher: Arc<dyn AeadCipher> =
        Arc::new(Aes256GcmCipher::new("pg-wal-k", [31u8; 32]).expect("wal cipher"));
    let kek: Arc<dyn AeadCipher> =
        Arc::new(Aes256GcmCipher::new("pg-kek", [32u8; 32]).expect("kek"));

    let make_privacy = || AuditPrivacy::new(Arc::clone(&kek), "h1", [33u8; 32]).expect("privacy");

    struct TogglePrivPg {
        inner: PostgresAuditStore,
        fail: AtomicBool,
        allow: Mutex<usize>,
    }
    impl AuditStore for TogglePrivPg {
        fn head<'a>(&'a self, c: &'a str) -> BoxFuture<'a, A2aResult<Option<(u64, String)>>> {
            self.inner.head(c)
        }
        fn append<'a>(&'a self, r: &'a AuditRecord) -> BoxFuture<'a, A2aResult<Appended>> {
            self.inner.append(r)
        }
        fn append_next<'a>(
            &'a self,
            c: &'a str,
            s: &'a Sealer<'a>,
        ) -> BoxFuture<'a, A2aResult<Option<AuditRecord>>> {
            self.inner.append_next(c, s)
        }
        fn append_next_naming<'a>(
            &'a self,
            chain: &'a str,
            sids: &'a [String],
            seal: &'a Sealer<'a>,
        ) -> BoxFuture<'a, A2aResult<NamedAppend>> {
            let blocked = {
                let left = self.allow.lock().unwrap();
                *left == 0 && self.fail.load(Ordering::SeqCst)
            };
            if blocked {
                return Box::pin(async {
                    Err(A2aError::unavailable(
                        "postgres audit store: ERROR 25006: read-only transaction",
                    ))
                });
            }
            Box::pin(async move {
                let res = self.inner.append_next_naming(chain, sids, seal).await?;
                if matches!(res, NamedAppend::Stored(_)) {
                    let mut left = self.allow.lock().unwrap();
                    *left = left.saturating_sub(1);
                }
                Ok(res)
            })
        }
        fn read<'a>(
            &'a self,
            c: &'a str,
            a: u64,
            l: usize,
        ) -> BoxFuture<'a, A2aResult<Vec<AuditRecord>>> {
            self.inner.read(c, a, l)
        }
        fn find_by_wal_record_id<'a>(
            &'a self,
            c: &'a str,
            wid: &'a str,
        ) -> BoxFuture<'a, A2aResult<Option<AuditRecord>>> {
            self.inner.find_by_wal_record_id(c, wid)
        }
        fn chains(&self) -> BoxFuture<'_, A2aResult<Vec<String>>> {
            self.inner.chains()
        }
        fn put_checkpoint<'a>(&'a self, cp: &'a Checkpoint) -> BoxFuture<'a, A2aResult<()>> {
            self.inner.put_checkpoint(cp)
        }
        fn checkpoints<'a>(&'a self, c: &'a str) -> BoxFuture<'a, A2aResult<Vec<Checkpoint>>> {
            self.inner.checkpoints(c)
        }
        fn last_before<'a>(
            &'a self,
            c: &'a str,
            ms: i64,
        ) -> BoxFuture<'a, A2aResult<Option<(u64, String)>>> {
            self.inner.last_before(c, ms)
        }
        fn delete_through<'a>(&'a self, c: &'a str, s: u64) -> BoxFuture<'a, A2aResult<u64>> {
            self.inner.delete_through(c, s)
        }
        fn place_hold<'a>(&'a self, h: &'a LegalHold) -> BoxFuture<'a, A2aResult<()>> {
            self.inner.place_hold(h)
        }
        fn release_hold<'a>(&'a self, c: &'a str) -> BoxFuture<'a, A2aResult<bool>> {
            self.inner.release_hold(c)
        }
        fn holds(&self) -> BoxFuture<'_, A2aResult<Vec<LegalHold>>> {
            self.inner.holds()
        }
        fn supports_subject_keys(&self) -> bool {
            self.inner.supports_subject_keys()
        }
        fn subject_key<'a>(
            &'a self,
            c: &'a str,
            l: &'a str,
        ) -> BoxFuture<'a, A2aResult<Option<SubjectKey>>> {
            self.inner.subject_key(c, l)
        }
        fn subject_key_by_sid<'a>(
            &'a self,
            c: &'a str,
            s: &'a str,
        ) -> BoxFuture<'a, A2aResult<Option<SubjectKey>>> {
            self.inner.subject_key_by_sid(c, s)
        }
        fn subject_keys<'a>(&'a self, c: &'a str) -> BoxFuture<'a, A2aResult<Vec<SubjectKey>>> {
            self.inner.subject_keys(c)
        }
        fn put_subject_key<'a>(
            &'a self,
            c: &'a str,
            k: &'a SubjectKey,
        ) -> BoxFuture<'a, A2aResult<bool>> {
            self.inner.put_subject_key(c, k)
        }
        fn delete_subject_key<'a>(
            &'a self,
            c: &'a str,
            l: &'a str,
        ) -> BoxFuture<'a, A2aResult<Option<String>>> {
            self.inner.delete_subject_key(c, l)
        }
    }

    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).expect("pkcs8");
    let make_signer = || {
        CheckpointSigner::from_pkcs8(SigningAlg::EdDsa, "w1-02-pg-priv", pkcs8.as_ref())
            .expect("signer")
    };

    let toggle = Arc::new(TogglePrivPg {
        inner: pg.clone(),
        fail: AtomicBool::new(true),
        allow: Mutex::new(0),
    });
    let wal = AuditWalSpool::open_encrypted(
        &wal_path,
        AuditWalConfig::default()
            .with_compact_after_drained(32)
            .with_fsync(false),
        Arc::clone(&wal_cipher),
    )
    .await
    .expect("open encrypted wal");
    let log = Arc::new(
        AuditLog::new(Arc::clone(&toggle) as Arc<dyn AuditStore>)
            .with_signer(make_signer(), 1)
            .with_replica_id("pod-priv-1")
            .expect("replica")
            .with_privacy(make_privacy())
            .expect("privacy")
            .try_with_wal_spool(wal)
            .expect("try_with_wal_spool"),
    );

    // Spool 2 PII records while PG is read-only.
    for (idx, subject) in ["alice-pg@secret.test", "bob-pg@secret.test"]
        .into_iter()
        .enumerate()
    {
        let mut r = AuditRecord::new("pg-priv-tenant", kind::CALL);
        r.method = Some(format!("op-{idx}"));
        r.actor = Some(Actor::new(subject, Some("jwt".into())));
        assert!(log.append_or_spool(r).await.is_err());
    }
    // Drain only alice (1 of 2), leaving WAL uncompacted on disk, then simulate crash!
    *toggle.allow.lock().unwrap() = 1;
    assert_eq!(log.flush_pending().await, 1);
    drop(log);
    drop(toggle);

    // Erase alice BEFORE the crashed replica restarts and replays the uncompacted WAL!
    let admin_log = AuditLog::new(Arc::new(pg.clone()) as Arc<dyn AuditStore>)
        .with_privacy(make_privacy())
        .expect("admin privacy");
    admin_log
        .erase_subject("pg-priv-tenant", "alice-pg@secret.test", "gdpr-op")
        .await
        .expect("erase alice");
    let keys_before_replay = pg.subject_keys("pg-priv-tenant").await.expect("keys").len();

    // Restart replica over encrypted WAL: alice's already-committed entry must dedup
    // cleanly WITHOUT duplicating OR recreating alice's erased key, while bob drains once!
    let reopened = AuditWalSpool::open_encrypted(
        &wal_path,
        AuditWalConfig::default()
            .with_fail_on_corruption(true)
            .with_fsync(false),
        wal_cipher,
    )
    .await
    .expect("reopen enc wal");
    assert_eq!(reopened.recovered_count(), 2);

    let restarted = Arc::new(
        AuditLog::new(Arc::new(pg.clone()) as Arc<dyn AuditStore>)
            .with_signer(make_signer(), 1)
            .with_replica_id("pod-priv-1")
            .expect("replica")
            .with_privacy(make_privacy())
            .expect("privacy")
            .try_with_wal_spool(reopened)
            .expect("wal"),
    );
    assert_eq!(restarted.flush_pending().await, 0);

    let shard = replica_chain("pg-priv-tenant", "pod-priv-1").expect("shard");
    let shard_recs = restarted.export(&shard).await.expect("export shard");
    assert_eq!(
        shard_recs.len(),
        2,
        "sharded PG18 privacy WAL replay must contain exactly [alice, bob] with 0 duplicates: {shard_recs:#?}"
    );
    let report = restarted.verify(&shard).await.expect("verify shard");
    assert!(report.is_intact(), "shard verify failed: {report:?}");
    // Alice stays erased (revealed actor == ""), bob stays intact ("bob-pg@secret.test")!
    let rev0 = restarted
        .reveal(&shard_recs[0])
        .await
        .expect("reveal alice");
    assert!(
        rev0.erased.iter().any(|f| f == "actor"),
        "alice must stay erased after WAL replay: {rev0:?}"
    );
    let rev1 = restarted.reveal(&shard_recs[1]).await.expect("reveal bob");
    assert_eq!(
        rev1.record.actor.as_ref().map(|a| a.subject.as_str()),
        Some("bob-pg@secret.test")
    );
    // Only bob's key (plus whatever existed before replay) exists; alice's was NOT recreated!
    let keys_after_replay = pg
        .subject_keys("pg-priv-tenant")
        .await
        .expect("keys after")
        .len();
    assert_eq!(
        keys_after_replay, keys_before_replay,
        "alice's erased subject key must not be recreated (bob's key was already resolved before crash)"
    );

    drop(restarted);
    drop(admin_log);
    let _ = std::fs::remove_file(&wal_path);

    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS \"{db_name}\" WITH (FORCE)"
    )))
    .execute(&admin)
    .await
    .expect("drop scratch db");
    admin.close().await;
}
