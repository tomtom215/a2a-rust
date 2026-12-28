// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Consolidated tracing, log-redaction, warning, OTel span, and OTLP export
//! integration tests for `a2a-protocol-server`.
//!
//! Installs a single no-op global subscriber returning `Interest::always()`
//! before any thread-local `with_default` / `set_default` capture runs, so
//! concurrent threads never poison `tracing`'s callsite interest cache.

#![cfg(feature = "tracing")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

mod auth_secret_redaction;
#[cfg(all(feature = "tls-rustls", feature = "otel"))]
mod card_span_over_tls;
#[cfg(feature = "otel")]
mod continuation_span;
#[cfg(feature = "encryption")]
mod encrypted_seal_warnings;
mod executor_failure_logged;
mod hot_reload_warn_once;
#[cfg(feature = "auth-jwt")]
mod jwt_misconfiguration_logged;
#[cfg(feature = "otel")]
mod protocol_version_spans;
mod push_log_redaction;
mod push_plaintext_credentials;
#[cfg(feature = "otel")]
mod steering_span;
#[cfg(feature = "otel")]
mod store_spans;
mod subscribe_store_failure_warns_once;
#[cfg(feature = "otlp")]
mod telemetry_export;
#[cfg(feature = "otel")]
mod trace_ws_batch_spans;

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
