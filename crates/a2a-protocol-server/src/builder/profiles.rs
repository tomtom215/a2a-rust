// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Profile validation rules for `Production`, `DelegatedFleet`, and `Auditable`.

use super::RequestHandlerBuilder;
use crate::error::ServerResult;

impl RequestHandlerBuilder {
    /// What [`Profile::Production`](crate::profile::Profile::Production)
    /// requires, each failure naming its fix.
    ///
    /// Standard A2A v1.0 production deployments require authentication,
    /// verified task-store health probes, request-bound idempotency keys, and
    /// consistent shared persistence for any configured side stores. They do
    /// **not** require a halt store, lease store, or outbound content signer;
    /// when a halt or lease store IS configured, its reaper/grant invariants
    /// are checked automatically. Use [`Profile::DelegatedFleet`] when those
    /// delegation-fleet controls are mandatory.
    fn check_production_core(&self) -> ServerResult<()> {
        let refuse = |why: &str| Err(crate::error::ServerError::Config(why.to_owned()));
        if !self.interceptors.has_authenticator() {
            return refuse(
                "the production profile needs an authenticating interceptor: \
                 otherwise any caller reaches every method and every task",
            );
        }
        self.check_stores_are_shared()?;
        self.check_keys_bind_requests("production")?;
        Ok(())
    }

    pub(super) fn check_production(&self) -> ServerResult<()> {
        self.check_production_core()?;
        if self.lease_store.is_some() {
            self.check_lease_store_serves_the_reaper()?;
            self.check_lease_grants_follow_the_claims()?;
        }
        if self.halt_store.is_some() || self.lease_store.is_some() {
            self.check_parked_tasks_are_ended()?;
        }
        Ok(())
    }

    /// What [`Profile::DelegatedFleet`](crate::profile::Profile::DelegatedFleet)
    /// requires in addition to [`Profile::Production`](crate::profile::Profile::Production).
    pub(super) fn check_delegated_fleet(&self) -> ServerResult<()> {
        let refuse = |why: &str| Err(crate::error::ServerError::Config(why.to_owned()));
        self.check_production_core()?;
        if self.halt_store.is_none() {
            return refuse(
                "the delegated-fleet profile needs a halt store (with_halt_store): \
                 otherwise a halt reaches only this process and a restart forgets it",
            );
        }
        if self.lease_store.is_none() {
            return refuse(
                "the delegated-fleet profile needs a lease store (with_lease_store): \
                 otherwise a task delegated here runs on after the agent that \
                 delegated it has stopped",
            );
        }
        self.check_lease_store_serves_the_reaper()?;
        self.check_lease_grants_follow_the_claims()?;
        self.check_parked_tasks_are_ended()?;
        if !self.outbound.signs() {
            return refuse(if cfg!(feature = "signing") {
                "the delegated-fleet profile needs a content signer (with_content_signer or with_content_key_provider): \
                 otherwise nothing this agent sends says it made it, and an \
                 intermediary can alter it unseen (ADR 0027)"
            } else {
                "the delegated-fleet profile needs a content signer, which needs the \
                 `signing` feature: enable it and call with_content_signer or with_content_key_provider (ADR 0027)"
            });
        }
        Ok(())
    }
}

impl RequestHandlerBuilder {
    /// What [`Profile::Auditable`](crate::profile::Profile::Auditable)
    /// requires, each failure naming its fix.
    pub(super) fn check_auditable(&self) -> ServerResult<()> {
        let refuse = |why: &str| Err(crate::error::ServerError::Config(why.to_owned()));
        let Some(log) = &self.audit else {
            return refuse("the auditable profile needs an audit log");
        };
        let meta = log.profile_meta();
        if !meta.is_required {
            return refuse(
                "the auditable profile needs a required log (AuditLog::require_record(true)): \
                 otherwise a call the log cannot record is served unrecorded",
            );
        }
        if !meta.has_signer {
            return refuse(
                "the auditable profile needs a checkpoint signer (AuditLog::with_signer or AuditLog::with_key_provider): \
                 otherwise the end of a chain can be cut off without trace",
            );
        }
        if !self.interceptors.has_authenticator() {
            return refuse(
                "the auditable profile needs an authenticating interceptor: \
                 otherwise the records name no caller",
            );
        }
        let ephemeral_ok = self.allow_ephemeral_audit_store
            || self.allow_process_local_stores
            || self.has_profile(crate::profile::ProfileKind::LocalDevelopment);
        if !ephemeral_ok && !meta.durability.is_persistent() {
            return refuse(
                "the auditable profile needs a persistent audit store \
                 (SqliteAuditStore over a file or PostgresAuditStore, whose \
                 durability() is Durability::Persistent): otherwise a restart \
                 destroys the EU AI Act Art. 12/19 audit log. Call \
                 allow_ephemeral_audit_store() in tests",
            );
        }
        let short_ok = self.allow_short_audit_retention
            || self.has_profile(crate::profile::ProfileKind::LocalDevelopment);
        if !short_ok && meta.retention_keep_for < crate::audit_hook::AUDIT_SIX_MONTHS {
            return refuse(
                "the auditable profile requires an audit retention floor of at \
                 least six months (184 days, EU AI Act Art. 19/26(6)): keep \
                 AuditRetention::six_months() or call allow_short_audit_retention() \
                 when a shorter floor is intended",
            );
        }
        Ok(())
    }
}
