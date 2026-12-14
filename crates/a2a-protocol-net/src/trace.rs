// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Conditional tracing helpers, as in the client and server crates: with the
//! `tracing` feature they delegate to [`tracing`]; without it they expand to
//! nothing.

/// Emits a DEBUG-level event when the `tracing` feature is enabled. Only the
/// root store (`tls-rustls`) has one to say.
#[cfg(any(
    feature = "tls-rustls",
    feature = "tls-rustls-ring",
    feature = "tls-rustls-custom"
))]
macro_rules! trace_debug {
    ($($arg:tt)*) => {
        #[cfg(feature = "tracing")]
        #[allow(clippy::used_underscore_binding)]
        { ::tracing::debug!($($arg)*); }
    };
}

/// Emits a WARN-level event when the `tracing` feature is enabled.
macro_rules! trace_warn {
    ($($arg:tt)*) => {
        #[cfg(feature = "tracing")]
        #[allow(clippy::used_underscore_binding)]
        { ::tracing::warn!($($arg)*); }
    };
}

#[cfg(any(
    feature = "tls-rustls",
    feature = "tls-rustls-ring",
    feature = "tls-rustls-custom"
))]
#[allow(unused_imports)]
pub(crate) use trace_debug;
#[allow(unused_imports)]
pub(crate) use trace_warn;
