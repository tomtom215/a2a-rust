// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Live PostgreSQL post-quantum CNSA 2.0 v2 sealed audit backfill, GC, and erasure tests.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use a2a_protocol_extensions::audit::CheckpointSigner;
use a2a_protocol_server::audit::{
    AuditLog, AuditPrivacy, AuditStore, HMAC_SHA384_KEY_LEN, SEALED_PREFIX_V2,
};
use a2a_protocol_server::store::encrypted::{AES_256_KEY_LEN, Aes256GcmCipher};
use a2a_protocol_types::signing::SignaturePolicy;

#[tokio::test]
#[ignore = "requires a live PostgreSQL server (set A2A_TEST_POSTGRES_URL)"]
async fn postgres_cnsa20_v2_sealed_audit_backfill_gc_and_erasure() {
    use a2a_protocol_extensions::audit::{AuditRecord, kind};
    use a2a_protocol_server::audit::{PostgresAuditStore, SubjectKey, sid_marker, sid_marker_v2};
    use sqlx::postgres::PgPoolOptions;

    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let schema = format!(
        "pq_v2_{}_{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let admin = PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA \"{schema}\"")))
        .execute(&admin)
        .await
        .unwrap();

    let schema_for_hook = schema.clone();
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .after_connect(move |conn, _meta| {
            let s = schema_for_hook.clone();
            Box::pin(async move {
                sqlx::query(sqlx::AssertSqlSafe(format!("SET search_path TO \"{s}\"")))
                    .execute(conn)
                    .await?;
                Ok(())
            })
        })
        .connect(&url)
        .await
        .unwrap();

    // 1. Seed a pre-upgrade PostgresAuditStore schema with BOTH v1 and v2 sealed records
    sqlx::raw_sql(
        "CREATE TABLE a2a_audit_records (
            chain TEXT NOT NULL, seq BIGINT NOT NULL CHECK (seq > 0),
            time_ms BIGINT NOT NULL, hash TEXT NOT NULL, record TEXT NOT NULL,
            wal_record_id TEXT, PRIMARY KEY (chain, seq)
        );
        CREATE TABLE a2a_audit_checkpoints (
            chain TEXT NOT NULL, seq BIGINT NOT NULL, kind TEXT NOT NULL,
            checkpoint TEXT NOT NULL, PRIMARY KEY (chain, seq, kind)
        );
        CREATE TABLE a2a_audit_holds (
            chain TEXT PRIMARY KEY, reason TEXT NOT NULL, placed_at TEXT NOT NULL
        );
        CREATE TABLE a2a_audit_subject_keys (
            chain TEXT NOT NULL, lookup TEXT NOT NULL, sid TEXT NOT NULL, wrapped TEXT NOT NULL,
            PRIMARY KEY (chain, lookup), UNIQUE (chain, sid)
        );
        CREATE TABLE a2a_audit_chains (chain TEXT PRIMARY KEY);",
    )
    .execute(&pool)
    .await
    .unwrap();

    let mut pre_v1 = AuditRecord::new("acme", kind::CALL);
    pre_v1.detail.insert(
        "actor".into(),
        serde_json::json!(format!("{}ct1", sid_marker("sid-pre-v1"))),
    );
    pre_v1
        .seal(1, None, "2026-12-14T00:00:01.000Z".into())
        .unwrap();
    let mut pre_v2 = AuditRecord::new("acme", kind::CALL);
    pre_v2.detail.insert(
        "actor".into(),
        serde_json::json!(format!("{}ct2", sid_marker_v2("sid-pre-v2"))),
    );
    pre_v2
        .seal(
            2,
            Some(pre_v1.hash.clone()),
            "2026-12-14T00:00:02.000Z".into(),
        )
        .unwrap();

    for r in [&pre_v1, &pre_v2] {
        sqlx::query(
            "INSERT INTO a2a_audit_records (chain, seq, time_ms, hash, record)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(&r.chain)
        .bind(r.seq as i64)
        .bind(1_797_206_400_000_i64)
        .bind(&r.hash)
        .bind(serde_json::to_string(r).unwrap())
        .execute(&pool)
        .await
        .unwrap();
    }

    // Upgrade via PostgresAuditStore::from_pool -> backfills a2a_audit_subject_refs via regexp_matches!
    let store = Arc::new(PostgresAuditStore::from_pool(pool.clone()).await.unwrap());
    let backfilled: Vec<String> = sqlx::query_scalar(
        "SELECT sid FROM a2a_audit_subject_refs WHERE base_chain = 'acme' ORDER BY sid",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        backfilled,
        vec!["sid-pre-v1", "sid-pre-v2"],
        "Postgres regexp_matches backfill must index both v1 and v2 sealed sids"
    );

    // 2. Live AuditPrivacy::new_sha384 append, reveal, GC protection, and erasure on Postgres
    let kek: Arc<dyn a2a_protocol_server::store::encrypted::ContentCipher> =
        Arc::new(Aes256GcmCipher::new("pg-kek", [0x77; AES_256_KEY_LEN]).unwrap());
    let privacy = AuditPrivacy::new_sha384(kek, "pg-h384", [0x88; HMAC_SHA384_KEY_LEN]).unwrap();
    let pq_signer = CheckpointSigner::generate_ml_dsa_87("pg-cnsa-87").unwrap();
    let log = AuditLog::new(Arc::clone(&store) as Arc<dyn AuditStore>)
        .with_privacy(privacy)
        .unwrap()
        .with_signer(pq_signer, 1)
        .with_signature_policy(SignaturePolicy::Cnsa20);

    let mut live_rec = AuditRecord::new("live-tenant", kind::CALL);
    live_rec.actor = Some(a2a_protocol_extensions::audit::Actor::new(
        "pg-alice@example.com",
        Some("jwt".into()),
    ));
    let stored = log.append(live_rec).await.unwrap();
    assert!(
        stored
            .actor
            .as_ref()
            .unwrap()
            .subject
            .starts_with(SEALED_PREFIX_V2)
    );
    let keys = store.subject_keys("live-tenant").await.unwrap();
    assert_eq!(keys.len(), 1);
    assert!(
        !store
            .delete_subject_key_unless_named("live-tenant", &keys[0].lookup, &keys[0].sid, 0)
            .await
            .unwrap(),
        "Postgres GC must retain subject key referenced by live v2 sealed row"
    );
    // Unreferenced subject key IS deleted by GC
    let orphan = SubjectKey::new("orphan-lookup", "sid-orphan", "wrapped");
    store.put_subject_key("live-tenant", &orphan).await.unwrap();
    assert!(
        store
            .delete_subject_key_unless_named("live-tenant", "orphan-lookup", "sid-orphan", 0)
            .await
            .unwrap(),
        "Postgres GC must delete unreferenced subject key"
    );
    assert!(log.verify("live-tenant").await.unwrap().is_intact());

    let erasure = log
        .erase_subject("live-tenant", "pg-alice@example.com", "dpo")
        .await
        .unwrap();
    assert_eq!(erasure.sids.len(), 1);
    let revealed = log.reveal(&stored).await.unwrap();
    assert_eq!(revealed.erased, vec!["actor"]);

    pool.close().await;
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP SCHEMA \"{schema}\" CASCADE"
    )))
    .execute(&admin)
    .await;
    admin.close().await;
}
