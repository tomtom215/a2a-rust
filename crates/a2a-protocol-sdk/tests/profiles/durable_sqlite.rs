// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The durable profile over SQLite stores: what over a file is durable and
//! shared, and what in memory is refused. Split from `durable_tests.rs` at
//! the 500-line rule.

use std::sync::Arc;

use super::*;
use a2a_protocol_server::push::{InMemoryPushOutbox, SqlitePushConfigStore, SqlitePushOutbox};
use a2a_protocol_server::store::{LeaseStore as _, SqliteTaskStore};
use a2a_swarm::SqliteHaltStore;

/// A database file of its own for each call, removed by the guard.
struct Db(std::path::PathBuf);

impl Db {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!("a2a-durable-{}-{n}.db", std::process::id())))
    }

    fn url(&self) -> String {
        format!("sqlite://{}?mode=rwc", self.0.display())
    }
}

impl Drop for Db {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

async fn on_file(db: &Db) -> RequestHandlerBuilder {
    durable()
        .with_interceptor(authenticated())
        .with_task_store(SqliteTaskStore::new(&db.url()).await.unwrap())
}

#[tokio::test]
async fn a_task_store_over_a_file_builds_and_one_in_memory_does_not() {
    let db = Db::new();
    let h = on_file(&db).await.build().expect("a durable task store");
    let r = h.profile_report();
    assert_eq!(r.profiles, ["DurableProduction"]);
    assert!(r.checked.iter().any(|c| c.contains("task store")), "{r}");
    assert!(
        r.not_verifiable.iter().any(|c| c.contains("backed up")),
        "{r}"
    );

    let why = refusal(
        durable()
            .with_interceptor(authenticated())
            .with_task_store(SqliteTaskStore::new("sqlite::memory:").await.unwrap()),
    );
    assert!(why.contains("the task store"), "{why}");
}

#[tokio::test]
async fn halts_and_audit_kept_in_memory_are_refused() {
    let db = Db::new();
    let why = refusal(on_file(&db).await.with_halt_store(InMemoryHaltStore::new()));
    assert!(why.contains("the halt store"), "{why}");
    let why = refusal(
        on_file(&db)
            .await
            .with_lease_store(InMemoryLeaseStore::new()),
    );
    assert!(why.contains("the lease store"), "{why}");
    let halts = Db::new();
    on_file(&db)
        .await
        .with_halt_store(SqliteHaltStore::new(&halts.url()).await.unwrap())
        .build()
        .expect("a halt store over a file");
}

/// COR-09: a lease store over a SQLite file is durable, and the refusal of
/// one in memory names it. The file is the task store's (X4-32).
#[tokio::test]
async fn a_lease_store_over_a_sqlite_file_builds_and_one_in_memory_does_not() {
    let db = Db::new();
    let builder = on_file(&db).await;
    let leases = a2a_swarm::SqliteLeaseStore::new(&db.url()).await.unwrap();
    assert!(leases.claim_authority().is_some());
    builder
        .with_lease_store(leases)
        .build()
        .expect("a lease store over the task store's file");
    // Unnamed and named in-memory databases, opened by the store or passed
    // in as a pool: each is refused. A named one was taken for a file until
    // 2026-11-27.
    for url in [
        "sqlite::memory:",
        "sqlite:file:a2a-leases-named?mode=memory",
        "sqlite:file:a2a-leases-shared?mode=memory&cache=shared",
    ] {
        let pool = a2a_protocol_server::_internal::sqlite_pool::sqlite_pool(url)
            .await
            .unwrap();
        for store in [
            a2a_swarm::SqliteLeaseStore::new(url).await.unwrap(),
            a2a_swarm::SqliteLeaseStore::from_pool(pool).await.unwrap(),
        ] {
            let why = refusal(on_file(&db).await.with_lease_store(store));
            assert!(why.contains("the lease store"), "{url}: {why}");
            assert!(why.contains("SqliteLeaseStore over a file"), "{url}: {why}");
        }
    }
}

#[cfg(test)]
#[path = "durable_claim_authority.rs"]
mod claim_authority;

#[cfg(feature = "audit")]
#[tokio::test]
async fn an_audit_store_in_memory_is_refused() {
    use a2a_audit::{AuditLog, InMemoryAuditStore};
    let db = Db::new();
    let log = Arc::new(AuditLog::new(Arc::new(InMemoryAuditStore::new())));
    let why = refusal(on_file(&db).await.with_audit(log));
    assert!(why.contains("the audit store"), "{why}");
}

fn pushing_card() -> a2a_protocol_types::agent_card::AgentCard {
    let mut card = a2a_protocol_types::agent_card::AgentCard::new(
        "t",
        "0.0.0",
        a2a_protocol_types::agent_card::AgentInterface::jsonrpc("http://127.0.0.1:1"),
    )
    .with_description("A test agent")
    .with_skill(
        a2a_protocol_types::AgentSkill::new("test", "Test", "A test skill").with_tags(["test"]),
    )
    .with_security_schemes(std::collections::HashMap::from([(
        "bearer".to_owned(),
        a2a_protocol_types::security::SecurityScheme::Http(
            a2a_protocol_types::security::HttpAuthSecurityScheme::new("Bearer".to_owned()),
        ),
    )]));
    card.capabilities = card.capabilities.with_push_notifications(true);
    card
}

/// A card that promises push needs both the configs and the deliveries
/// owed to outlive the process.
#[tokio::test]
async fn push_needs_a_durable_config_store_and_outbox() {
    let db = Db::new();
    let why = refusal(
        on_file(&db)
            .await
            .with_agent_card(pushing_card())
            .with_push_sender(a2a_protocol_server::push::HttpPushSender::new()),
    );
    assert!(
        why.contains("needs a push-config store (with_push_config_store)"),
        "{why}"
    );

    let why = refusal(
        on_file(&db)
            .await
            .with_agent_card(pushing_card())
            .with_push_sender(a2a_protocol_server::push::HttpPushSender::new())
            .with_push_config_store(a2a_protocol_server::push::InMemoryPushConfigStore::new()),
    );
    assert!(why.contains("found the push-config store"), "{why}");

    let configs = Db::new();
    let with_configs = |b: RequestHandlerBuilder, url: String| async move {
        b.with_agent_card(pushing_card())
            .with_push_sender(a2a_protocol_server::push::HttpPushSender::new())
            .with_push_config_store(SqlitePushConfigStore::new(&url).await.unwrap())
    };
    let why = refusal(with_configs(on_file(&db).await, configs.url()).await);
    assert!(
        why.contains("needs a push outbox (with_push_outbox)"),
        "{why}"
    );

    let why = refusal(
        with_configs(on_file(&db).await, configs.url())
            .await
            .with_push_outbox(Arc::new(InMemoryPushOutbox::new())),
    );
    assert!(why.contains("the push outbox"), "{why}");

    let outbox = Db::new();
    // A durable outbox that bounds no tenant's backlog (X4-4).
    let why = refusal(
        with_configs(on_file(&db).await, configs.url())
            .await
            .with_push_outbox(Arc::new(
                SqlitePushOutbox::new(&outbox.url())
                    .await
                    .unwrap()
                    .without_quota(),
            )),
    );
    assert!(why.contains("keeps no per-tenant quota"), "{why}");
    with_configs(on_file(&db).await, configs.url())
        .await
        .with_push_outbox(Arc::new(
            SqlitePushOutbox::new(&outbox.url()).await.unwrap(),
        ))
        .build()
        .expect("durable configs and a durable outbox");
}

/// An outbox that keeps no reservations cannot keep the profile's promise
/// that an event is stored only once its deliveries are reserved (R-005),
/// however durable it is: refused, naming why.
#[tokio::test]
async fn push_needs_an_outbox_that_keeps_reservations() {
    use a2a_protocol_server::push::outbox::{
        ClaimedDelivery, NewDelivery, OutboxFuture, PushOutbox,
    };
    /// A file-backed outbox that answers no to reservations.
    struct Unreserving(SqlitePushOutbox);
    impl PushOutbox for Unreserving {
        fn durability(&self) -> a2a_protocol_server::store::Durability {
            self.0.durability()
        }
        fn record(&self, d: Vec<NewDelivery>, per_webhook: usize) -> OutboxFuture<'_, usize> {
            self.0.record(d, per_webhook)
        }
        fn claim<'a>(
            &'a self,
            owner: &'a str,
            max: usize,
            lease: std::time::Duration,
        ) -> OutboxFuture<'a, Vec<ClaimedDelivery>> {
            self.0.claim(owner, max, lease)
        }
        fn complete(&self, seq: i64) -> OutboxFuture<'_, ()> {
            self.0.complete(seq)
        }
        fn retry_after<'a>(
            &'a self,
            seq: i64,
            owner: &'a str,
            after: std::time::Duration,
        ) -> OutboxFuture<'a, ()> {
            self.0.retry_after(seq, owner, after)
        }
        fn pending(&self) -> OutboxFuture<'_, usize> {
            self.0.pending()
        }
        fn supports_reservations(&self) -> bool {
            false
        }
    }
    let (db, configs, outbox) = (Db::new(), Db::new(), Db::new());
    let why = refusal(
        on_file(&db)
            .await
            .with_agent_card(pushing_card())
            .with_push_sender(a2a_protocol_server::push::HttpPushSender::new())
            .with_push_config_store(SqlitePushConfigStore::new(&configs.url()).await.unwrap())
            .with_push_outbox(Arc::new(Unreserving(
                SqlitePushOutbox::new(&outbox.url()).await.unwrap(),
            ))),
    );
    assert!(why.contains("keeps no reservations"), "{why}");
}

