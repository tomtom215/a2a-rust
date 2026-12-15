// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! `Profile::RegulatedData` and declarations of external controls
//! (adversarial review of 2026-11-13).

use crate::profile::{ExternalControl, Profile};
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

/// The four declarations the profile needs.
#[cfg(all(feature = "audit", feature = "encryption"))]
fn declared(b: RequestHandlerBuilder) -> RequestHandlerBuilder {
    b.declare_external_control(
        ExternalControl::TrustedProxies,
        "none: TLS ends at the pod; no forwarded header is read",
    )
    .declare_external_control(
        ExternalControl::KeyCustody,
        "KEK in the cloud KMS, rotated yearly",
    )
    .declare_external_control(
        ExternalControl::Backups,
        "nightly, restore rehearsed quarterly",
    )
    .declare_external_control(ExternalControl::Retention, "purge_expired daily, 90 days")
}

#[test]
fn a_blank_declaration_is_refused_without_any_profile() {
    let why = refusal(
        RequestHandlerBuilder::new(Idle)
            .without_agent_card()
            .declare_external_control(ExternalControl::Backups, "  "),
    );
    assert!(
        why.contains("declaration of backups and restore says nothing"),
        "{why}"
    );
}

#[test]
fn regulated_data_is_refused_beside_local_development() {
    let why = refusal(
        RequestHandlerBuilder::new(Idle)
            .without_agent_card()
            .with_profile(Profile::LocalDevelopment)
            .with_profile(Profile::RegulatedData),
    );
    assert!(why.contains("RegulatedData"), "{why}");
}

#[test]
fn an_unauthenticated_handler_is_refused() {
    let why = refusal(
        RequestHandlerBuilder::new(Idle)
            .without_agent_card()
            .with_profile(Profile::RegulatedData),
    );
    assert!(why.contains("authenticating interceptor"), "{why}");
}

/// Without the features the profile needs, the refusal says which.
#[cfg(not(all(feature = "audit", feature = "encryption")))]
#[test]
fn without_audit_and_encryption_the_profile_names_the_features() {
    let why = refusal(
        RequestHandlerBuilder::new(Idle)
            .without_agent_card()
            .with_profile(Profile::RegulatedData)
            .with_interceptor(authenticated()),
    );
    assert!(why.contains("`audit` and `encryption` features"), "{why}");
}

#[cfg(all(feature = "audit", feature = "encryption"))]
mod complete {
    use std::sync::Arc;

    use super::*;
    use crate::audit::{AuditLog, AuditPrivacy, HMAC_KEY_LEN, InMemoryAuditStore};
    use crate::push::HttpPushSender;
    use crate::store::InMemoryTaskStore;
    use crate::store::TaskRepository;
    use crate::store::encrypted::{AES_256_KEY_LEN, Aes256GcmCipher, EncryptedTaskStore};

    fn cipher() -> Arc<Aes256GcmCipher> {
        Arc::new(Aes256GcmCipher::new("k", [3; AES_256_KEY_LEN]).unwrap())
    }

    fn log(required: bool, private: bool) -> Arc<AuditLog> {
        let mut log = AuditLog::new(Arc::new(InMemoryAuditStore::new())).require_record(required);
        if private {
            log = log
                .with_privacy(AuditPrivacy::new(cipher(), "h1", [4; HMAC_KEY_LEN]).unwrap())
                .unwrap();
        }
        Arc::new(log)
    }

    /// Everything the profile needs, but for what each test leaves out.
    fn regulated() -> RequestHandlerBuilder {
        declared(
            RequestHandlerBuilder::new(Idle)
                .without_agent_card()
                .with_profile(Profile::RegulatedData)
                .with_interceptor(authenticated())
                .share_tasks_across_callers()
                .with_audit(log(true, true))
                .with_task_store(EncryptedTaskStore::new(InMemoryTaskStore::new(), cipher()))
                .refuse_private_file_urls(),
        )
    }

