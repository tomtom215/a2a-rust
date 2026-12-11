// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Server-side facade over [`a2a_protocol_telemetry`].
//!
//! All OTLP exporter and subscriber machinery lives in the standalone
//! `a2a-protocol-telemetry` crate (so clients and CLIs can export telemetry
//! without depending on `a2a-protocol-server`). This module re-exports those
//! types and adds [`Telemetry::otel_metrics`], which builds an
//! [`OtelMetrics`](super::OtelMetrics) backed by the guard's meter provider.

use std::ops::Deref;

#[cfg(feature = "otel-prometheus")]
pub use a2a_protocol_telemetry::PrometheusScrape;
pub use a2a_protocol_telemetry::{
    ConsoleFormat, LANGFUSE_SELF_HOSTED, Langfuse, OtlpCompression, OtlpProtocol, TelemetryError,
};

/// Server-side wrapper around [`a2a_protocol_telemetry::Telemetry`] that adds
/// [`otel_metrics`](Self::otel_metrics).
///
/// Dereferences to [`a2a_protocol_telemetry::Telemetry`] for all lifecycle,
/// subscriber, provider, and diagnostic methods.
#[derive(Debug)]
#[must_use = "dropping `Telemetry` shuts every exporter down; keep it until the process exits"]
pub struct Telemetry(a2a_protocol_telemetry::Telemetry);

impl Deref for Telemetry {
    type Target = a2a_protocol_telemetry::Telemetry;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<a2a_protocol_telemetry::Telemetry> for Telemetry {
    fn from(inner: a2a_protocol_telemetry::Telemetry) -> Self {
        Self(inner)
    }
}

impl Telemetry {
    /// Configuration with every default; see [`TelemetryBuilder`].
    #[must_use]
    pub fn builder() -> TelemetryBuilder {
        TelemetryBuilder(a2a_protocol_telemetry::Telemetry::builder())
    }

    /// Every signal over OTLP, configured by the environment alone.
    ///
    /// # Errors
    ///
    /// As [`TelemetryBuilder::build`].
    pub fn init() -> Result<Self, TelemetryError> {
        a2a_protocol_telemetry::Telemetry::init().map(Self)
    }

    /// Like [`init`](Self::init), exporting only signals with a configured endpoint.
    ///
    /// # Errors
    ///
    /// As [`TelemetryBuilder::build`].
    pub fn init_where_configured() -> Result<Self, TelemetryError> {
        a2a_protocol_telemetry::Telemetry::init_where_configured().map(Self)
    }

    /// An [`OtelMetrics`](super::OtelMetrics) recording through this
    /// telemetry's meter provider, for `RequestHandlerBuilder::with_metrics`.
    /// With metrics off it records into a no-op meter.
    #[must_use]
    pub fn otel_metrics(&self) -> super::OtelMetrics {
        let meter = self.0.meter("a2a.server");
        super::OtelMetrics::from_meter(&meter)
    }

    /// Consumes this wrapper and returns the underlying
    /// [`a2a_protocol_telemetry::Telemetry`] guard.
    pub fn into_inner(self) -> a2a_protocol_telemetry::Telemetry {
        self.0
    }

    /// Flushes and shuts down every provider, then the export runtime.
    ///
    /// # Errors
    ///
    /// As [`a2a_protocol_telemetry::Telemetry::shutdown`].
    pub fn shutdown(self) -> Result<(), TelemetryError> {
        self.0.shutdown()
    }
}

/// Configures and builds a [`Telemetry`]; see [`Telemetry::builder`].
#[derive(Debug)]
pub struct TelemetryBuilder(a2a_protocol_telemetry::TelemetryBuilder);

impl TelemetryBuilder {
    /// Sets the default `service.name` when the environment names none.
    #[must_use]
    pub fn with_default_service_name(self, name: impl Into<String>) -> Self {
        Self(self.0.with_default_service_name(name))
    }

    /// Controls trace export when `OTEL_TRACES_EXPORTER` is unset.
    #[must_use]
    pub fn with_traces(self, on: bool) -> Self {
        Self(self.0.with_traces(on))
    }

    /// Controls metric export when `OTEL_METRICS_EXPORTER` is unset.
    #[must_use]
    pub fn with_metrics(self, on: bool) -> Self {
        Self(self.0.with_metrics(on))
    }

    /// Controls log export when `OTEL_LOGS_EXPORTER` is unset.
    #[must_use]
    pub fn with_logs(self, on: bool) -> Self {
        Self(self.0.with_logs(on))
    }

