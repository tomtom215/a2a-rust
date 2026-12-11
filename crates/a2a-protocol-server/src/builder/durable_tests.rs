// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! `Profile::LocalDevelopment`, `Profile::DurableProduction` and the report of
//! what a handler's profiles guarantee (adversarial review of 2026-11-13).

use crate::profile::Profile;
use crate::store::InMemoryTaskStore;
#[cfg(any(feature = "sqlite", feature = "signing"))]
use crate::store::{InMemoryHaltStore, InMemoryLeaseStore};
use crate::{BearerTokenAuthInterceptor, RequestHandlerBuilder, agent_executor};

struct Idle;
agent_executor!(Idle, |_ctx, _q| async { Ok(()) });

fn refusal(b: RequestHandlerBuilder) -> String {
    match b.build() {
        Err(crate::error::ServerError::Config(m)) => m,
        other => panic!("expected a refusal, got {:?}", other.map(|_| ())),
    }
}

fn authenticated() -> BearerTokenAuthInterceptor {
    BearerTokenAuthInterceptor::with_labelled_tokens([("t", "alice")])
}

/// Turn claims of a store of your own, kept in this process, that say what
/// they are given to say of themselves (X4-37).
pub(super) struct DeclaredClaims {
    inner: crate::store::InMemoryTurnClaims,
    durability: crate::store::Durability,
    serves: bool,
}

impl DeclaredClaims {
    pub(super) fn new(durability: crate::store::Durability, serves: bool) -> Self {
        Self {
            inner: crate::store::InMemoryTurnClaims::new(),
            durability,
            serves,
        }
    }
}

type Fut<'a, T> = std::pin::Pin<
    Box<dyn std::future::Future<Output = a2a_protocol_types::error::A2aResult<T>> + Send + 'a>,
>;

impl crate::store::TurnClaimStore for DeclaredClaims {
    fn claim<'a>(
        &'a self,
        scope: &'a str,
        task_id: &'a str,
        owner: &'a str,
        token: &'a str,
        ttl: std::time::Duration,
    ) -> Fut<'a, bool> {
        self.inner.claim(scope, task_id, owner, token, ttl)
    }
    fn release<'a>(&'a self, token: &'a str) -> Fut<'a, ()> {
        self.inner.release(token)
    }
    fn renew<'a>(
        &'a self,
        owner: &'a str,
        tokens: &'a [String],
        ttl: std::time::Duration,
    ) -> Fut<'a, Vec<crate::store::HeldClaim>> {
        self.inner.renew(owner, tokens, ttl)
    }
    fn request_cancel<'a>(&'a self, scope: &'a str, task_id: &'a str) -> Fut<'a, bool> {
        self.inner.request_cancel(scope, task_id)
    }
    fn sweep(&self, older_than: std::time::Duration) -> Fut<'_, u64> {
        self.inner.sweep(older_than)
    }
    fn durability(&self) -> crate::store::Durability {
        self.durability
    }
    fn serves_the_reaper(&self) -> bool {
        self.serves
    }
}

fn durable() -> RequestHandlerBuilder {
    RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_profile(Profile::DurableProduction)
}

#[test]
fn local_development_builds_in_memory_and_says_what_it_gives_up() {
    let h = RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_profile(Profile::LocalDevelopment)
        .build()
        .expect("nothing is required of a local build");
    let r = h.profile_report();
    assert_eq!(r.profiles, ["LocalDevelopment"]);
    assert_eq!(r.checked, Vec::<&str>::new(), "{r}");
    assert_eq!(r.disabled.len(), 1, "{r}");
    assert_eq!(r.disabled[0].0, "Profile::LocalDevelopment");
    assert!(r.disabled[0].1.contains("a restart loses them"), "{r}");
}

#[test]
fn local_development_is_refused_beside_a_production_profile() {
    for (profile, name) in [
        (Profile::Production, "Production"),
        (Profile::DurableProduction, "DurableProduction"),
    ] {
        let why = refusal(
            RequestHandlerBuilder::new(Idle)
                .without_agent_card()
                .with_profile(Profile::LocalDevelopment)
                .with_profile(profile),
        );
        assert!(why.contains("local-development"), "{why}");
        assert!(why.contains(name), "{why}");
    }
}

#[test]
fn durable_production_names_each_missing_piece() {
    let why = refusal(durable().with_task_store(InMemoryTaskStore::new()));
    assert!(why.contains("authenticating interceptor"), "{why}");

    let why = refusal(durable().with_interceptor(authenticated()));
    assert!(why.contains("with_task_store"), "{why}");

    let why = refusal(
        durable()
            .with_interceptor(authenticated())
            .with_task_store(InMemoryTaskStore::new()),
    );
    assert!(why.contains("the task store"), "{why}");
    assert!(why.contains("a restart loses every task"), "{why}");
}

/// Without the profile, an in-memory build is as it always was, and its
/// report is empty.
#[test]
fn without_a_profile_nothing_changes_and_nothing_is_claimed() {
    let h = RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .build()
        .unwrap();
    assert_eq!(h.profile_report().profiles, Vec::<&str>::new());
    assert_eq!(
        h.profile_report().to_string(),
        "no deployment profile: nothing was checked"
    );
}

