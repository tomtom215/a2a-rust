// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What [`Profile::LocalDevelopment`](crate::profile::Profile::LocalDevelopment)
//! and [`Profile::DurableProduction`](crate::profile::Profile::DurableProduction)
//! ask of the builder, and the [`ProfileReport`] every profile contributes to
//! (adversarial review of 2026-11-13).

use super::{CallerIsolation, CardSetting, RequestHandlerBuilder, TenantIsolation};
use crate::error::{ServerError, ServerResult};
use crate::profile::{ProfileKind, ProfileReport};
use crate::store::Durability;

/// The guarantees an escape hatch can turn off, named once so that the list
/// of what was checked and the hatch that removes it from that list agree.
const SHARED_STORES: &str = "over a task store several processes share, the halt, lease, \
                             push-config and audit stores are shared too";
const TENANT_PARTITIONS: &str = "the task and push-config stores partition by tenant";
const AUTHENTICATED: &str = "an authenticating interceptor names every caller";

/// The escape hatches, and the guarantee each removes from what was checked.
const HATCHES: [(&str, Option<&str>); 4] = [
    ("Profile::LocalDevelopment", None),
    ("allow_process_local_stores()", Some(SHARED_STORES)),
    ("accept_unisolated_tenants()", Some(TENANT_PARTITIONS)),
    ("share_tasks_across_callers()", None),
];

#[cfg(feature = "audit")]
const AUDITABLE: &[&str] = &[
    AUTHENTICATED,
    "the audit log is required: a call it cannot record is refused",
    "the audit log signs checkpoints",
    "an approval gate checks every approval",
];
#[cfg(feature = "audit")]
const AUDITABLE_UNSEEN: &[&str] = &[
    "the audit store is backed up and a copy is kept elsewhere",
    "two approvers are two people: the gate tells identities apart, not persons",
];
const PRODUCTION: &[&str] = &[
    AUTHENTICATED,
    "a task store that is set says its health probe reaches its backend",
    "a task store that honours idempotency keys binds request content fingerprints",
    SHARED_STORES,
];
const PRODUCTION_UNSEEN: &[&str] = &[
    "a store of your own that declares `Durability::Persistent` or `health_verified()` is what it \
     declares",
    "TLS is terminated as ServeConfig::production requires, or by a proxy in front",
    "forwarded headers are trusted only from the proxies named",
];
const DELEGATED_FLEET: &[&str] = &[
    AUTHENTICATED,
    "a task store that is set says its health probe reaches its backend",
    "the lease store says it serves the claim reaper (an expiry commit point, every lapsed lease \
     listed)",
    "a halt store and a lease store are set",
    "the handler has turn claims, so its reaper ends a parked task whose lease lapsed or that a \
     halt covers",
    "a task store that is set says it lists its parked tasks",
    "what this agent sends is signed",
    SHARED_STORES,
];
const DELEGATED_FLEET_UNSEEN: &[&str] = &[
    "a store of your own that declares `Durability::Persistent`, `health_verified()`, \
     `serves_the_reaper()` or `lists_parked_tasks()` is what it declares",
    "TLS is terminated as ServeConfig::production requires, or by a proxy in front",
    "forwarded headers are trusted only from the proxies named",
];
const MULTI_TENANT: &[&str] = &[
    AUTHENTICATED,
    "the tenant resolver was declared authorized",
    "a request no tenant is found for is refused",
    TENANT_PARTITIONS,
    "every tenant has a concurrency limit",
];
const MULTI_TENANT_UNSEEN: &[&str] = &[
    "the tenant resolver is in fact authorized (the builder was told so)",
    "tenant limits hold for the fleet (they are per replica)",
];
const DURABLE: &[&str] = &[
    AUTHENTICATED,
    "the task store keeps its tasks beyond this process, and its health probe reaches its \
     backend",
    "with push notifications declared, the push-config store and the push outbox keep their \
     rows beyond this process",
    "a halt, lease or audit store that is set keeps its state beyond this process",
    "turn claims are taken and kept beyond this process, where another process's reaper \
     finds a dead one's unfinished endings",
];
const DURABLE_UNSEEN: &[&str] = &[
    "a store of your own that declares `Durability::Persistent`, `health_verified()` or \
     `serves_the_reaper()` is what it declares",
    "the databases are backed up and a restore has been rehearsed",
    "the database outlives the loss of its host",
    "a tool loop's step journal is durable (it belongs to the executor, which the handler \
     cannot see)",
    "the keys of encrypted stores, audit privacy and the journal cipher are held and rotated \
     outside this process",
    "retention jobs (purge_expired, AuditLog::purge, StepJournal::sweep) are scheduled",
];

