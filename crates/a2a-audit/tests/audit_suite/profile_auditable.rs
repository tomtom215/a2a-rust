// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! `Profile::Auditable` verification with `a2a-audit::AuditLog`, local signers,
//! remote KMS `JwsSigner`, and `KeyProvider`.

use std::sync::Arc;

use a2a_audit::{AuditLog, InMemoryAuditStore};
use a2a_protocol_extensions::audit::{CheckpointSigner, SigningAlg};
use a2a_protocol_server::approval::ApprovalGate;
use a2a_protocol_server::profile::Profile;
use a2a_protocol_server::store::{InMemoryHaltStore, InMemoryLeaseStore};
use a2a_protocol_server::{BearerTokenAuthInterceptor, RequestHandlerBuilder, agent_executor};

struct Idle;
agent_executor!(Idle, |_ctx, _q| async { Ok(()) });

fn signer() -> CheckpointSigner {
    let rng = ring::rand::SystemRandom::new();
    let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    CheckpointSigner::from_pkcs8(SigningAlg::EdDsa, "audit-1", pkcs8.as_ref()).unwrap()
}

fn log(required: bool, signed: bool) -> Arc<AuditLog> {
    let mut log = AuditLog::new(Arc::new(InMemoryAuditStore::new())).require_record(required);
    if signed {
        log = log.with_signer(signer(), 100);
    }
    Arc::new(log)
}

fn refusal(b: RequestHandlerBuilder) -> String {
    match b.build() {
        Err(a2a_protocol_server::error::ServerError::Config(m)) => m,
        other => panic!("expected a refusal, got {:?}", other.map(|_| ())),
    }
}

fn authenticated() -> BearerTokenAuthInterceptor {
    BearerTokenAuthInterceptor::with_labelled_tokens([("t", "alice")])
}

#[test]
fn a_complete_auditable_configuration_builds_with_a_gate() {
    let h = RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_profile(Profile::Auditable(log(true, true)))
        .allow_ephemeral_audit_store()
        .with_interceptor(authenticated())
        .share_tasks_across_callers()
        .build()
        .expect("everything it needs is there");
    assert_eq!(h.profile_report().profiles, ["Auditable"]);
}

#[cfg(feature = "signing")]
#[test]
fn auditable_profile_accepts_remote_kms_signer_and_key_provider() {
    use a2a_protocol_types::signing::{
        JwsSigner, LocalJwsSigner, SignerFuture, SigningKey, StaticKeyProvider,
    };

    struct RemoteAuditKms {
        kid: &'static str,
        key: SigningKey,
    }
    impl JwsSigner for RemoteAuditKms {
        fn alg(&self) -> &str {
            self.key.alg()
        }
        fn kid(&self) -> &str {
            self.kid
        }
        fn sign<'a>(&'a self, input: &'a [u8]) -> SignerFuture<'a, Vec<u8>> {
            let res = self.key.sign_raw(input);
            Box::pin(async move { res })
        }
    }

    let kms_log = Arc::new(
        AuditLog::new(Arc::new(InMemoryAuditStore::new()))
            .require_record(true)
            .with_signer(
                RemoteAuditKms {
                    kid: "kms-audit-1",
                    key: SigningKey::generate_ed25519().unwrap(),
                },
                50,
            ),
    );
    assert!(kms_log.trusted_key().is_none());
    RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_profile(Profile::Auditable(kms_log))
        .allow_ephemeral_audit_store()
        .with_interceptor(authenticated())
        .share_tasks_across_callers()
        .build()
        .expect("remote KMS JwsSigner satisfies Profile::Auditable");

    let provider = StaticKeyProvider::new(Arc::new(
        LocalJwsSigner::generate_es384("kms-audit-p384").unwrap(),
    ))
    .into_arc();
    let provider_log = Arc::new(
        AuditLog::new(Arc::new(InMemoryAuditStore::new()))
            .require_record(true)
            .with_key_provider(provider, 50),
    );
    RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_profile(Profile::Auditable(provider_log))
        .allow_ephemeral_audit_store()
        .with_interceptor(authenticated())
        .share_tasks_across_callers()
        .build()
        .expect("KeyProvider satisfies Profile::Auditable");
}

#[test]
fn each_missing_piece_is_named() {
    let unrequired = RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_interceptor(authenticated())
        .with_profile(Profile::Auditable(log(false, true)));
    assert!(refusal(unrequired).contains("require_record"));

    let unsigned = RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_interceptor(authenticated())
        .with_profile(Profile::Auditable(log(true, false)));
    assert!(refusal(unsigned).contains("with_signer"));

    let anonymous = RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_interceptor(authenticated())
        .with_profile(Profile::Auditable(log(true, true)));
    let _ = anonymous;
    let anonymous = RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_profile(Profile::Auditable(log(true, true)));
    assert!(refusal(anonymous).contains("authenticating interceptor"));

    let undecided = RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_interceptor(authenticated())
        .allow_ephemeral_audit_store()
        .with_profile(Profile::Auditable(log(true, true)));
    let why = refusal(undecided);
    assert!(why.contains("share_tasks_across_callers()"), "{why}");
    assert!(why.contains("allowing_self_approval()"), "{why}");
}

#[test]
fn profiles_combine() {
    let unsigned = RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_profile(Profile::Auditable(log(true, false)))
        .with_profile(Profile::Production)
        .with_interceptor(authenticated())
        .with_halt_store(InMemoryHaltStore::new())
        .with_lease_store(InMemoryLeaseStore::new())
        .share_tasks_across_callers();
    assert!(refusal(unsigned).contains("with_signer"));

    let unleased = RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_profile(Profile::DelegatedFleet)
        .with_profile(Profile::Auditable(log(true, true)))
        .allow_ephemeral_audit_store()
        .with_interceptor(authenticated())
        .with_halt_store(InMemoryHaltStore::new())
        .share_tasks_across_callers();
    assert!(refusal(unleased).contains("with_lease_store"));
}

#[test]
fn a_gate_set_before_the_profile_is_kept() {
    let gate = ApprovalGate::new().with_approvers(["carol"]);
    let h = RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_approval_gate(gate)
        .with_profile(Profile::Auditable(log(true, true)))
        .allow_ephemeral_audit_store()
        .with_interceptor(authenticated())
        .share_tasks_across_callers()
        .build()
        .unwrap();
    assert_eq!(h.profile_report().profiles, ["Auditable"]);
}
