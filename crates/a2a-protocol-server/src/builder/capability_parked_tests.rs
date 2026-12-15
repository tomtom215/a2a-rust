// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The production profile and a task store's parked tasks (register X2-24):
//! a store must say it lists them, and each wrapper answers for the store
//! it wraps.

use super::*;

/// Declares durability and health, and lists its parked tasks or not.
struct Parks(InMemoryTaskStore, bool);

impl crate::store::TaskRepository for Parks {
    required!();
    fn durability(&self) -> Durability {
        Durability::Persistent
    }
    fn health_verified(&self) -> bool {
        true
    }
    fn isolates_tenants(&self) -> bool {
        true
    }
    fn parked_tasks<'a>(
        &'a self,
        after: Option<&'a crate::store::ParkedTask>,
        limit: usize,
    ) -> crate::store::ParkedPage<'a> {
        self.0.parked_tasks(after, limit)
    }
    fn lists_parked_tasks(&self) -> bool {
        self.1
    }
}

impl crate::store::TaskStore for Parks {}

/// When a halt store is configured under `Profile::Production` (or always under
/// `Profile::DelegatedFleet`), a task store keeping `lists_parked_tasks()`'s
/// default is refused, and declaring it clears the check.
#[test]
fn production_refuses_a_task_store_that_cannot_list_its_parked_tasks() {
    let production = |lists| {
        crate::RequestHandlerBuilder::new(super::super::Idle)
            .without_agent_card()
            .with_profile(crate::profile::Profile::Production)
            .with_interceptor(authenticated())
            .with_halt_store(crate::store::InMemoryHaltStore::new())
            .with_lease_store(crate::store::InMemoryLeaseStore::new())
            .with_turn_claims(crate::store::InMemoryTurnClaims::new())
            .with_task_store(Parks(InMemoryTaskStore::new(), lists))
    };
    let why = refusal(production(false));
    assert!(why.contains("lists_parked_tasks()"), "{why}");
    // Declared, it passes this check (and under DelegatedFleet, what is refused next is the signer).
    let fleet = crate::RequestHandlerBuilder::new(super::super::Idle)
        .without_agent_card()
        .with_profile(crate::profile::Profile::DelegatedFleet)
        .with_interceptor(authenticated())
        .with_halt_store(crate::store::InMemoryHaltStore::new())
        .with_lease_store(crate::store::InMemoryLeaseStore::new())
        .with_turn_claims(crate::store::InMemoryTurnClaims::new())
        .with_task_store(Parks(InMemoryTaskStore::new(), true));
    let next = refusal(fleet);
    assert!(!next.contains("lists_parked_tasks()"), "{next}");
    assert!(next.contains("content signer"), "{next}");
}

/// The stores this crate ships list their parked tasks; a wrapper answers its
/// inner store's (the audited store's forwarding test).
#[test]
fn the_shipped_stores_and_wrappers_list_their_parked_tasks() {
    assert!(InMemoryTaskStore::new().lists_parked_tasks());
    assert!(crate::store::InMemoryTaskStore::new().lists_parked_tasks());
    assert!(!Parks(InMemoryTaskStore::new(), false).lists_parked_tasks());
}

/// Names a database (so `TracedTaskStore::wrap` wraps it), and answers
/// `lists_parked_tasks` and `health_verified` with its flag.
#[cfg(feature = "tracing")]
struct Named(InMemoryTaskStore, bool);

#[cfg(feature = "tracing")]
impl crate::store::TaskRepository for Named {
    required!();
    fn database(&self) -> Option<crate::store::StoreDatabase> {
        Some(crate::store::database::DeclaresDatabase::declared())
    }
    fn lists_parked_tasks(&self) -> bool {
        self.1
    }
    fn health_verified(&self) -> bool {
        self.1
    }
}

#[cfg(feature = "tracing")]
impl crate::store::TaskStore for Named {}

/// `TracedTaskStore::wrap` wraps only a store that names a database, so the
/// in-memory stores of the test below come back unwrapped: this one is what
/// reaches the traced store's forwarding, each answer either way.
#[cfg(feature = "tracing")]
#[test]
fn the_traced_store_answers_for_the_store_it_wraps() {
    for answer in [true, false] {
        let wrapped = crate::store::traced::TracedTaskStore::wrap(Arc::new(Named(
            InMemoryTaskStore::new(),
            answer,
        )));
        assert!(wrapped.database().is_some(), "wrapped");
        assert_eq!(
            wrapped.lists_parked_tasks(),
            answer,
            "traced named {answer}"
        );
        assert_eq!(wrapped.health_verified(), answer, "traced named {answer}");
    }
}
