// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Shared low-level helpers re-exported strictly for companion workspace crates
//! (`a2a-audit`, `a2a-swarm`, `a2a-tool-loop`) and SDK cross-crate integration
//! tests.
//!
//! Not part of the public stability contract.

#![allow(missing_docs)]

pub mod causes {
    pub use crate::causes::with_causes;
}

#[cfg(feature = "otel")]
pub use crate::otel::instrument::GlobalInstrument;
#[cfg(feature = "tls-rustls")]
pub use crate::push::sender::build_push_https_client;
pub use crate::push::sender::{PushHttpClient, build_push_http_client};
#[cfg(feature = "otel")]
pub use crate::rpc_span::record_finish_reason;
#[cfg(feature = "tracing")]
pub use crate::rpc_span::untraced;

#[cfg(any(feature = "sqlite", feature = "postgres"))]
pub mod sql_error {
    pub use crate::sql_error::{Db, sql_error};
}

#[cfg(feature = "sqlite")]
pub mod sqlite_pool {
    pub use crate::sqlite_pool::{
        acquire_secure_delete, begin_immediate, begin_immediate_on, checkpoint_truncate,
        is_in_memory, sqlite_pool,
    };
}

#[cfg(any(feature = "sqlite", feature = "postgres"))]
pub mod claim_authority {
    #[cfg(feature = "postgres")]
    pub use crate::store::claim::authority::{pg_establish, pg_read};
    #[cfg(feature = "sqlite")]
    pub use crate::store::claim::authority::{sqlite_establish, sqlite_read};
}

pub use crate::store::halt::SIGNAL_CAPACITY as HALT_SIGNAL_CAPACITY;
#[cfg(any(feature = "sqlite", feature = "postgres"))]
pub use crate::store::halt::{
    from_row as halt_from_row, scope_from_key as halt_scope_from_key, scope_key as halt_scope_key,
};
#[cfg(any(feature = "sqlite", feature = "postgres"))]
pub use crate::store::lease::listing::lapsed_rows as lease_lapsed_rows;

#[cfg(feature = "postgres")]
pub mod pg_retry {
    pub use crate::store::pg_retry::{checked, retry};
}

#[cfg(feature = "postgres")]
pub mod pg_schema {
    pub use crate::store::pg_schema::apply;
}

#[cfg(feature = "postgres")]
pub use crate::store::postgres_store::pool::pg_pool;

pub mod reaper_driver {
    pub use crate::handler::claims::reaper::driver::{ClaimsGuard, ReaperDriver, start_reaper};
}

#[cfg(feature = "tracing")]
pub use crate::store::traced::TracedTaskStore;