    #[test]
    fn a_complete_configuration_builds_and_reports_its_declarations() {
        let h = regulated()
            .with_push_sender(HttpPushSender::new().https_only())
            .build()
            .expect("everything it needs is there");
        let r = h.profile_report();
        assert_eq!(r.profiles, ["RegulatedData"]);
        assert_eq!(r.declared.len(), 4, "{r}");
        assert!(
            r.not_verifiable.contains(&"each declaration is true"),
            "{r}"
        );
        let text = r.to_string();
        assert!(
            text.contains("declared, not verified: key custody: KEK in the cloud KMS"),
            "{text}"
        );
    }

    #[test]
    fn the_audit_log_must_be_set_required_and_private() {
        let unaudited = declared(
            RequestHandlerBuilder::new(Idle)
                .without_agent_card()
                .with_profile(Profile::RegulatedData)
                .with_interceptor(authenticated()),
        );
        assert!(refusal(unaudited).contains("needs an audit log (with_audit)"));
        let why = refusal(regulated().with_audit(log(false, true)));
        assert!(why.contains("require_record"), "{why}");
        let why = refusal(regulated().with_audit(log(true, false)));
        assert!(why.contains("with_privacy"), "{why}");
    }

    #[test]
    fn content_must_be_sealed_or_declared_encrypted_at_rest() {
        let plain = || regulated().with_task_store(InMemoryTaskStore::new());
        let why = refusal(plain());
        assert!(why.contains("sealed at rest"), "{why}");
        plain()
            .declare_external_control(ExternalControl::EncryptionAtRest, "LUKS on every volume")
            .build()
            .expect("declared encrypted at rest");
    }

    #[test]
    fn egress_must_refuse_private_addresses_and_plain_http() {
        let open_files = declared(
            RequestHandlerBuilder::new(Idle)
                .without_agent_card()
                .with_profile(Profile::RegulatedData)
                .with_interceptor(authenticated())
                .share_tasks_across_callers()
                .with_audit(log(true, true))
                .with_task_store(EncryptedTaskStore::new(InMemoryTaskStore::new(), cipher()))
                .allow_private_file_urls(),
        );
        assert!(refusal(open_files).contains("refuse_private_file_urls"));
        let why = refusal(
            regulated().with_push_sender(HttpPushSender::new().https_only().allow_private_urls()),
        );
        assert!(why.contains("allows private addresses"), "{why}");
        let why = refusal(regulated().with_push_sender(HttpPushSender::new().allow_http()));
        assert!(why.contains("plain HTTP"), "{why}");
    }

    #[test]
    fn each_external_control_must_be_declared() {
        for (left_out, name) in [
            (ExternalControl::TrustedProxies, "trusted proxies"),
            (ExternalControl::KeyCustody, "key custody"),
            (ExternalControl::Backups, "backups and restore"),
            (ExternalControl::Retention, "retention"),
        ] {
            let mut b = regulated();
            b.external_controls.retain(|(c, _)| *c != left_out);
            let why = refusal(b);
            assert!(
                why.contains(&format!("needs a declaration of {name}")),
                "{why}"
            );
        }
    }

    #[test]
    fn a_control_declared_twice_keeps_the_last_declaration() {
        let h = regulated()
            .declare_external_control(ExternalControl::Backups, "hourly snapshots")
            .build()
            .unwrap();
        let backups: Vec<_> = h
            .profile_report()
            .declared
            .iter()
            .filter(|(c, _)| *c == ExternalControl::Backups)
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(backups[0].1, "hourly snapshots");
    }

    /// The encrypted store says it seals, and the audited wrapper asks the
    /// store it wraps.
    #[test]
    fn sealing_is_answered_by_the_store_and_forwarded() {
        assert!(EncryptedTaskStore::new(InMemoryTaskStore::new(), cipher()).seals_content());
        assert!(!InMemoryTaskStore::new().seals_content());
        let audited = crate::audit::AuditedTaskStore {
            inner: Arc::new(EncryptedTaskStore::new(InMemoryTaskStore::new(), cipher())),
            log: log(false, false),
            metrics: Arc::new(crate::metrics::NoopMetrics),
        };
        assert!(
            audited.seals_content(),
            "the audited wrapper does not forward"
        );
        let plain = crate::audit::AuditedTaskStore {
            inner: Arc::new(InMemoryTaskStore::new()),
            ..audited
        };
        assert!(
            !plain.seals_content(),
            "the audited wrapper says a plain store seals"
        );
    }

