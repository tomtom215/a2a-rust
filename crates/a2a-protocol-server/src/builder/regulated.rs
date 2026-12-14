// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What [`Profile::RegulatedData`](crate::profile::Profile::RegulatedData)
//! asks of the builder, and the check every declaration of an external control
//! passes (adversarial review of 2026-11-13).

use super::{RequestHandlerBuilder, TenantIsolation};
use crate::error::{ServerError, ServerResult};
use crate::profile::{ExternalControl, ProfileKind};

/// The controls the profile relies on and cannot see, each to be declared.
const MUST_DECLARE: [ExternalControl; 4] = [
    ExternalControl::TrustedProxies,
    ExternalControl::KeyCustody,
    ExternalControl::Backups,
    ExternalControl::Retention,
];

fn refuse(why: impl Into<String>) -> ServerResult<()> {
    Err(ServerError::Config(format!(
        "the regulated-data profile {}",
        why.into()
    )))
}

/// Without the features, the audit log the profile needs cannot exist.
// Skipped for the mutation gate only: it builds with every feature, where this
// function is compiled out, so a mutant here changes nothing it builds and
// shows as missed. Where it compiles, the mutant that matters is caught: the
// body replaced with `Ok(())` fails
// `without_audit_and_encryption_the_profile_names_the_features` (applied by
// hand with the default features, 2026-11-17). ADR 0006.
#[cfg(not(all(feature = "audit", feature = "encryption")))]
fn refuse_without_audit_features() -> ServerResult<()> {
    refuse(
        "needs an audit log that seals what its records say about people, which \
         needs the `audit` and `encryption` features: enable both",
    )
}

impl RequestHandlerBuilder {
    fn declared(&self, control: ExternalControl) -> bool {
        self.external_controls.iter().any(|(c, _)| *c == control)
    }

    /// A blank declaration is refused whatever the profiles; the regulated-data
    /// profile's requirements are checked when it was applied.
    pub(super) fn check_declarations_and_regulated(&self) -> ServerResult<()> {
        if let Some((control, _)) = self
            .external_controls
            .iter()
            .find(|(_, how)| how.trim().is_empty())
        {
            return Err(ServerError::Config(format!(
                "the declaration of {} says nothing: say what the deployment does",
                control.name()
            )));
        }
        if !self.profiles.contains(&ProfileKind::RegulatedData) {
            return Ok(());
        }
        if !self.interceptors.has_authenticator() {
            return refuse(
                "needs an authenticating interceptor: otherwise records name no caller \
                 and any caller reaches every task",
            );
        }
        self.check_regulated_isolation()?;
        #[cfg(all(feature = "audit", feature = "encryption"))]
        self.check_regulated_audit()?;
        #[cfg(not(all(feature = "audit", feature = "encryption")))]
        refuse_without_audit_features()?;
        self.check_regulated_storage()?;
        self.check_regulated_egress()?;
        if let Some(missing) = MUST_DECLARE.iter().find(|c| !self.declared(**c)) {
            return refuse(format!(
                "needs a declaration of {} (declare_external_control(ExternalControl::{missing:?}, \
                 \"…\")): it is outside what this process can check, so the deployment says \
                 how it is met, for the record",
                missing.name()
            ));
        }
        Ok(())
    }

    #[cfg_attr(not(feature = "encryption"), allow(clippy::unused_self))]
    const fn steering_is_sealed(&self) -> bool {
        #[cfg(feature = "encryption")]
        {
            self.steering_cipher.is_some()
        }
        #[cfg(not(feature = "encryption"))]
        {
            false
        }
    }

    /// Refuses tenant-isolation waivers and unverified tenant resolvers under
    /// regulated data.
    fn check_regulated_isolation(&self) -> ServerResult<()> {
        if self.tenant_isolation == TenantIsolation::SharedAccepted {
            return refuse(
                "does not allow accept_unisolated_tenants(): tenants must not share \
                 unisolated records under regulated data",
            );
        }
        if self.tenant_resolver.is_some() {
            if !self.tenant_resolver_authorized {
                return refuse(
                    "found a tenant resolver that is not declared authorized: use \
                     with_authorized_tenant_resolver so a client cannot choose another \
                     tenant's partition",
                );
            }
            if self.caller_isolation == Some(super::CallerIsolation::Shared)
                && self.task_store.is_none()
            {
                return refuse(
                    "with a tenant resolver and share_tasks_across_callers(), requires an \
                     explicit tenant-isolating task store (TenantAware*): the default task \
                     store shares records across all tenants",
                );
            }
            let task_isolates = self
                .task_store
                .as_ref()
                .is_none_or(|s| s.isolates_tenants());
            let push_isolates = self
                .push_config_store
                .as_ref()
                .is_none_or(|s| s.isolates_tenants());
            if !(task_isolates && push_isolates) {
                return refuse(
                    "with a tenant resolver configured, requires tenant-isolating task and \
                     push-config stores (TenantAware*)",
                );
            }
        }
        Ok(())
    }

