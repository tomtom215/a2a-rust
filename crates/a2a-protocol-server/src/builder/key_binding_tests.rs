// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The strict profiles refuse a task store that honours idempotency keys but
//! keeps only the message id with a key (X4-13): a send reusing a key and a
//! message id for another request would be answered with the first send's
//! task. A store that binds what a key was claimed for, or honours no keys,
//! is not refused for this.

use std::future::Future;
use std::pin::Pin;

use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::message::MessageId;
use a2a_protocol_types::params::ListTasksParams;
use a2a_protocol_types::responses::TaskListResponse;
use a2a_protocol_types::task::{Task, TaskId};

use super::{authenticated, durable, refusal};
use crate::profile::Profile;
use crate::store::{
    Durability, IdempotencyClaim, IdempotencyHolder, IdempotencyStore, InMemoryTaskStore,
    RequestFingerprint, TaskRepository, TaskStore,
};

type Fut<'a, T> = Pin<Box<dyn Future<Output = A2aResult<T>> + Send + 'a>>;

/// A durable store of the caller's own that honours keys, binding what they
/// were claimed for when `binds` is set (the in-memory store under it does).
struct OwnStore {
    inner: InMemoryTaskStore,
    keys: bool,
    binds: bool,
}

impl OwnStore {
    fn new(keys: bool, binds: bool) -> Self {
        Self {
            inner: InMemoryTaskStore::new(),
            keys,
            binds,
        }
    }
}

impl TaskRepository for OwnStore {
    fn save<'a>(&'a self, task: &'a Task) -> Fut<'a, ()> {
        self.inner.save(task)
    }
    fn get<'a>(&'a self, id: &'a TaskId) -> Fut<'a, Option<Task>> {
        self.inner.get(id)
    }
    fn list<'a>(&'a self, params: &'a ListTasksParams) -> Fut<'a, TaskListResponse> {
        self.inner.list(params)
    }
    fn insert_if_absent<'a>(&'a self, task: &'a Task) -> Fut<'a, bool> {
        self.inner.insert_if_absent(task)
    }
    fn delete<'a>(&'a self, id: &'a TaskId) -> Fut<'a, ()> {
        self.inner.delete(id)
    }
    fn durability(&self) -> Durability {
        Durability::Persistent
    }
    fn health_verified(&self) -> bool {
        true
    }
}

impl IdempotencyStore for OwnStore {
    fn binds_request_content(&self) -> bool {
        self.binds
    }
    fn claim_idempotency_key_for<'a>(
        &'a self,
        key: &'a str,
        message_id: &'a MessageId,
        task_id: &'a TaskId,
        fingerprint: &'a RequestFingerprint,
    ) -> Fut<'a, IdempotencyClaim> {
        self.inner
            .claim_idempotency_key_for(key, message_id, task_id, fingerprint)
    }
    fn claim_idempotency_key<'a>(
        &'a self,
        key: &'a str,
        message_id: &'a MessageId,
        task_id: &'a TaskId,
    ) -> Fut<'a, IdempotencyClaim> {
        self.inner.claim_idempotency_key(key, message_id, task_id)
    }
    fn commit_idempotency_key<'a>(&'a self, key: &'a str, task_id: &'a TaskId) -> Fut<'a, bool> {
        self.inner.commit_idempotency_key(key, task_id)
    }
    fn release_idempotency_key<'a>(&'a self, key: &'a str) -> Fut<'a, ()> {
        self.inner.release_idempotency_key(key)
    }
    fn release_idempotency_key_for<'a>(&'a self, key: &'a str, task_id: &'a TaskId) -> Fut<'a, ()> {
        self.inner.release_idempotency_key_for(key, task_id)
    }
    fn idempotency_holder<'a>(&'a self, key: &'a str) -> Fut<'a, Option<IdempotencyHolder>> {
        self.inner.idempotency_holder(key)
    }
}

impl TaskStore for OwnStore {
    fn idempotency_store(&self) -> Option<&dyn IdempotencyStore> {
        self.keys.then_some(self)
    }
}

#[test]
fn durable_production_refuses_keys_bound_to_the_message_id_alone() {
    let why = refusal(
        durable()
            .with_interceptor(authenticated())
            .with_task_store(OwnStore::new(true, false))
            .share_tasks_across_callers(),
    );
    assert!(why.contains("durable-production profile"), "{why}");
    assert!(why.contains("binds_request_content()"), "{why}");
}

#[test]
fn production_refuses_keys_bound_to_the_message_id_alone() {
    let why = refusal(
        crate::RequestHandlerBuilder::new(super::Idle)
            .without_agent_card()
            .with_profile(Profile::Production)
            .with_interceptor(authenticated())
            .with_halt_store(crate::store::InMemoryHaltStore::new())
            .with_lease_store(crate::store::InMemoryLeaseStore::new())
            .with_task_store(OwnStore::new(true, false)),
    );
    assert!(why.contains("the production profile"), "{why}");
    assert!(why.contains("binds_request_content()"), "{why}");
}

#[test]
fn a_store_that_binds_its_keys_or_honours_none_is_accepted() {
    for (keys, binds) in [(true, true), (false, false)] {
        durable()
            .with_interceptor(authenticated())
            .with_task_store(OwnStore::new(keys, binds))
            .with_turn_claims(super::DeclaredClaims::new(
                crate::store::Durability::Persistent,
                true,
            ))
            .share_tasks_across_callers()
            .build()
            .unwrap_or_else(|e| panic!("keys {keys}, binds {binds}: {e}"));
    }
}