    /// The traced wrapper answers as the store it wraps, either way.
    #[cfg(all(feature = "tracing", feature = "sqlite"))]
    #[tokio::test]
    async fn the_traced_wrapper_answers_as_the_store_it_wraps() {
        use crate::store::SqliteTaskStore;
        use crate::store::traced::TracedTaskStore;
        let sqlite = || async { SqliteTaskStore::new("sqlite::memory:").await.unwrap() };
        let plain = TracedTaskStore::wrap(Arc::new(sqlite().await));
        assert!(plain.database().is_some(), "not wrapped");
        assert!(!plain.seals_content());
        let sealed =
            TracedTaskStore::wrap(Arc::new(EncryptedTaskStore::new(sqlite().await, cipher())));
        assert!(
            sealed.seals_content(),
            "the traced wrapper does not forward"
        );
    }

    #[test]
    fn unsealed_push_config_store_and_outbox_are_refused_unless_declared() {
        use crate::push::{InMemoryPushConfigStore, InMemoryPushOutbox};

        let why = refusal(regulated().with_push_config_store(InMemoryPushConfigStore::new()));
        assert!(why.contains("push-config store"), "{why}");
        regulated()
            .with_push_config_store(InMemoryPushConfigStore::new())
            .declare_external_control(ExternalControl::EncryptionAtRest, "LUKS")
            .build()
            .expect("accepted with EncryptionAtRest declaration");

        let why = refusal(regulated().with_push_outbox(Arc::new(InMemoryPushOutbox::new())));
        assert!(why.contains("push outbox"), "{why}");
        regulated()
            .with_push_outbox(Arc::new(InMemoryPushOutbox::new()))
            .declare_external_control(ExternalControl::EncryptionAtRest, "LUKS")
            .build()
            .expect("accepted with EncryptionAtRest declaration");
    }

