// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The killed process's view of the real stores: every call forwarded, and
//! at the kill point it says so and never returns, so the parent kills it
//! there. Its outbox worker's claims are leased for [`SHORT_LEASE`], so a row
//! it sent and never completed comes back to a survivor within the test.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::message::{Message, MessageId};
use a2a_protocol_types::params::ListTasksParams;
use a2a_protocol_types::responses::TaskListResponse;
use a2a_protocol_types::task::{Task, TaskId};
use tokio::sync::Notify;

use crate::push::PushOutbox;
use crate::push::outbox::{ClaimedDelivery, Held, NewDelivery, OutboxFuture, OutboxQuota};
use crate::store::{
    ArtifactDelta, EventHold, HistoryLimit, IdempotencyClaim, IdempotencyHolder, RecordedEvent,
    StoreDatabase, TaskStore, TurnClaimStore,
};

type Fut<'a, T> = Pin<Box<dyn Future<Output = A2aResult<T>> + Send + 'a>>;

/// The lease the killed process's worker takes its claims for.
pub(super) const SHORT_LEASE: Duration = Duration::from_secs(2);

/// Where the killed process stops, in the order an event passes them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Point {
    /// The event's push rows are reserved; it is not logged.
    Reserved,
    /// The event is logged; the task is not saved.
    Logged,
    /// The task is saved with the event's position (the commit point); the
    /// reservation is not armed.
    Stored,
    /// The reservation is armed (published); nothing is claimed.
    Armed,
    /// The row was claimed and sent to the webhook; it is not completed.
    Sent,
}

pub(super) const POINTS: [Point; 5] = [
    Point::Reserved,
    Point::Logged,
    Point::Stored,
    Point::Armed,
    Point::Sent,
];

/// Says the point is reached, then never returns.
fn stop<'a, T: Send + 'a>(reached: &'a Notify) -> Fut<'a, T> {
    Box::pin(async move {
        reached.notify_one();
        std::future::pending().await
    })
}

/// The task store, stopping at the log or task write the point names.
pub(super) struct DiesTasks {
    pub(super) inner: Arc<dyn TaskStore>,
    pub(super) at: Point,
    pub(super) reached: Arc<Notify>,
}

impl DiesTasks {
    /// A write of the task: stopped before it at `Logged`, after it at
    /// `Stored`.
    fn write<'a, T: Send + 'a>(&'a self, write: Fut<'a, T>) -> Fut<'a, T> {
        match self.at {
            Point::Logged => stop(&self.reached),
            Point::Stored => Box::pin(async move {
                write.await?;
                stop(&self.reached).await
            }),
            _ => write,
        }
    }
}

impl TaskStore for DiesTasks {
    fn durability(&self) -> crate::store::Durability {
        self.inner.durability()
    }
    fn save<'a>(&'a self, task: &'a Task) -> Fut<'a, ()> {
        self.write(self.inner.save(task))
    }
    fn get<'a>(&'a self, id: &'a TaskId) -> Fut<'a, Option<Task>> {
        self.inner.get(id)
    }
    fn get_with_position<'a>(&'a self, id: &'a TaskId) -> Fut<'a, Option<(Task, Option<u64>)>> {
        self.inner.get_with_position(id)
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
    fn count(&self) -> Fut<'_, u64> {
        self.inner.count()
    }
    fn health(&self) -> Fut<'_, ()> {
        self.inner.health()
    }
    fn health_verified(&self) -> bool {
        self.inner.health_verified()
    }
    fn isolates_tenants(&self) -> bool {
        self.inner.isolates_tenants()
    }
    fn supports_idempotency(&self) -> bool {
        self.inner.supports_idempotency()
    }
    fn database(&self) -> Option<StoreDatabase> {
        self.inner.database()
    }
    fn turn_claims(&self) -> Option<Arc<dyn TurnClaimStore>> {
        self.inner.turn_claims()
    }
    fn is_process_local(&self) -> bool {
        self.inner.is_process_local()
    }
    fn seals_content(&self) -> bool {
        self.inner.seals_content()
    }
    fn claim_idempotency_key<'a>(
        &'a self,
        key: &'a str,
        message_id: &'a MessageId,
        task_id: &'a TaskId,
    ) -> Fut<'a, IdempotencyClaim> {
        self.inner.claim_idempotency_key(key, message_id, task_id)
    }
    fn release_idempotency_key<'a>(&'a self, key: &'a str) -> Fut<'a, ()> {
        self.inner.release_idempotency_key(key)
    }
    fn release_idempotency_key_for<'a>(&'a self, key: &'a str, task_id: &'a TaskId) -> Fut<'a, ()> {
        self.inner.release_idempotency_key_for(key, task_id)
    }
    fn commit_idempotency_key<'a>(&'a self, key: &'a str, task_id: &'a TaskId) -> Fut<'a, bool> {
        self.inner.commit_idempotency_key(key, task_id)
    }
    fn idempotency_holder<'a>(&'a self, key: &'a str) -> Fut<'a, Option<IdempotencyHolder>> {
        self.inner.idempotency_holder(key)
    }
    fn save_artifact_delta<'a>(&'a self, task: &'a Task, delta: ArtifactDelta) -> Fut<'a, ()> {
        self.write(self.inner.save_artifact_delta(task, delta))
    }
    fn save_status_delta<'a>(&'a self, task: &'a Task) -> Fut<'a, ()> {
        self.write(self.inner.save_status_delta(task))
    }
    fn try_save_artifact_delta<'a>(
        &'a self,
        task: &'a Task,
        delta: ArtifactDelta,
    ) -> Fut<'a, bool> {
        self.write(self.inner.try_save_artifact_delta(task, delta))
    }
    fn try_save_status_delta<'a>(&'a self, task: &'a Task) -> Fut<'a, bool> {
        self.write(self.inner.try_save_status_delta(task))
    }
    fn save_appending_history<'a>(
        &'a self,
        task: &'a Task,
        messages: &'a [Message],
        limit: HistoryLimit,
    ) -> Fut<'a, ()> {
        self.write(self.inner.save_appending_history(task, messages, limit))
    }
    fn supports_event_log(&self) -> bool {
        self.inner.supports_event_log()
    }
    fn append_event<'a>(
        &'a self,
        task_id: &'a TaskId,
        seq: u64,
        event: &'a StreamResponse,
    ) -> Fut<'a, ()> {
        if self.at == Point::Reserved {
            return stop(&self.reached);
        }
        self.inner.append_event(task_id, seq, event)
    }
    fn last_event_seq<'a>(&'a self, task_id: &'a TaskId) -> Fut<'a, u64> {
        self.inner.last_event_seq(task_id)
    }
    fn read_events<'a>(
        &'a self,
        task_id: &'a TaskId,
        after_seq: u64,
        limit: usize,
    ) -> Fut<'a, Vec<RecordedEvent>> {
        self.inner.read_events(task_id, after_seq, limit)
    }
    fn hold_events(&self, task_id: &TaskId, after: u64) -> Option<EventHold> {
        self.inner.hold_events(task_id, after)
    }
    fn watch_event_log(&self, task_id: &TaskId) -> Option<crate::store::LogWatch> {
        self.inner.watch_event_log(task_id)
    }
    fn earliest_event_seq<'a>(&'a self, task_id: &'a TaskId) -> Fut<'a, Option<u64>> {
        self.inner.earliest_event_seq(task_id)
    }
    fn event_log_covers<'a>(&'a self, task_id: &'a TaskId, after_seq: u64) -> Fut<'a, bool> {
        self.inner.event_log_covers(task_id, after_seq)
    }
    fn trim_event_log<'a>(&'a self, task_id: &'a TaskId, below: u64) -> Fut<'a, u64> {
        self.inner.trim_event_log(task_id, below)
    }
}