/// Every SQLite store says whether it is in memory, and each wrapper that
/// forwards to a task store asks the store it wraps.
#[tokio::test]
async fn each_sqlite_store_and_wrapper_answers_from_its_database() {
    let memory = answers("sqlite::memory:").await;
    let f = Db::new();
    let file = answers(&f.url()).await;
    for ((name, in_memory), (_, on_file)) in memory.into_iter().zip(file) {
        assert!(
            in_memory,
            "the {name} store over sqlite::memory: says it is shared"
        );
        assert!(
            !on_file,
            "the {name} store over a file says it is in memory"
        );
    }
}

/// The traced wrapper, which exists with the `tracing` feature only.
#[cfg(feature = "tracing")]
#[tokio::test]
async fn the_traced_wrapper_asks_the_store_it_wraps() {
    let traced = a2a_protocol_server::_internal::TracedTaskStore::wrap(Arc::new(
        SqliteTaskStore::new("sqlite::memory:").await.unwrap(),
    ));
    assert!(
        traced.is_process_local(),
        "the traced wrapper does not forward"
    );
    let f = Db::new();
    let shared = a2a_protocol_server::_internal::TracedTaskStore::wrap(Arc::new(
        SqliteTaskStore::new(&f.url()).await.unwrap(),
    ));
    assert!(
        !shared.is_process_local(),
        "the traced wrapper calls a shared store process-local"
    );
}

