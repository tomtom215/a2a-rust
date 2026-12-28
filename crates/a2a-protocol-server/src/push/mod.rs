// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Push notification configuration storage and delivery.

use a2a_protocol_types::events::StreamResponse;

#[cfg(any(feature = "sqlite", feature = "postgres"))]
pub mod cipher;
pub mod config_store;
pub(crate) mod gate;
pub(crate) mod health;
pub mod outbox;
mod pinning;
mod request;
pub mod sender;
pub mod webhook;

#[cfg(feature = "sqlite")]
pub mod sqlite_config_store;

#[cfg(feature = "postgres")]
pub mod postgres_config_store;

pub use a2a_protocol_types::cipher::AeadCipher;
pub use config_store::{InMemoryPushConfigStore, PushConfigStore};
#[cfg(feature = "postgres")]
pub use outbox::PostgresPushOutbox;
#[cfg(feature = "sqlite")]
pub use outbox::SqlitePushOutbox;
pub use outbox::{
    DeadLetterEntry, InMemoryPushOutbox, OutboxQuota, PushOutbox, is_outbox_full,
    is_outbox_oversized, outbox_full, outbox_oversized,
};
pub use request::{current_delivery_id, with_delivery_id};
#[cfg(feature = "compat-v0")]
pub use request::{current_v03_task_snapshot, with_v03_task_snapshot};
pub use sender::{HttpPushSender, PushRetryPolicy, PushSender};
pub use webhook::{WEBHOOK_ID_HEADER, WEBHOOK_SIGNATURE_HEADER, WEBHOOK_TIMESTAMP_HEADER};
#[cfg(any(feature = "crypto-aws-lc-rs", feature = "crypto-ring"))]
pub use webhook::{WebhookSigningAlg, WebhookSigningConfig};

#[cfg(feature = "sqlite")]
pub use sqlite_config_store::SqlitePushConfigStore;

#[cfg(feature = "postgres")]
pub use postgres_config_store::PostgresPushConfigStore;

/// Whether `event` ends a turn (a terminal or interrupted status). Kept below
/// the handler layer because push outbox and push health checks share this
/// classification with the handler's lanes.
pub(crate) const fn ends_turn(event: &StreamResponse) -> bool {
    let state = match event {
        StreamResponse::StatusUpdate(update) => update.status.state,
        StreamResponse::Task(task) => task.status.state,
        _ => return false,
    };
    state.is_terminal() || state.is_interrupted()
}