/// The outbox, stopping after `arm` at `Armed` and before `complete` at
/// `Sent`; claims and renewals are for [`SHORT_LEASE`].
pub(super) struct DiesOutbox {
    pub(super) inner: Arc<dyn PushOutbox>,
    pub(super) at: Point,
    pub(super) reached: Arc<Notify>,
}

impl PushOutbox for DiesOutbox {
    fn is_process_local(&self) -> bool {
        self.inner.is_process_local()
    }
    fn durability(&self) -> crate::store::Durability {
        self.inner.durability()
    }
    fn record(&self, deliveries: Vec<NewDelivery>, per_webhook: usize) -> OutboxFuture<'_, usize> {
        self.inner.record(deliveries, per_webhook)
    }
    fn quota(&self) -> Option<OutboxQuota> {
        self.inner.quota()
    }
    fn claim<'a>(
        &'a self,
        owner: &'a str,
        max: usize,
        _lease: Duration,
    ) -> OutboxFuture<'a, Vec<ClaimedDelivery>> {
        self.inner.claim(owner, max, SHORT_LEASE)
    }
    fn complete(&self, seq: i64) -> OutboxFuture<'_, ()> {
        if self.at == Point::Sent {
            return stop(&self.reached);
        }
        self.inner.complete(seq)
    }
    fn retry_after<'a>(
        &'a self,
        seq: i64,
        owner: &'a str,
        after: Duration,
    ) -> OutboxFuture<'a, ()> {
        self.inner.retry_after(seq, owner, after)
    }
    fn pending(&self) -> OutboxFuture<'_, usize> {
        self.inner.pending()
    }
    fn supports_renewal(&self) -> bool {
        self.inner.supports_renewal()
    }
    fn renew<'a>(&'a self, owner: &'a str, _lease: Duration) -> OutboxFuture<'a, usize> {
        self.inner.renew(owner, SHORT_LEASE)
    }
    fn supports_reservations(&self) -> bool {
        self.inner.supports_reservations()
    }
    fn reserve<'a>(
        &'a self,
        reservation: &'a str,
        log_seq: u64,
        deliveries: Vec<NewDelivery>,
        per_webhook: usize,
        hold: Duration,
    ) -> OutboxFuture<'a, usize> {
        self.inner
            .reserve(reservation, log_seq, deliveries, per_webhook, hold)
    }
    fn arm<'a>(&'a self, reservation: &'a str) -> OutboxFuture<'a, usize> {
        if self.at != Point::Armed {
            return self.inner.arm(reservation);
        }
        Box::pin(async move {
            self.inner.arm(reservation).await?;
            stop(&self.reached).await
        })
    }
    fn release<'a>(&'a self, reservation: &'a str) -> OutboxFuture<'a, ()> {
        self.inner.release(reservation)
    }
    fn extend_hold<'a>(&'a self, reservation: &'a str, hold: Duration) -> OutboxFuture<'a, usize> {
        self.inner.extend_hold(reservation, hold)
    }
    fn held_for_task<'a>(
        &'a self,
        tenant: &'a str,
        caller: Option<&'a str>,
        task_id: &'a str,
    ) -> OutboxFuture<'a, Vec<Held>> {
        self.inner.held_for_task(tenant, caller, task_id)
    }
    fn held(&self, limit: usize) -> OutboxFuture<'_, Vec<Held>> {
        self.inner.held(limit)
    }
}