/// An encrypted store over a database file is not in memory: the wrapper
/// asks the store it wraps, both ways.
#[cfg(feature = "encryption")]
#[tokio::test]
async fn an_encrypted_store_over_a_file_is_shared() {
    use a2a_protocol_server::store::TaskRepository;
    use a2a_protocol_server::store::encrypted::{
        AES_256_KEY_LEN, Aes256GcmCipher, EncryptedTaskStore,
    };
    let f = Db::new();
    let cipher = Arc::new(Aes256GcmCipher::new("k", [1; AES_256_KEY_LEN]).unwrap());
    let sealed = EncryptedTaskStore::new(SqliteTaskStore::new(&f.url()).await.unwrap(), cipher);
    assert!(!sealed.is_process_local());
}

/// What each SQLite store over `url` answers.
async fn answers(url: &str) -> Vec<(&'static str, bool)> {
    use a2a_protocol_server::push::{PushConfigStore, PushOutbox, SqlitePushConfigStore};
    use a2a_protocol_server::store::{HaltStore, TaskRepository};
    let task = SqliteTaskStore::new(url).await.unwrap();
    let tenant_task = SqliteTaskStore::new(url).await.unwrap();
    let halt = SqliteHaltStore::new(url).await.unwrap();
    let configs = SqlitePushConfigStore::new(url).await.unwrap();
    let tenant_configs = SqlitePushConfigStore::new(url).await.unwrap();
    let outbox = SqlitePushOutbox::new(url).await.unwrap();
    vec![
        ("task", task.is_process_local()),
        ("tenant task", tenant_task.is_process_local()),
        ("halt", halt.is_process_local()),
        ("push config", configs.is_process_local()),
        ("tenant push config", tenant_configs.is_process_local()),
        ("outbox", outbox.is_process_local()),
    ]
}