    /// Exports only signals whose environment or builder endpoint is configured.
    #[must_use]
    pub fn with_export_where_configured(self) -> Self {
        Self(self.0.with_export_where_configured())
    }

    /// Minimum `tracing` event level forwarded to the OTLP log exporter.
    #[must_use]
    pub fn with_log_level(self, level: tracing::Level) -> Self {
        Self(self.0.with_log_level(level))
    }

    /// Minimum `tracing` span level forwarded to the OTLP trace exporter.
    #[must_use]
    pub fn with_span_level(self, level: tracing::Level) -> Self {
        Self(self.0.with_span_level(level))
    }

    /// Sets the base OTLP collector endpoint URL.
    #[must_use]
    pub fn with_otlp_endpoint(self, base_url: impl Into<String>) -> Self {
        Self(self.0.with_otlp_endpoint(base_url))
    }

    /// Sets the OTLP wire protocol.
    #[must_use]
    pub fn with_otlp_protocol(self, protocol: OtlpProtocol) -> Self {
        Self(self.0.with_otlp_protocol(protocol))
    }

    /// Adds a header sent with OTLP export requests.
    #[must_use]
    pub fn with_otlp_header(self, name: impl Into<String>, value: impl Into<String>) -> Self {
        Self(self.0.with_otlp_header(name, value))
    }

    /// Sets OTLP export payload compression.
    #[must_use]
    pub fn with_compression(self, compression: OtlpCompression) -> Self {
        Self(self.0.with_compression(compression))
    }

    /// Routes OTLP export requests through the given HTTP proxy URL.
    #[must_use]
    pub fn with_proxy(self, url: impl Into<String>) -> Self {
        Self(self.0.with_proxy(url))
    }

    /// Disables proxy routing for OTLP export.
    #[must_use]
    pub fn without_proxy(self) -> Self {
        Self(self.0.without_proxy())
    }

    /// Disables automatic environment/host resource detection.
    #[must_use]
    pub fn without_resource_detection(self) -> Self {
        Self(self.0.without_resource_detection())
    }

    /// Suppresses the startup telemetry summary line.
    #[must_use]
    pub fn without_startup_summary(self) -> Self {
        Self(self.0.without_startup_summary())
    }

    /// Trusts additional PEM-encoded CA certificates for OTLP TLS.
    #[must_use]
    pub fn with_ca_certificate_pem(self, pem: impl AsRef<[u8]>) -> Self {
        Self(self.0.with_ca_certificate_pem(pem))
    }

    /// Configures a PEM-encoded client certificate chain and key for OTLP mTLS.
    #[must_use]
    pub fn with_client_certificate_pem(
        self,
        cert_chain: impl AsRef<[u8]>,
        key: impl AsRef<[u8]>,
    ) -> Self {
        Self(self.0.with_client_certificate_pem(cert_chain, key))
    }

    /// Applies a [`Langfuse`] preset.
    #[must_use]
    pub fn with_langfuse(self, langfuse: Langfuse) -> Self {
        Self(self.0.with_langfuse(langfuse))
    }

    /// Controls whether providers and propagators are installed globally.
    #[must_use]
    pub fn install_globally(self, on: bool) -> Self {
        Self(self.0.install_globally(on))
    }

    /// Disables binding a standalone Prometheus HTTP listener.
    #[cfg(feature = "otel-prometheus")]
    #[must_use]
    pub fn without_prometheus_listener(self) -> Self {
        Self(self.0.without_prometheus_listener())
    }

    /// Disables process and Tokio runtime metrics reporting.
    #[must_use]
    pub fn without_process_metrics(self) -> Self {
        Self(self.0.without_process_metrics())
    }

    /// Selects the Tokio runtime handle reported for runtime metrics.
    #[must_use]
    pub fn with_tokio_runtime(self, handle: tokio::runtime::Handle) -> Self {
        Self(self.0.with_tokio_runtime(handle))
    }

    /// Selects the console log output format used by `install_subscriber`.
    #[must_use]
    pub fn with_console_format(self, format: ConsoleFormat) -> Self {
        Self(self.0.with_console_format(format))
    }

    /// Builds the configured [`Telemetry`] guard.
    ///
    /// # Errors
    ///
    /// As [`a2a_protocol_telemetry::TelemetryBuilder::build`].
    pub fn build(self) -> Result<Telemetry, TelemetryError> {
        self.0.build().map(Telemetry)
    }
}