/// A wrapper is asked about the store it wraps: an encrypted store over
/// memory is still in memory.
#[cfg(feature = "encryption")]
#[test]
fn a_wrapped_in_memory_store_is_still_refused() {
    use crate::store::encrypted::{AES_256_KEY_LEN, Aes256GcmCipher, EncryptedTaskStore};
    use std::sync::Arc;
    let cipher = Arc::new(Aes256GcmCipher::new("k", [1; AES_256_KEY_LEN]).unwrap());
    let why = refusal(
        durable()
            .with_interceptor(authenticated())
            .with_task_store(EncryptedTaskStore::new(InMemoryTaskStore::new(), cipher)),
    );
    assert!(why.contains("the task store"), "{why}");
}

/// The in-memory stores say they keep their contents in this process, the
/// tenant-aware one and the push outbox as well as the plain task store.
#[test]
fn the_in_memory_stores_say_they_are_process_local() {
    use crate::push::PushOutbox;
    use crate::store::TaskStore;
    assert!(InMemoryTaskStore::new().is_process_local());
    assert!(crate::store::TenantAwareInMemoryTaskStore::new().is_process_local());
    assert!(crate::push::InMemoryPushOutbox::new().is_process_local());
}

#[cfg(feature = "sqlite")]
#[cfg(test)]
#[path = "durable_sqlite_tests.rs"]
mod sqlite;

#[cfg(test)]
#[path = "capability_tests.rs"]
mod capability;

#[path = "key_binding_tests.rs"]
mod key_binding_tests;

/// A hatch that turns a guarantee off removes it from what was checked, and
/// is reported with what it gives up.
#[cfg(feature = "signing")]
#[test]
fn a_disabled_guarantee_is_not_also_listed_as_checked() {
    let pkcs8 =
        ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
    let signer = || {
        a2a_protocol_extensions::provenance::ContentSigner::ed25519("k", pkcs8.as_ref()).unwrap()
    };
    let production = || {
        RequestHandlerBuilder::new(Idle)
            .without_agent_card()
            .with_profile(Profile::Production)
            .with_interceptor(authenticated())
            .with_halt_store(InMemoryHaltStore::new())
            .with_lease_store(InMemoryLeaseStore::new())
            .with_turn_claims(crate::store::InMemoryTurnClaims::new())
            .with_content_signer(signer())
    };
    let shared_rule = |c: &&str| c.starts_with("over a task store several");
    let strict = production().build().unwrap();
    assert!(strict.profile_report().checked.iter().any(shared_rule));
    assert_eq!(strict.profile_report().disabled, Vec::new());

    let relaxed = production().allow_process_local_stores().build().unwrap();
    let r = relaxed.profile_report();
    assert!(!r.checked.iter().any(shared_rule), "{r}");
    assert_eq!(r.disabled.len(), 1, "{r}");
    assert_eq!(r.disabled[0].0, "allow_process_local_stores()");
}

/// `DurableProduction` keeps the push deliveries the outbox refuses, to
/// record them again (X3-9); without the profile they are attempted once
/// from memory, as documented.
#[cfg(feature = "sqlite")]
#[tokio::test]
async fn durable_production_keeps_the_deliveries_the_outbox_refuses() {
    struct Quiet;
    impl crate::push::PushSender for Quiet {
        fn send<'a>(
            &'a self,
            _: &'a str,
            _: &'a a2a_protocol_types::events::StreamResponse,
            _: &'a a2a_protocol_types::push::TaskPushNotificationConfig,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = a2a_protocol_types::error::A2aResult<()>>
                    + Send
                    + 'a,
            >,
        > {
            Box::pin(async { Ok(()) })
        }
    }
    let path = std::env::temp_dir().join(format!("a2a-durable-keep-{}.db", uuid::Uuid::new_v4()));
    let url = format!("sqlite:{}?mode=rwc", path.display());
    let store = crate::store::SqliteTaskStore::new(&url).await.unwrap();
    let kept = durable()
        .with_interceptor(authenticated())
        .with_task_store(store)
        .with_push_sender(Quiet)
        .share_tasks_across_callers()
        .build()
        .expect("a durable handler");
    assert!(kept.push_lanes.keeps_unrecorded());
    let plain = RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_push_sender(Quiet)
        .build()
        .unwrap();
    assert!(!plain.push_lanes.keeps_unrecorded());
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

/// X4-37 on PostgreSQL: turn claims opened over a pool alone
/// (`PostgresTurnClaims::from_pool`, public API) keep their rows in the
/// database but have no task table beside them, so the reaper's queries find
/// no task through them; the durable profile refuses them for that, as it
/// refuses the same claims over a SQLite file
/// (`each_claim_store_says_what_it_keeps_and_finds`). The task store's own
/// claims, over the same database, are what it builds with.
#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn durable_production_refuses_postgres_claims_opened_without_a_task_store() {
    use crate::store::{Durability, TaskStore as _, TurnClaimStore as _};
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let alone = crate::store::claim::PostgresTurnClaims::from_pool(
        sqlx::PgPool::connect(&url).await.unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(alone.durability(), Durability::Persistent);
    assert!(!alone.serves_the_reaper());
    let store = crate::store::TenantAwarePostgresTaskStore::new(&url)
        .await
        .unwrap();
    let own = store.turn_claims().expect("the task store's claims");
    assert_eq!(own.durability(), Durability::Persistent);
    assert!(own.serves_the_reaper());

    let why = refusal(
        durable()
            .with_interceptor(authenticated())
            .with_task_store(store.clone())
            .with_turn_claims(alone),
    );
    assert!(why.contains("`serves_the_reaper()` is `false`"), "{why}");
    let h = durable()
        .with_interceptor(authenticated())
        .with_task_store(store)
        .build()
        .expect("the task store's own claims");
    assert_eq!(h.profile_report().profiles, ["DurableProduction"]);
}
