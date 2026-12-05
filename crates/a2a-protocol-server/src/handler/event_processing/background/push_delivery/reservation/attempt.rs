// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! One attempt at a reservation, which `PushLanes::reserve_at` makes once,
//! or, under `DurableProduction`, until it is taken (R-005).

use std::sync::Arc;

use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::task::TaskId;

use super::super::lanes::{Lanes, PushLanes};
use super::super::outbox_worker;

/// One attempt at a reservation.
pub(super) enum Attempt {
    Reserved(String, Vec<(String, String)>),
    /// The task has no webhook.
    NoRows,
    ConfigsUnread,
    /// The outbox did not take the rows.
    Refused,
    /// The outbox refused the rows as larger than its quota allows when it
    /// holds nothing: its refusal.
    Oversized(a2a_protocol_types::error::A2aError),
}

impl PushLanes {
    /// One attempt of [`reserve_at`](Self::reserve_at).
    pub(super) async fn try_reserve(
        &self,
        lanes: &Arc<Lanes>,
        task_id: &TaskId,
        seq: u64,
        event: &StreamResponse,
    ) -> Attempt {
        let Some(outboxed) = lanes.outbox.as_ref() else {
            return Attempt::NoRows;
        };
        let Some(configs) =
            super::super::list_configs(task_id, &*lanes.store, &lanes.limits, &*lanes.metrics)
                .await
        else {
            return Attempt::ConfigsUnread;
        };
        let rows = outbox_worker::rows(task_id, &configs, std::slice::from_ref(event));
        if rows.is_empty() {
            return Attempt::NoRows;
        }
        let ids: Vec<(String, String)> = rows
            .iter()
            .map(|row| (row.config_id.clone(), row.delivery_id.clone()))
            .collect();
        let id = uuid::Uuid::new_v4().to_string();
        let reserved = outboxed
            .outbox
            .reserve(
                &id,
                seq,
                rows,
                lanes.per_webhook(),
                outbox_worker::hold(&lanes.limits),
            )
            .await;
        match reserved {
            Ok(dropped) => {
                for _ in 0..dropped {
                    lanes
                        .metrics
                        .on_push_delivery(crate::metrics::push_outcome::DROPPED);
                }
                // The worker also settles reservations a stopped replica left.
                self.start_worker();
                Attempt::Reserved(id, ids)
            }
            Err(err) if crate::push::is_outbox_oversized(&err) => {
                trace_error!(
                    task_id = %task_id,
                    error = %err,
                    "the push outbox refused a reservation no room will be made for"
                );
                lanes
                    .metrics
                    .on_push_delivery(crate::metrics::push_outcome::OVERSIZED);
                Attempt::Oversized(err)
            }
            Err(_err) => {
                trace_warn!(
                    task_id = %task_id,
                    error = %_err,
                    "the push outbox did not take a reservation"
                );
                Attempt::Refused
            }
        }
    }
}
