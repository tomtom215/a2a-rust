// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Deliveries the push outbox did not take, sent from memory.

use a2a_protocol_types::task::TaskId;
use futures_util::StreamExt as _;

use super::Recorded;
use super::lanes::Lanes;
use super::outbox_worker::Outboxed;
use crate::metrics::push_outcome;
use crate::push::outbox::NewDelivery;

/// Delivers `rows`, which the outbox did not take, now: an event at a time,
/// in order, to its configs together, each under its row's delivery id. A
/// repeat of the same delivery later (an ending the reaper records again
/// once it is owed) carries the same id, as the outbox promises, and the
/// webhook can tell it from a second event (until 2026-11-29 these went with
/// no id, and a sender made one up per attempt).
pub(super) async fn deliver(
    lanes: &Lanes,
    task_id: &TaskId,
    configs: &[a2a_protocol_types::push::TaskPushNotificationConfig],
    rows: &[NewDelivery],
) {
    let timeout_label = super::timeout_outcome(&*lanes.sender, &lanes.limits);
    #[cfg(feature = "compat-v0")]
    let v03_snapshot = if configs.iter().any(super::config_is_v0) {
        match lanes.tasks.as_ref() {
            Some(tasks) => tasks.get(task_id).await.ok().flatten(),
            None => None,
        }
    } else {
        None
    };
    // Rows are made event by event, one for each config with an id
    // (`rows_with_ids`).
    let per_event = configs.iter().filter(|c| c.id.is_some()).count().max(1);
    for event_rows in rows.chunks(per_event) {
        let mut in_flight = futures_util::stream::FuturesUnordered::new();
        for row in event_rows {
            let Some(config) = configs
                .iter()
                .find(|c| c.id.as_deref() == Some(row.config_id.as_str()))
            else {
                continue;
            };
            #[cfg(feature = "compat-v0")]
            let snap = v03_snapshot.clone();
            in_flight.push(async move {
                let fut = crate::push::with_delivery_id(
                    row.delivery_id.clone(),
                    super::deliver_once(
                        task_id,
                        &*lanes.sender,
                        config,
                        &row.event,
                        lanes.limits.push_delivery_timeout,
                        timeout_label,
                    ),
                );
                #[cfg(feature = "compat-v0")]
                if let Some(task) = snap {
                    return crate::push::with_v03_task_snapshot(task, fut).await;
                }
                fut.await
            });
        }
        while let Some(outcome) = in_flight.next().await {
            lanes.metrics.on_push_delivery(outcome);
        }
    }
}

/// The first wait, and the longest, between two attempts to record rows the
/// outbox refused.
pub(super) const RECORD_AGAIN_FIRST: std::time::Duration = std::time::Duration::from_millis(100);
pub(super) const RECORD_AGAIN_MAX: std::time::Duration = std::time::Duration::from_secs(5);

/// Records `rows` again, the same rows and so the same delivery ids, until
/// the outbox takes them, refuses them for good (X4-4), or the handler shuts
/// down (X3-9). The lane waits
/// meanwhile, so the task's later deliveries stay behind them; the lane's
/// queue is bounded as it always is. A shutdown first leaves them sent once,
/// from memory: what a process stopped at that moment would have left.
pub(super) async fn record_until_taken(
    lanes: &Lanes,
    outboxed: &Outboxed,
    _task_id: &TaskId,
    rows: Vec<NewDelivery>,
) -> Recorded {
    let mut wait = RECORD_AGAIN_FIRST;
    loop {
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = lanes.shutdown.cancelled() => {
                trace_warn!(
                    task_id = %_task_id,
                    "shut down before the push outbox took these deliveries; they were sent once, from memory"
                );
                return Recorded::FromMemory;
            }
        }
        match outboxed
            .outbox
            .record(rows.clone(), lanes.per_webhook())
            .await
        {
            Ok(dropped) => {
                for _ in 0..dropped {
                    lanes.metrics.on_push_delivery(push_outcome::DROPPED);
                }
                outboxed.wake.notify_one();
                return Recorded::Durable;
            }
            // No room will be made for them: they were sent once, from memory
            // (X4-4).
            Err(err) if crate::push::is_outbox_oversized(&err) => {
                trace_error!(task_id = %_task_id, error = %err, "the push outbox refuses these deliveries for good; they were sent once, from memory");
                lanes.metrics.on_push_delivery(push_outcome::OVERSIZED);
                return Recorded::FromMemory;
            }
            Err(_err) => {
                trace_warn!(task_id = %_task_id, error = %_err, "the push outbox still refuses these deliveries; trying again");
                wait = (wait * 2).min(RECORD_AGAIN_MAX);
            }
        }
    }
}