    /// A required audit log that seals the people its records name.
    #[cfg(all(feature = "audit", feature = "encryption"))]
    fn check_regulated_audit(&self) -> ServerResult<()> {
        let Some(log) = &self.audit else {
            return refuse("needs an audit log (with_audit)");
        };
        if !log.is_required() {
            return refuse(
                "needs a required audit log (AuditLog::require_record(true)): otherwise \
                 a call it cannot record is served unrecorded",
            );
        }
        if !log.is_private() {
            return refuse(
                "needs an audit log that seals what records say about people \
                 (AuditLog::with_privacy): otherwise callers and approvers are stored \
                 in the clear and cannot be erased one by one",
            );
        }
        if log.wal_is_encrypted() == Some(false) {
            return refuse(
                "found an unencrypted disk WAL on the audit log: open it with \
                 AuditWalSpool::open_encrypted (feature `encryption`) so spooled \
                 records are never written to disk in the clear",
            );
        }
        if log.wal_fails_on_corruption() == Some(false) {
            return refuse(
                "found a disk WAL on the audit log with fail_on_corruption disabled: \
                 configure AuditWalConfig::with_fail_on_corruption(true) so corrupt or \
                 tampered WAL lines are never silently overwritten on boot",
            );
        }
        Ok(())
    }

    /// Task, push-config and push-outbox content sealed by the store, or
    /// declared encrypted at rest (`AUD-P2-05`).
    fn check_regulated_storage(&self) -> ServerResult<()> {
        if self.declared(ExternalControl::EncryptionAtRest) {
            return Ok(());
        }
        let sealed = self
            .task_store
            .as_ref()
            .is_some_and(|store| store.seals_content());
        if !sealed {
            return refuse(
                "needs task content sealed at rest: a task store that seals it \
                 (EncryptedTaskStore, feature `encryption`), or a declaration that the storage \
                 is encrypted (declare_external_control(ExternalControl::EncryptionAtRest, \"…\"))",
            );
        }
        if let Some(store) = &self.push_config_store {
            if !store.seals_content() {
                return refuse(
                    "found a push-config store that does not seal webhook credentials at rest: \
                     configure with_cipher (PushConfigCipher), or declare \
                     ExternalControl::EncryptionAtRest",
                );
            }
        } else if self.card_pushes() {
            return refuse(
                "the card declares push notifications without a sealed push-config store: \
                 wire SqlitePushConfigStore/PostgresPushConfigStore with_cipher, or declare \
                 ExternalControl::EncryptionAtRest",
            );
        }
        if let Some(outbox) = &self.push_outbox
            && !outbox.seals_content()
        {
            return refuse(
                "found a push outbox that does not seal event payloads at rest: \
                 configure with_cipher (PushConfigCipher), or declare \
                 ExternalControl::EncryptionAtRest",
            );
        }
        if self.steering.is_some() && !self.steering_is_sealed() {
            return refuse(
                "found steering enabled without a steering cipher: configure \
                 with_steering_cipher (feature `encryption`) so cross-replica steering \
                 messages are never stored in the clear, or declare \
                 ExternalControl::EncryptionAtRest",
            );
        }
        if self.executor.step_journal_sealed() == Some(false) {
            return refuse(
                "found a step journal on the executor that does not seal checkpoints at rest: \
                 configure ToolLoop::with_journal_cipher (feature `encryption`), or declare \
                 ExternalControl::EncryptionAtRest",
            );
        }
        if self.executor.delegation_journal_sealed() == Some(false) {
            return refuse(
                "found a delegation journal on the executor that does not seal payloads at rest: \
                 configure a JournalCipher, or declare ExternalControl::EncryptionAtRest",
            );
        }
        Ok(())
    }

    /// What the handler itself fetches or sends to: file URLs and webhooks.
    fn check_regulated_egress(&self) -> ServerResult<()> {
        if !self.refuse_private_file_urls {
            return refuse(
                "needs file URLs that name a private address refused \
                 (refuse_private_file_urls): otherwise an executor that fetches a part's URL \
                 can be pointed into the internal network",
            );
        }
        if let Some(sender) = &self.push_sender {
            if sender.allows_private_urls() {
                return refuse(
                    "found a push sender that allows private addresses \
                     (HttpPushSender::allow_private_urls): a webhook could be registered \
                     into the internal network and sent task content",
                );
            }
            if !sender.requires_https() {
                return refuse(
                    "found a push sender that sends over plain HTTP: use \
                     HttpPushSender::https_only, so task content is not sent in the clear",
                );
            }
        }
        Ok(())
    }
}
