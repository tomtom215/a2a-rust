// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Deliveries the push outbox did not take, sent from memory.

use a2a_protocol_types::task::TaskId;
use futures_util::StreamExt as _;

use super::lanes::Lanes;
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
            in_flight.push(crate::push::with_delivery_id(
                row.delivery_id.clone(),
                super::deliver_once(
                    task_id,
                    &*lanes.sender,
                    config,
                    &row.event,
                    lanes.limits.push_delivery_timeout,
                    timeout_label,
                ),
            ));
        }
        while let Some(outcome) = in_flight.next().await {
            lanes.metrics.on_push_delivery(outcome);
        }
    }
}
