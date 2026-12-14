// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! One global `tracing` subscriber for this crate's tests, installed once and
//! never removed: the client crate's `test_tracing.rs`, whose comment records
//! why (`tracing` caches each callsite's interest process-wide, so a test that
//! installs only a scoped subscriber can find its event disabled by a
//! computation another thread made without it; seen in CI runs 39245951120
//! and 39320253336). A global subscriber that enables everything takes part
//! in every computation from the moment it is installed.

#![cfg(feature = "tracing")]

use std::cell::Cell;
use std::sync::OnceLock;

use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

thread_local! {
    /// WARN events seen on this thread while armed; `None` when not.
    static WARNINGS: Cell<Option<usize>> = const { Cell::new(None) };
    /// DEBUG events, likewise.
    static DEBUGS: Cell<Option<usize>> = const { Cell::new(None) };
}

struct CountThisThread;

impl<S: tracing::Subscriber> Layer<S> for CountThisThread {
    fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
        let counter = match *event.metadata().level() {
            tracing::Level::WARN => &WARNINGS,
            tracing::Level::DEBUG => &DEBUGS,
            _ => return,
        };
        counter.with(|c| c.set(c.get().map(|n| n + 1)));
    }
}

/// Installs the global subscriber, once, then rebuilds the interest cache.
///
/// The rebuild closes the window after `Dispatch::new` registers the
/// subscriber and before `set_global_default` marks it initialized, in which
/// a callsite registering on another thread takes its interest from that
/// thread's default alone (tracing-core 0.1.36, `Rebuilder::JustOne`).
pub fn install() {
    static INSTALLED: OnceLock<Result<(), String>> = OnceLock::new();
    INSTALLED
        .get_or_init(|| {
            tracing::subscriber::set_global_default(
                tracing_subscriber::registry().with(CountThisThread),
            )
            .map_err(|e| e.to_string())
        })
        .as_ref()
        .expect("the test subscriber is the global one");
    tracing::callsite::rebuild_interest_cache();
}

/// The WARN events this thread emits while `f` runs, counted by the global
/// subscriber.
pub fn warnings_in(f: impl FnOnce()) -> usize {
    install();
    WARNINGS.with(|c| c.set(Some(0)));
    f();
    WARNINGS.with(|c| c.replace(None)).expect("armed above")
}

/// The DEBUG events this thread emits while `f` runs; its one caller is
/// `roots`'s, so it exists where that module does.
#[cfg(any(
    feature = "tls-rustls",
    feature = "tls-rustls-ring",
    feature = "tls-rustls-custom"
))]
pub fn debugs_in(f: impl FnOnce()) -> usize {
    install();
    DEBUGS.with(|c| c.set(Some(0)));
    f();
    DEBUGS.with(|c| c.replace(None)).expect("armed above")
}
