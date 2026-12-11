// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A renewal that asks for the lease alone (ADR 0044, audit
//! NEW-h-designs-3).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use a2a_protocol_extensions::lease::{
    LEASE_EXTENSION_URI, LEASE_GROUP_EXTENSION_URI, LEASE_GROUP_TASK_PREFIX, LEASE_RENEWAL_ONLY_URI,
};
use a2a_protocol_types::error::{A2aError, A2aResult};
use a2a_protocol_types::message::Part;
use a2a_protocol_types::params::TaskQueryParams;
use a2a_protocol_types::task::{TaskId, TaskState};

use super::tests::{TTL, reaches, start, tasks};
use crate::builder::RequestHandlerBuilder;
use crate::error::ServerError;
use crate::store::lease::now_unix_ms;
use crate::store::{InMemoryLeaseStore, LeaseStore};
use crate::{EventEmitter, agent_executor};

/// Writes an artifact, then works until cancelled.
struct Produces;
agent_executor!(Produces, |ctx, queue| async {
    let emit = EventEmitter::new(ctx, queue);
    emit.artifact("a", vec![Part::text("big")], None, Some(true))
        .await?;
    emit.status(TaskState::Working).await?;
    ctx.cancellation_token.cancelled().await;
    Ok(())
});

/// A renewal that activates the renewal-only extension beside the lease one
/// renews and is answered with the status alone; one that does not, and a
/// plain read, get the whole task (ADR 0044, audit NEW-h-designs-3).
#[tokio::test]
async fn a_renewal_only_read_renews_and_answers_with_the_status_alone() {
    let leases = InMemoryLeaseStore::new();
    let store = tasks();
    let h = RequestHandlerBuilder::new(Produces)
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&store))
        .with_lease_store(leases.clone())
        .build()
        .expect("handler");
    let id = start(&h, Some(TTL)).await.unwrap();
    reaches(&h, &id, TaskState::Working, Duration::from_secs(5)).await;
    // The task has metadata too, so that leaving it out is visible. The
    // executor writes nothing more once it is working.
    let mut stored = store.get(&TaskId::new(&*id)).await.unwrap().unwrap();
    stored.metadata = Some(serde_json::json!({ "k": 1 }));
    store.save(&stored).await.unwrap();
    let get = |uris: &str| {
        let headers = HashMap::from([("a2a-extensions".to_owned(), uris.to_owned())]);
        let h = &h;
        let id = id.clone();
        async move {
            h.on_get_task(TaskQueryParams::new(id), Some(&headers))
                .await
                .expect("get")
        }
    };
    // A deadline at the epoch, so the renewal's is now plus the time to live,
    // bracketed by the clock read before and after the call.
    let ttl_ms = i64::try_from(TTL.as_millis()).unwrap();
    leases.grant("", &id, ttl_ms, 0).await.unwrap();
    let from = now_unix_ms();
    let only = get(&format!("{LEASE_EXTENSION_URI}, {LEASE_RENEWAL_ONLY_URI}")).await;
    let to = now_unix_ms();
    let renewed = leases.deadline("", &id).await.unwrap().expect("a lease");
    assert!(
        from + ttl_ms <= renewed && renewed <= to + ttl_ms,
        "renewed to {renewed}, not now ({from}..={to}) plus {ttl_ms}"
    );
    assert_eq!(only.status.state, TaskState::Working);
    assert_eq!(
        (only.artifacts, only.history, only.metadata),
        (None, None, None)
    );
    for uris in [LEASE_EXTENSION_URI, LEASE_RENEWAL_ONLY_URI, ""] {
        let whole = get(uris).await;
        assert_eq!(whole.artifacts.map(|a| a.len()), Some(1), "{uris:?}");
        assert!(whole.history.is_some_and(|h| !h.is_empty()), "{uris:?}");
        assert_eq!(
            whole.metadata,
            Some(serde_json::json!({ "k": 1 })),
            "{uris:?}"
        );
    }
}

