// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The ceiling on connections a dispatcher's own accept loop enforces, as
//! [`ServeConfig::max_connections`](crate::serve::ServeConfig) enforces it for
//! the HTTP dispatchers.
//!
//! The gRPC and WebSocket dispatchers had the knob but not the care the
//! HTTP server's took in 0.15: `usize::MAX` panicked (`Semaphore::new` panics
//! above its maximum) and `0` started a server that accepted nothing and said
//! nothing.

/// Why a ceiling of 0 is refused: the message `Server` refuses with too.
#[cfg(any(feature = "grpc", test))]
pub use crate::serve::start::ZERO_CONNECTIONS;

/// The permits a limiter for at most `max` connections holds. `None` is
/// unbounded, which is the most a semaphore can hold, and so is a ceiling
/// larger than that.
pub fn permits(max: Option<usize>) -> usize {
    max.map_or(tokio::sync::Semaphore::MAX_PERMITS, |max| {
        max.min(tokio::sync::Semaphore::MAX_PERMITS)
    })
}

/// The refusal for a ceiling of 0, as the error a `serve` method returns.
#[cfg(any(feature = "grpc", test))]
pub fn refuse_zero(max: Option<usize>) -> std::io::Result<()> {
    if max == Some(0) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            ZERO_CONNECTIONS,
        ));
    }
    Ok(())
}

#[cfg(test)]
#[path = "connection_limit_tests.rs"]
mod tests;
