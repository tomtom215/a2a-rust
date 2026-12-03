// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The SDK's telemetry for an example's process, from the standard `OTEL_*`
//! environment, set up as in `examples/hello-agent`. Shared by the examples
//! that start it this way; until 2026-12-03 each carried its own identical
//! copy (R-027). `tck/sut` and `itk` keep theirs: they are built and packaged
//! on their own, without this crate.

/// Starts telemetry for the binary named `service_name`, the default
/// `service.name` (pass `env!("CARGO_BIN_NAME")` from the binary, so that it
/// names the binary and not this crate).
///
/// With an OTLP endpoint configured for a signal
/// (`OTEL_EXPORTER_OTLP_ENDPOINT`, or that signal's own
/// `OTEL_EXPORTER_OTLP_<SIGNAL>_ENDPOINT`), the signal goes there; without one
/// no exporter and no export thread are built; the
/// subscriber still prints warnings and errors, and one line saying where
/// each signal goes. Keep what this returns for the life of the process: dropping it
/// flushes.
pub fn init(service_name: &str) -> a2a_protocol_server::otel::Telemetry {
    let telemetry = a2a_protocol_server::otel::Telemetry::builder()
        .with_default_service_name(service_name)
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