    #[tokio::test]
    async fn unencrypted_wal_is_refused_and_encrypted_wal_is_accepted() {
        use crate::audit::{AuditWalConfig, AuditWalSpool};

        let dir = std::env::temp_dir().join(format!("a2a-regulated-wal-{}", uuid::Uuid::new_v4()));
        let plain_path = dir.join("plain.wal");
        let enc_path = dir.join("enc.wal");

        let plain_wal = AuditWalSpool::open(&plain_path, AuditWalConfig::default()).unwrap();
        let plain_log = AuditLog::new(Arc::new(InMemoryAuditStore::new()))
            .require_record(true)
            .with_privacy(AuditPrivacy::new(cipher(), "h1", [4; HMAC_KEY_LEN]).unwrap())
            .unwrap()
            .with_wal_spool(plain_wal);
        let why = refusal(regulated().with_audit(Arc::new(plain_log)));
        assert!(why.contains("unencrypted disk WAL"), "{why}");

        let enc_wal_lenient =
            AuditWalSpool::open_encrypted(&enc_path, AuditWalConfig::default(), cipher())
                .await
                .unwrap();
        let enc_log_lenient = AuditLog::new(Arc::new(InMemoryAuditStore::new()))
            .require_record(true)
            .with_privacy(AuditPrivacy::new(cipher(), "h1", [4; HMAC_KEY_LEN]).unwrap())
            .unwrap()
            .with_wal_spool(enc_wal_lenient);
        let why = refusal(regulated().with_audit(Arc::new(enc_log_lenient)));
        assert!(why.contains("fail_on_corruption"), "{why}");

        let enc_wal = AuditWalSpool::open_encrypted(
            &enc_path,
            AuditWalConfig::default().with_fail_on_corruption(true),
            cipher(),
        )
        .await
        .unwrap();
        let enc_log = AuditLog::new(Arc::new(InMemoryAuditStore::new()))
            .require_record(true)
            .with_privacy(AuditPrivacy::new(cipher(), "h1", [4; HMAC_KEY_LEN]).unwrap())
            .unwrap()
            .with_wal_spool(enc_wal);
        regulated()
            .with_audit(Arc::new(enc_log))
            .build()
            .expect("encrypted fail-closed WAL accepted under RegulatedData");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn sealed_sqlite_push_config_store_and_outbox_are_accepted() {
        use crate::push::{SqlitePushConfigStore, SqlitePushOutbox};

        let pcs = SqlitePushConfigStore::new("sqlite::memory:")
            .await
            .unwrap()
            .with_cipher(cipher());
        let outbox = SqlitePushOutbox::new("sqlite::memory:")
            .await
            .unwrap()
            .with_cipher(cipher());
        regulated()
            .with_push_config_store(pcs)
            .with_push_outbox(Arc::new(outbox))
            .build()
            .expect("sealed SQLite push config store and outbox accepted");
    }

    #[test]
    fn auditable_profile_enforces_persistent_store_and_six_month_retention() {
        use a2a_protocol_extensions::audit::{CheckpointSigner, SigningAlg};

        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let make_signer =
            || CheckpointSigner::from_pkcs8(SigningAlg::EdDsa, "a1", pkcs8.as_ref()).unwrap();

        let volatile = Arc::new(
            AuditLog::new(Arc::new(InMemoryAuditStore::new()))
                .require_record(true)
                .with_signer(make_signer(), 100),
        );
        let why = refusal(
            RequestHandlerBuilder::new(Idle)
                .without_agent_card()
                .with_interceptor(authenticated())
                .share_tasks_across_callers()
                .with_profile(Profile::Auditable(volatile)),
        );
        assert!(why.contains("persistent audit store"), "{why}");

        let short = Arc::new(
            AuditLog::new(Arc::new(InMemoryAuditStore::new()))
                .require_record(true)
                .with_signer(make_signer(), 100)
                .with_retention(
                    crate::audit::AuditRetention::allowing_shorter_than_six_months(
                        std::time::Duration::from_secs(60),
                    ),
                ),
        );
        let why = refusal(
            RequestHandlerBuilder::new(Idle)
                .without_agent_card()
                .with_interceptor(authenticated())
                .share_tasks_across_callers()
                .allow_ephemeral_audit_store()
                .with_profile(Profile::Auditable(Arc::clone(&short))),
        );
        assert!(why.contains("six months"), "{why}");

        RequestHandlerBuilder::new(Idle)
            .without_agent_card()
            .with_interceptor(authenticated())
            .share_tasks_across_callers()
            .allow_ephemeral_audit_store()
            .allow_short_audit_retention()
            .with_profile(Profile::Auditable(short))
            .build()
            .expect("explicit opt-outs allow volatile store and short retention");
    }

    #[test]
    fn unsealed_steering_is_refused_unless_encryption_at_rest_declared() {
        use crate::SteeringConfig;

        let why = refusal(regulated().with_steering(SteeringConfig::new()));
        assert!(why.contains("steering"), "{why}");
        regulated()
            .with_steering(SteeringConfig::new())
            .with_steering_cipher(cipher())
            .build()
            .expect("steering accepted when steering cipher is configured");
        regulated()
            .with_steering(SteeringConfig::new())
            .declare_external_control(ExternalControl::EncryptionAtRest, "LUKS")
            .build()
            .expect("steering accepted when EncryptionAtRest is declared");
    }

    #[test]
    fn unsealed_delegation_journal_on_executor_is_refused_unless_declared() {
        use crate::executor::AgentExecutor;
        use std::future::Future;
        use std::pin::Pin;

        struct DelegatingExec(bool);
        impl AgentExecutor for DelegatingExec {
            fn execute<'a>(
                &'a self,
                _ctx: &'a crate::RequestContext,
                _queue: &'a dyn crate::EventQueueWriter,
            ) -> Pin<Box<dyn Future<Output = a2a_protocol_types::error::A2aResult<()>> + Send + 'a>>
            {
                Box::pin(async { Ok(()) })
            }
            fn delegation_journal_sealed(&self) -> Option<bool> {
                Some(self.0)
            }
        }

        let make = |sealed: bool| {
            declared(
                RequestHandlerBuilder::new(DelegatingExec(sealed))
                    .without_agent_card()
                    .with_profile(Profile::RegulatedData)
                    .with_interceptor(authenticated())
                    .share_tasks_across_callers()
                    .with_audit(log(true, true))
                    .with_task_store(EncryptedTaskStore::new(InMemoryTaskStore::new(), cipher()))
                    .refuse_private_file_urls(),
            )
        };
        let why = refusal(make(false));
        assert!(why.contains("delegation journal"), "{why}");
        make(true)
            .build()
            .expect("sealed delegation journal accepted");
        make(false)
            .declare_external_control(ExternalControl::EncryptionAtRest, "LUKS")
            .build()
            .expect("unsealed delegation journal accepted with EncryptionAtRest");
    }

