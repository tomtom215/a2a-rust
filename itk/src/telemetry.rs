// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The SDK's telemetry for this process, from the standard `OTEL_*`
//! environment, set up as in `examples/hello-agent`.
//!
//! The same start-up as `examples/harness/src/telemetry.rs`, which the
//! examples and `tck/sut` share, kept as a copy here on purpose (R-027): this
//! crate is its own workspace, built in isolation by the upstream ITK, and a
//! dependency on the harness would bring the client crate's default features
//! (TLS, WebSocket, webhooks) into this agent, which builds the client with
//! `default-features = false`. A change to the start-up belongs in both.

/// With an OTLP endpoint configured for a signal
/// (`OTEL_EXPORTER_OTLP_ENDPOINT`, or that signal's own
/// `OTEL_EXPORTER_OTLP_<SIGNAL>_ENDPOINT`), the signal goes there; without one
/// no exporter and no export thread are built; the
/// subscriber still prints warnings and errors, and one line saying where
/// each signal goes. Keep what this returns for the life of the process: dropping it
/// flushes.
pub fn init() -> a2a_protocol_server::otel::Telemetry {
    let telemetry = a2a_protocol_server::otel::Telemetry::builder()
        .with_default_service_name(env!("CARGO_BIN_NAME"))
        .with_export_where_configured()
        .build()
        // A configuration it cannot use stops the process before it serves,
        // with the variable and the reason, rather than a panic's backtrace.
        .unwrap_or_else(|e| {
            eprintln!(
                "error: the OTEL_* environment names a configuration Telemetry cannot use: {e}"
            );
            std::process::exit(2)
        });
    telemetry.install_subscriber();
    telemetry
}
