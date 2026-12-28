// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Consolidated cross-crate integration tests spanning `a2a-protocol-server`,
//! `a2a-audit`, `a2a-swarm`, `a2a-tool-loop`, and `a2a-skills`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    dead_code
)]

#[cfg(all(feature = "audit", feature = "sqlite"))]
mod admin_control_plane;
#[cfg(all(feature = "audit", feature = "grpc"))]
mod admin_grpc;
#[cfg(all(feature = "audit", feature = "encryption", feature = "sqlite"))]
mod crypto_interop;
#[cfg(all(
    feature = "audit",
    feature = "encryption",
    feature = "sqlite",
    feature = "tool-loop"
))]
mod gdpr_fail_closed_and_non_oom;
#[cfg(all(
    feature = "audit",
    feature = "encryption",
    feature = "sqlite",
    feature = "signing"
))]
mod post_quantum_server;
#[cfg(all(feature = "audit", feature = "encryption", feature = "sqlite"))]
mod sql_tx_indexes_reaper_audit;
#[cfg(all(feature = "audit", feature = "sqlite"))]
mod sqlite_begin_immediate_tests;

#[cfg(all(feature = "otlp", feature = "tool-loop"))]
#[path = "../../../a2a-protocol-server/tests/tracing_and_spans/telemetry_export/body.rs"]
mod body;
#[cfg(all(feature = "otlp", feature = "tool-loop"))]
#[path = "../../../a2a-protocol-server/tests/tracing_and_spans/telemetry_export/certs.rs"]
mod certs;
#[cfg(all(feature = "otlp", feature = "tool-loop"))]
#[path = "../../../a2a-protocol-server/tests/tracing_and_spans/telemetry_export/collector.rs"]
mod collector;
#[cfg(all(feature = "otlp", feature = "tool-loop"))]
mod tool_loop_spans;

#[cfg(all(feature = "otlp", feature = "tool-loop"))]
pub(crate) fn ensure_global_tracing_interest() {
    use tracing::Metadata;
    use tracing::subscriber::Interest;
    use tracing_subscriber::layer::{Layer, SubscriberExt as _};

    struct AlwaysEnable;
    impl<S: tracing::Subscriber> Layer<S> for AlwaysEnable {
        fn register_callsite(&self, _metadata: &'static Metadata<'static>) -> Interest {
            Interest::always()
        }
    }

    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        let _ = tracing::subscriber::set_global_default(
            tracing_subscriber::registry().with(AlwaysEnable),
        );
        tracing::callsite::rebuild_interest_cache();
    });
}