const REGULATED: &[&str] = &[
    AUTHENTICATED,
    "the audit log is required and seals what records say about people",
    "task content is sealed by the store, or declared encrypted at rest",
    "file URLs naming a private address are refused",
    "a push sender, when set, refuses private addresses and plain HTTP",
    "trusted proxies, key custody, backups and retention are declared",
];
const REGULATED_UNSEEN: &[&str] = &[
    "each declaration is true",
    "what an executor or a tool sends out (a tool's own egress is the tool's)",
    "lawful basis, purpose, and every other legal duty",
];

/// What a profile verifies and what it relies on without being able to:
/// `(name, checked, not verifiable)`.
const fn guarantees(
    kind: ProfileKind,
) -> (
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
) {
    match kind {
        #[cfg(feature = "audit")]
        ProfileKind::Auditable => ("Auditable", AUDITABLE, AUDITABLE_UNSEEN),
        ProfileKind::Production => ("Production", PRODUCTION, PRODUCTION_UNSEEN),
        ProfileKind::DelegatedFleet => ("DelegatedFleet", DELEGATED_FLEET, DELEGATED_FLEET_UNSEEN),
        ProfileKind::MultiTenant => ("MultiTenant", MULTI_TENANT, MULTI_TENANT_UNSEEN),
        ProfileKind::LocalDevelopment => ("LocalDevelopment", &[], &[]),
        ProfileKind::DurableProduction => ("DurableProduction", DURABLE, DURABLE_UNSEEN),
        ProfileKind::RegulatedData => ("RegulatedData", REGULATED, REGULATED_UNSEEN),
    }
}

/// The refusal for a store that keeps its state in this process.
fn not_durable(store: &str, durability: Durability, effect: &str, fix: &str) -> ServerError {
    if durability == Durability::Volatile {
        return ServerError::Config(format!(
            "the durable-production profile found {store}, which keeps its state in this \
             process alone: {effect}. {fix}"
        ));
    }
    ServerError::Config(format!(
        "the durable-production profile found {store}, which does not say whether its state \
         outlives this process (its `durability()` is the trait's default, `Unknown`): if it \
         does not, {effect}. A store of your own whose writes are durable when they return \
         answers `Durability::Persistent` from `durability()`. {fix}"
    ))
}

/// The store's durability, when it is not one the profile accepts.
fn unless_persistent(durability: Durability) -> Option<Durability> {
    (!durability.is_persistent()).then_some(durability)
}

/// Refuses a task store whose `health` does not say it reaches its backend:
/// readiness over it can answer ready while the backend is down (ENG-02).
pub(super) fn unverified_health(profile: &str, verified: bool) -> ServerResult<()> {
    if verified {
        return Ok(());
    }
    Err(ServerError::Config(format!(
        "the {profile} profile found a task store whose `health_verified()` is the trait's \
         default, `false`: its `health()` may answer healthy without reaching its backend \
         (the default asks `count()`, whose default answers 0 without asking anything), so \
         readiness cannot tell that the store is down. A store of your own whose `health()` \
         fails when its reads or writes would answers `true` from `health_verified()`"
    )))
}

/// The refusal for a store the profile needs and the builder was not given.
fn missing(store: &str, call: &str, effect: &str) -> ServerError {
    ServerError::Config(format!(
        "the durable-production profile needs {store} ({call}): {effect}"
    ))
}

impl RequestHandlerBuilder {
    pub(super) fn has_profile(&self, kind: ProfileKind) -> bool {
        self.profiles.contains(&kind)
    }

    pub(super) fn card_pushes(&self) -> bool {
        matches!(
            &self.agent_card,
            CardSetting::Card(card) if card.capabilities.push_notifications == Some(true)
        )
    }

