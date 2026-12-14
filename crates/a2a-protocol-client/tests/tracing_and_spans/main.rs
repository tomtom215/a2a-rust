// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Consolidated tracing, log-redaction, warning, and OTel span capture tests
//! for `a2a-protocol-client`.
//!
//! Installs a single no-op global subscriber that always returns
//! `Interest::always()` so concurrent threads running under `with_default` /
//! `set_default` never poison `tracing`'s global callsite interest cache.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

#[cfg(feature = "tracing")]
mod card_fetch_log_redaction;
#[cfg(feature = "otel")]
mod card_fetch_span;
mod declared_credentials;
#[cfg(feature = "otel")]
mod delegation_spans;
#[cfg(feature = "tracing")]
mod legacy_card_warning;
mod received_validation;
mod webhook_https_tests;
#[cfg(all(feature = "webhook", feature = "otel"))]
mod webhook_receiver_spans;
#[cfg(all(feature = "websocket", feature = "otel"))]
mod ws_trace_propagation_spans;

#[cfg(feature = "tracing")]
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