/// R5 (2026-11-28): a renewal that asked for the lease alone and renewed
/// nothing is refused, so the parent does not take its child for protected.
/// The store holds no live lease of the task in the caller's partition: one
/// released, one expired at the reaper's commit point, or one granted before
/// leases were kept under the partition (only its tenant-only key exists),
/// which a replica refused traffic by readiness still answers when a request
/// reaches it directly. An ended task's renewal is answered, so the parent
/// reads that it ended and stops; a plain read is answered whatever the lease.
/// Before, each was answered as if renewed.
#[tokio::test]
async fn a_renewal_only_read_that_renews_nothing_is_refused() {
    let leases = InMemoryLeaseStore::new();
    let store = tasks();
    let h = RequestHandlerBuilder::new(Produces)
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&store))
        .with_lease_store(leases.clone())
        .build()
        .expect("handler");
    let id = start(&h, Some(TTL)).await.unwrap();
    reaches(&h, &id, TaskState::Working, Duration::from_secs(5)).await;
    let read = |uris: String| {
        let headers = HashMap::from([("a2a-extensions".to_owned(), uris)]);
        let h = &h;
        let id = id.clone();
        async move {
            h.on_get_task(TaskQueryParams::new(id), Some(&headers))
                .await
        }
    };
    let only = || format!("{LEASE_EXTENSION_URI}, {LEASE_RENEWAL_ONLY_URI}");
    // Granted under another key: what a 0.16.0 replica granted, or another
    // caller's partition.
    leases.release("", &id).await.unwrap();
    leases
        .grant("someone-else", &id, 60_000, i64::MAX)
        .await
        .unwrap();
    let refused = read(only()).await.expect_err("renewed nothing");
    assert!(refused.to_string().contains("not renewed"), "{refused}");
    // Expired at the commit point: no renewal revives it.
    leases.grant("", &id, 1, 1).await.unwrap();
    assert!(leases.expire("", &id, 1).await.unwrap());
    assert!(read(only()).await.is_err(), "an expired lease");
    // A read that asked for more is still answered.
    let whole = read(LEASE_EXTENSION_URI.to_owned()).await.expect("a read");
    assert_eq!(whole.status.state, TaskState::Working);
    // An ended task's renewal is answered with its ending.
    h.on_cancel_task(
        a2a_protocol_types::params::CancelTaskParams::new(id.clone()),
        None,
    )
    .await
    .expect("cancel");
    reaches(&h, &id, TaskState::Canceled, Duration::from_secs(5)).await;
    let ended = read(only()).await.expect("an ended task's renewal");
    assert_eq!(ended.status.state, TaskState::Canceled);
}

#[derive(Clone, Default)]
struct FailingRenewStore {
    inner: InMemoryLeaseStore,
}

impl LeaseStore for FailingRenewStore {
    fn grant<'a>(
        &'a self,
        tenant: &'a str,
        task: &'a str,
        ttl_ms: i64,
        deadline_ms: i64,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        self.inner.grant(tenant, task, ttl_ms, deadline_ms)
    }

    fn renew<'a>(
        &'a self,
        _tenant: &'a str,
        _task: &'a str,
        _now_ms: i64,
    ) -> Pin<Box<dyn Future<Output = A2aResult<bool>> + Send + 'a>> {
        Box::pin(async { Err(A2aError::internal("transient db outage")) })
    }

    fn deadline<'a>(
        &'a self,
        tenant: &'a str,
        task: &'a str,
    ) -> Pin<Box<dyn Future<Output = A2aResult<Option<i64>>> + Send + 'a>> {
        self.inner.deadline(tenant, task)
    }

    fn release<'a>(
        &'a self,
        tenant: &'a str,
        task: &'a str,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        self.inner.release(tenant, task)
    }

    fn supports_lease_groups(&self) -> bool {
        true
    }

    fn renew_group<'a>(
        &'a self,
        _tenant: &'a str,
        _group_id: &'a str,
        _now_ms: i64,
    ) -> Pin<Box<dyn Future<Output = A2aResult<bool>> + Send + 'a>> {
        Box::pin(async { Err(A2aError::internal("transient db outage")) })
    }
}

/// A transient lease-store write failure during renewal must surface as
/// `ServerError::Internal` (retryable) rather than `UnsupportedOperation`
/// (which `RenewalWheel` treats as permanent and stops renewing forever).
#[tokio::test]
async fn transient_lease_store_error_returns_internal_not_unsupported_operation() {
    let store = tasks();
    let h = RequestHandlerBuilder::new(Produces)
        .without_agent_card()
        .with_task_store_arc(Arc::clone(&store))
        .with_lease_store(FailingRenewStore::default())
        .build()
        .expect("handler");
    let id = start(&h, Some(TTL)).await.unwrap();
    reaches(&h, &id, TaskState::Working, Duration::from_secs(5)).await;

    let only_headers = HashMap::from([(
        "a2a-extensions".to_owned(),
        format!("{LEASE_EXTENSION_URI}, {LEASE_RENEWAL_ONLY_URI}"),
    )]);
    let err = h
        .on_get_task(TaskQueryParams::new(id), Some(&only_headers))
        .await
        .expect_err("store error must refuse renewal-only");
    assert!(
        matches!(err, ServerError::Internal(_)),
        "expected retryable Internal error, got {err:?}"
    );

    let group_headers = HashMap::from([(
        "a2a-extensions".to_owned(),
        LEASE_GROUP_EXTENSION_URI.to_owned(),
    )]);
    let group_err = h
        .on_get_task(
            TaskQueryParams::new(format!("{LEASE_GROUP_TASK_PREFIX}deadbeef")),
            Some(&group_headers),
        )
        .await
        .expect_err("store error must refuse group renewal");
    assert!(
        matches!(group_err, ServerError::Internal(_)),
        "expected retryable Internal error for group renewal, got {group_err:?}"
    );
}
