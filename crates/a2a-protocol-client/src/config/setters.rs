// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The `with_*` setters of [`ClientConfig`], one per field. Kept apart from the
//! struct so the file that documents the fields stays under the 500-line limit.

use std::time::Duration;

use super::{ClientConfig, Timeouts, TlsConfig};

impl ClientConfig {
    /// Applies all timeout values from [`Timeouts`].
    #[must_use]
    pub const fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        self.request_timeout = timeouts.request_timeout;
        self.send_timeout = timeouts.send_timeout;
        self.connection_timeout = timeouts.connection_timeout;
        self.stream_connect_timeout = timeouts.stream_connect_timeout;
        self.stream_first_event_timeout = timeouts.stream_first_event_timeout;
        self.stream_idle_timeout = timeouts.stream_idle_timeout;
        self
    }

    /// Returns this configuration's current timeout settings grouped as [`Timeouts`].
    #[must_use]
    pub const fn timeouts(&self) -> Timeouts {
        Timeouts {
            request_timeout: self.request_timeout,
            send_timeout: self.send_timeout,
            connection_timeout: self.connection_timeout,
            stream_connect_timeout: self.stream_connect_timeout,
            stream_first_event_timeout: self.stream_first_event_timeout,
            stream_idle_timeout: self.stream_idle_timeout,
            connection_timeout_set: false,
        }
    }

    /// Sets the MIME types advertised in `acceptedOutputModes`.
    #[must_use]
    pub fn with_accepted_output_modes(mut self, modes: Vec<String>) -> Self {
        self.accepted_output_modes = modes;
        self
    }

    /// Sets the history length requested; `None` uses the agent's default.
    #[must_use]
    pub const fn with_history_length(mut self, length: Option<u32>) -> Self {
        self.history_length = length;
        self
    }

    /// Sets whether `send_message` returns as soon as the task is submitted.
    #[must_use]
    pub const fn with_return_immediately(mut self, val: bool) -> Self {
        self.return_immediately = val;
        self
    }

    /// Sets [`blocking_over_stream`](Self::blocking_over_stream).
    #[must_use]
    pub const fn with_blocking_over_stream(mut self, val: bool) -> Self {
        self.blocking_over_stream = val;
        self
    }

    /// Sets the per-request timeout for non-streaming calls.
    #[must_use]
    pub const fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Sets [`send_timeout`](Self::send_timeout).
    #[must_use]
    pub const fn with_send_timeout(mut self, timeout: Duration) -> Self {
        self.send_timeout = timeout;
        self
    }

    /// Sets the timeout for establishing a stream (headers, or an error
    /// body). See [`stream_connect_timeout`](Self::stream_connect_timeout).
    #[must_use]
    pub const fn with_stream_connect_timeout(mut self, timeout: Duration) -> Self {
        self.stream_connect_timeout = timeout;
        self
    }

    /// Sets how long an established stream may wait for its first data. See
    /// [`stream_first_event_timeout`](Self::stream_first_event_timeout).
    #[must_use]
    pub const fn with_stream_first_event_timeout(mut self, timeout: Duration) -> Self {
        self.stream_first_event_timeout = timeout;
        self
    }

    /// Sets the TCP connection timeout (DNS + handshake).
    #[must_use]
    pub const fn with_connection_timeout(mut self, timeout: Duration) -> Self {
        self.connection_timeout = timeout;
        self
    }

    /// Sets how long an established stream may receive nothing before it is
    /// failed with a timeout; `None` disables the bound. See
    /// [`stream_idle_timeout`](Self::stream_idle_timeout).
    #[must_use]
    pub const fn with_stream_idle_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.stream_idle_timeout = timeout;
        self
    }

    /// Sets the buffered response body cap. See
    /// [`max_response_size`](Self::max_response_size) for which transports
    /// it reaches.
    #[must_use]
    pub const fn with_max_response_size(mut self, max_bytes: usize) -> Self {
        self.max_response_size = max_bytes;
        self
    }

    /// Sets the largest single stream event accepted. See
    /// [`max_event_size`](Self::max_event_size).
    #[must_use]
    pub const fn with_max_event_size(mut self, max_bytes: usize) -> Self {
        self.max_event_size = max_bytes;
        self
    }

    /// Sets the TLS configuration.
    // Const only without `tls-rustls`: with it `TlsConfig` holds an `Arc`,
    // whose destructor a const fn cannot run.
    #[cfg_attr(not(feature = "tls-rustls"), allow(clippy::missing_const_for_fn))]
    #[must_use]
    pub fn with_tls(mut self, tls: TlsConfig) -> Self {
        self.tls = tls;
        self
    }

    /// Sets [`subscribe_method`](Self::subscribe_method) for REST
    /// `SubscribeToTask` requests (`/tasks/{id}:subscribe`).
    #[must_use]
    pub const fn with_subscribe_method(
        mut self,
        method: crate::transport::SubscribeMethod,
    ) -> Self {
        self.subscribe_method = method;
        self.subscribe_method_explicit = true;
        self
    }

    /// Sets the default tenant; `None` sends none unless a request names one.
    #[must_use]
    pub fn with_tenant(mut self, tenant: Option<String>) -> Self {
        self.tenant = tenant;
        self
    }
}
