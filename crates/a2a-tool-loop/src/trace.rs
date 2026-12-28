#![allow(unused_macros)]
// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Conditional tracing macros compiled out when the `tracing` feature is off.

macro_rules! trace_info {
    ($($arg:tt)*) => {
        #[cfg(feature = "tracing")]
        #[allow(clippy::used_underscore_binding)]
        { ::tracing::info!($($arg)*); }
    };
}

macro_rules! trace_debug {
    ($($arg:tt)*) => {
        #[cfg(feature = "tracing")]
        #[allow(clippy::used_underscore_binding)]
        { ::tracing::debug!($($arg)*); }
    };
}

macro_rules! trace_warn {
    ($($arg:tt)*) => {
        #[cfg(feature = "tracing")]
        #[allow(clippy::used_underscore_binding)]
        { ::tracing::warn!($($arg)*); }
    };
}

macro_rules! trace_error {
    ($($arg:tt)*) => {
        #[cfg(feature = "tracing")]
        #[allow(clippy::used_underscore_binding)]
        { ::tracing::error!($($arg)*); }
    };
}

#[allow(unused_imports)]
pub(crate) use trace_debug;
#[allow(unused_imports)]
pub(crate) use trace_error;
#[allow(unused_imports)]
pub(crate) use trace_info;
#[allow(unused_imports)]
pub(crate) use trace_warn;
