// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Shared low-level helpers re-exported strictly for companion workspace crates
//! (`a2a-audit`, `a2a-swarm`, `a2a-tool-loop`).
//!
//! Not part of the public stability contract.

#![allow(missing_docs)]

pub use crate::causes;
#[cfg(any(feature = "crypto-aws-lc-rs", feature = "crypto-ring"))]
pub use crate::crypto;
pub use crate::deadline;
#[cfg(feature = "otel")]
pub use crate::otel::GlobalInstrument;
#[cfg(feature = "tls-rustls")]
pub use crate::push::sender::build_push_https_client;
pub use crate::push::sender::{PushHttpClient, build_push_http_client};
#[cfg(feature = "otel")]
pub use crate::rpc_span::record_finish_reason;
#[cfg(feature = "tracing")]
pub use crate::rpc_span::untraced;
#[cfg(any(feature = "sqlite", feature = "postgres"))]
pub use crate::sql_error;
#[cfg(feature = "sqlite")]
pub use crate::sqlite_pool;
#[cfg(any(feature = "sqlite", feature = "postgres"))]
pub use crate::store::claim::authority as claim_authority;
pub use crate::store::halt::SIGNAL_CAPACITY as HALT_SIGNAL_CAPACITY;
#[cfg(any(feature = "sqlite", feature = "postgres"))]
pub use crate::store::halt::{
    from_row as halt_from_row, scope_from_key as halt_scope_from_key, scope_key as halt_scope_key,
};
#[cfg(any(feature = "sqlite", feature = "postgres"))]
pub use crate::store::lease::lapsed_rows as lease_lapsed_rows;
#[cfg(feature = "postgres")]
pub use crate::store::pg_retry;
#[cfg(feature = "postgres")]
pub use crate::store::pg_schema;
#[cfg(feature = "postgres")]
pub use crate::store::postgres_store::pool::pg_pool;
pub use crate::store::tenant as tenant_store;
pub mod reaper_driver {
    pub use crate::handler::claims::reaper::driver::{ClaimsGuard, ReaperDriver, start_reaper};
}
#[cfg(feature = "tracing")]
pub use crate::store::traced::TracedTaskStore;
pub use crate::url_guard;