    #[test]
    fn unisolated_tenants_and_unauthorized_tenant_resolver_are_refused() {
        use crate::tenant_resolver::HeaderTenantResolver;

        let why = refusal(regulated().accept_unisolated_tenants());
        assert!(why.contains("accept_unisolated_tenants"), "{why}");

        let why = refusal(regulated().with_tenant_resolver(HeaderTenantResolver::new("x-tenant")));
        assert!(why.contains("with_authorized_tenant_resolver"), "{why}");

        // With EncryptionAtRest declared and share_tasks_across_callers(), omitting
        // task_store would fall back to an unisolated InMemoryTaskStore; must refuse.
        let default_unisolated = declared(
            RequestHandlerBuilder::new(Idle)
                .without_agent_card()
                .with_profile(Profile::RegulatedData)
                .with_interceptor(authenticated())
                .share_tasks_across_callers()
                .with_authorized_tenant_resolver(HeaderTenantResolver::new("x-tenant"))
                .with_audit(log(true, true))
                .declare_external_control(ExternalControl::EncryptionAtRest, "LUKS")
                .refuse_private_file_urls(),
        );
        let why = refusal(default_unisolated);
        assert!(why.contains("tenant"), "{why}");
    }

    #[cfg(feature = "tool-loop")]
    #[test]
    fn unsealed_executor_step_journal_is_refused_unless_cipher_or_declared() {
        use crate::tool_loop::{
            ChatRequest, InMemoryStepJournal, ModelTurn, ToolLoop, ToolLoopExecutor, ToolModel,
        };
        use std::future::Future;
        use std::pin::Pin;

        struct NoopModel;
        impl ToolModel for NoopModel {
            fn model_name(&self) -> &'static str {
                "noop"
            }
            fn provider_name(&self) -> &'static str {
                "test"
            }
            fn complete<'a>(
                &'a self,
                _req: ChatRequest<'a>,
            ) -> Pin<
                Box<
                    dyn Future<Output = Result<ModelTurn, crate::tool_loop::ModelError>>
                        + Send
                        + 'a,
                >,
            > {
                Box::pin(async { Ok(ModelTurn::new("ok", Vec::new())) })
            }
        }

        let unsealed_exec = ToolLoopExecutor::new(
            ToolLoop::new(NoopModel, crate::tool_loop::ToolSet::new())
                .with_journal(Arc::new(InMemoryStepJournal::new())),
        );
        let builder = declared(
            RequestHandlerBuilder::new(unsealed_exec)
                .without_agent_card()
                .with_profile(Profile::RegulatedData)
                .with_interceptor(authenticated())
                .share_tasks_across_callers()
                .with_audit(log(true, true))
                .with_task_store(EncryptedTaskStore::new(InMemoryTaskStore::new(), cipher()))
                .refuse_private_file_urls(),
        );
        let why = refusal(builder);
        assert!(why.contains("step journal"), "{why}");

        let sealed_exec = ToolLoopExecutor::new(
            ToolLoop::new(NoopModel, crate::tool_loop::ToolSet::new())
                .with_journal(Arc::new(InMemoryStepJournal::new()))
                .with_journal_cipher(cipher()),
        );
        declared(
            RequestHandlerBuilder::new(sealed_exec)
                .without_agent_card()
                .with_profile(Profile::RegulatedData)
                .with_interceptor(authenticated())
                .share_tasks_across_callers()
                .with_audit(log(true, true))
                .with_task_store(EncryptedTaskStore::new(InMemoryTaskStore::new(), cipher()))
                .refuse_private_file_urls(),
        )
        .build()
        .expect("sealed step journal accepted under RegulatedData");
    }
}