    /// `LocalDevelopment` with a profile that claims the opposite is refused;
    /// `DurableProduction`'s requirements are checked.
    pub(super) fn check_local_and_durable(&self) -> ServerResult<()> {
        if self.has_profile(ProfileKind::LocalDevelopment) {
            for (kind, name) in [
                (ProfileKind::Production, "Production"),
                (ProfileKind::DelegatedFleet, "DelegatedFleet"),
                (ProfileKind::DurableProduction, "DurableProduction"),
                (ProfileKind::RegulatedData, "RegulatedData"),
            ] {
                if self.has_profile(kind) {
                    return Err(ServerError::Config(format!(
                        "the local-development profile is for state that may be lost and \
                         data that need not be protected, and the {name} profile says \
                         otherwise: apply one"
                    )));
                }
            }
        }
        if self.has_profile(ProfileKind::DurableProduction) {
            if !self.interceptors.has_authenticator() {
                return Err(ServerError::Config(
                    "the durable-production profile needs an authenticating interceptor: \
                     otherwise any caller reaches every method and every task"
                        .to_owned(),
                ));
            }
            self.check_durable_task_store()?;
            self.check_keys_bind_requests("durable-production")?;
            self.check_durable_push()?;
            self.check_durable_side_stores()?;
            self.check_durable_claims()?;
            self.check_lease_grants_follow_the_claims()?;
        }
        Ok(())
    }

    fn check_durable_task_store(&self) -> ServerResult<()> {
        match &self.task_store {
            None => Err(missing(
                "a task store",
                "with_task_store",
                "the default keeps every task in this process, and a restart loses them",
            )),
            Some(store) if !store.durability().is_persistent() => Err(not_durable(
                "the task store",
                store.durability(),
                "a restart loses every task, and its event log",
                "Use SqliteTaskStore over a file (feature `sqlite`) or PostgresTaskStore \
                 (feature `postgres`)",
            )),
            Some(store) => unverified_health("durable-production", store.health_verified()),
        }
    }

    /// Checked only when the card promises push notifications.
    fn check_durable_push(&self) -> ServerResult<()> {
        if !self.card_pushes() {
            return Ok(());
        }
        let promised = "the card promises push notifications, and";
        match &self.push_config_store {
            None => {
                return Err(missing(
                    "a push-config store",
                    "with_push_config_store",
                    &format!("{promised} the default keeps every webhook in this process"),
                ));
            }
            Some(s) if !s.durability().is_persistent() => {
                return Err(not_durable(
                    "the push-config store",
                    s.durability(),
                    &format!("{promised} every webhook registered is lost at a restart"),
                    "Use SqlitePushConfigStore over a file or PostgresPushConfigStore",
                ));
            }
            Some(_) => {}
        }
        match &self.push_outbox {
            None => Err(missing(
                "a push outbox",
                "with_push_outbox",
                &format!(
                    "{promised} without one a delivery owed when the process stops is never made"
                ),
            )),
            Some(o) if !o.durability().is_persistent() => Err(not_durable(
                "the push outbox",
                o.durability(),
                &format!("{promised} a delivery owed when the process stops is never made"),
                "Use SqlitePushOutbox over a file or PostgresPushOutbox",
            )),
            // An event is stored only once its deliveries are reserved
            // (R-005): an outbox that keeps no reservations, or a task store
            // with no event log to settle one from, would leave a stored event
            // that no row owes.
            Some(o) if !o.supports_reservations() => Err(ServerError::Config(format!(
                "the durable-production profile: {promised} the push outbox keeps no \
                 reservations (PushOutbox::supports_reservations), so an event could be \
                 stored before its deliveries are recorded and lost with the process. Use \
                 SqlitePushOutbox or PostgresPushOutbox"
            ))),
            // A tenant's backlog is bounded by a quota, which refuses rather
            // than drops (X4-4): without one it is bounded only by the disk.
            Some(o) if o.quota().is_none() => Err(ServerError::Config(format!(
                "the durable-production profile: {promised} the push outbox keeps no \
                 per-tenant quota (PushOutbox::quota), so one tenant's backlog of owed \
                 deliveries is unbounded. Keep the stores' default quota or set one with \
                 with_quota"
            ))),
            Some(_) => match &self.task_store {
                Some(store) if !store.supports_event_log() => Err(ServerError::Config(format!(
                    "the durable-production profile: {promised} the task store keeps no \
                     event log (TaskStore::supports_event_log), which is what a push \
                     reservation is settled from. Use SqliteTaskStore or PostgresTaskStore"
                ))),
                _ => Ok(()),
            },
        }
    }