#[cfg(feature = "audit")]
#[tokio::test]
async fn the_audit_store_and_the_audited_wrapper_answer_too() {
    use a2a_audit::{AuditLog, AuditStore, SqliteAuditStore};

    let f = Db::new();
    assert!(
        SqliteAuditStore::new("sqlite::memory:")
            .await
            .unwrap()
            .is_process_local()
    );
    assert!(
        !SqliteAuditStore::new(&f.url())
            .await
            .unwrap()
            .is_process_local()
    );
    let audit_log = Arc::new(AuditLog::new(
        Arc::new(a2a_audit::InMemoryAuditStore::new()),
    ));
    let metrics: Arc<dyn a2a_protocol_server::metrics::Metrics> =
        Arc::new(a2a_protocol_server::metrics::NoopMetrics);
    let audited = a2a_protocol_server::audit_hook::AuditSink::wrap_task_store(
        Arc::clone(&audit_log),
        Arc::new(InMemoryTaskStore::new()),
        Arc::clone(&metrics),
    );
    assert!(
        audited.is_process_local(),
        "the audited wrapper does not forward"
    );
    // And over a store every replica shares, it says so.
    let shared = a2a_protocol_server::audit_hook::AuditSink::wrap_task_store(
        audit_log,
        Arc::new(SqliteTaskStore::new(&f.url()).await.unwrap()),
        metrics,
    );
    assert!(
        !shared.is_process_local(),
        "the audited wrapper calls a shared store process-local"
    );
}

/// An escape hatch is reported with what it gives up.
#[tokio::test]
async fn sharing_tasks_across_callers_is_reported() {
    let db = Db::new();
    let h = on_file(&db)
        .await
        .share_tasks_across_callers()
        .build()
        .unwrap();
    let r = h.profile_report();
    assert!(
        r.disabled
            .iter()
            .any(|(hatch, _)| *hatch == "share_tasks_across_callers()"),
        "{r}"
    );
    assert!(
        r.to_string()
            .contains("disabled by share_tasks_across_callers()"),
        "{r}"
    );
}

/// `sqlite::memory:` hands out turn claims but no other process can see
/// it, so the production profile does not hold it to the rules of a
/// shared task store. Before the task store said it was process-local,
/// an in-memory halt store beside it was refused as if it were shared.
#[tokio::test]
async fn an_in_memory_sqlite_task_store_is_not_taken_for_a_shared_one() {
    let b = RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_profile(Profile::Production)
        .with_interceptor(authenticated())
        .with_task_store(SqliteTaskStore::new("sqlite::memory:").await.unwrap())
        .with_halt_store(InMemoryHaltStore::new())
        .with_lease_store(InMemoryLeaseStore::new())
        .share_tasks_across_callers();
    // What is left to refuse is the missing signer, not the halt store.
    if cfg!(feature = "signing") {
        #[cfg(feature = "signing")]
        {
            let pkcs8 =
                ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
                    .unwrap();
            let signer =
                a2a_protocol_extensions::provenance::ContentSigner::ed25519("k", pkcs8.as_ref())
                    .unwrap();
            b.with_content_signer(signer)
                .build()
                .expect("not a shared store");
        }
    } else {
        let why = refusal(b);
        assert!(why.contains("content signer"), "{why}");
    }
}