    /// The halt, lease and audit stores, each only when one is set.
    fn check_durable_side_stores(&self) -> ServerResult<()> {
        if let Some(d) = self
            .halt_store
            .as_ref()
            .and_then(|s| unless_persistent(s.durability()))
        {
            return Err(not_durable(
                "the halt store",
                d,
                "a restart forgets every halt",
                "Use SqliteHaltStore over a file or PostgresHaltStore",
            ));
        }
        if let Some(d) = self
            .lease_store
            .as_ref()
            .and_then(|s| unless_persistent(s.durability()))
        {
            return Err(not_durable(
                "the lease store",
                d,
                "a restart forgets every lease, and a delegated task runs on unwatched",
                "Use SqliteLeaseStore over a file or PostgresLeaseStore",
            ));
        }
        #[cfg(feature = "audit")]
        if let Some(d) = self
            .audit
            .as_ref()
            .and_then(|log| unless_persistent(log.store().durability()))
        {
            return Err(not_durable(
                "the audit store",
                d,
                "a restart loses the record of what the agent did",
                "Use SqliteAuditStore over a file or PostgresAuditStore",
            ));
        }
        Ok(())
    }

    /// The escape hatches this builder was given, each with what it gives up.
    fn hatches_given(&self) -> Vec<(&'static str, &'static str)> {
        let given = [
            self.has_profile(ProfileKind::LocalDevelopment),
            (self.has_profile(ProfileKind::Production)
                || self.has_profile(ProfileKind::DelegatedFleet))
                && self.allow_process_local_stores,
            self.has_profile(ProfileKind::MultiTenant)
                && matches!(self.tenant_isolation, TenantIsolation::SharedAccepted),
            !self.profiles.is_empty()
                && matches!(self.caller_isolation, Some(CallerIsolation::Shared)),
        ];
        let gives_up = [
            "tasks, webhooks, halts and leases may live in this process alone: a restart loses \
             them and no other process sees them",
            "halt, lease, push-config and audit stores are not checked against a task store \
             several processes share: a halt or a webhook may reach one replica only",
            "the task and push-config stores need not partition by tenant",
            "callers in one tenant reach each other's tasks",
        ];
        #[cfg_attr(not(feature = "audit"), allow(unused_mut))]
        let mut out: Vec<(&'static str, &'static str)> = HATCHES
            .iter()
            .zip(given)
            .zip(gives_up)
            .filter(|((_, given), _)| *given)
            .map(|(((call, _), _), lost)| (*call, lost))
            .collect();
        #[cfg(feature = "audit")]
        if self.has_profile(ProfileKind::Auditable) {
            if self.allow_ephemeral_audit_store {
                out.push((
                    "allow_ephemeral_audit_store()",
                    "the audit store is not required to outlive this process",
                ));
            }
            if self.allow_short_audit_retention {
                out.push((
                    "allow_short_audit_retention()",
                    "audit retention may be shorter than the EU AI Act six-month floor",
                ));
            }
        }
        out
    }

    /// The report of what this builder's profiles guarantee, with the escape
    /// hatches it was given; each hatch is also logged at WARN, here.
    pub(super) fn profile_report(&self) -> ProfileReport {
        let mut r = ProfileReport::default();
        for kind in &self.profiles {
            let (name, checked, unverifiable) = guarantees(*kind);
            ProfileReport::add(&mut r.profiles, &[name]);
            ProfileReport::add(&mut r.checked, checked);
            ProfileReport::add(&mut r.not_verifiable, unverifiable);
        }
        r.declared.clone_from(&self.external_controls);
        for (call, lost) in self.hatches_given() {
            // A guarantee a hatch turns off is not also listed as checked.
            if let Some((_, Some(negated))) = HATCHES.iter().find(|(c, _)| *c == call) {
                r.checked.retain(|c| c != negated);
            }
            trace_warn!(
                escape_hatch = call,
                gives_up = lost,
                "a deployment profile is relaxed"
            );
            r.disabled.push((call, lost));
        }
        r
    }
}
