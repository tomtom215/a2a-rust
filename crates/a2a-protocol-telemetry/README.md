<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# `a2a-protocol-telemetry`

OpenTelemetry OTLP traces, metrics, and logs exporter for the A2A Rust SDK,
built on `hyper` and `rustls` (`a2a-protocol-net`) with no dependency on
`a2a-protocol-server`.

## Quick start

```rust,no_run
use a2a_protocol_telemetry::Telemetry;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let telemetry = Telemetry::builder()
        .with_default_service_name("my-a2a-service")
        .with_export_where_configured()
        .build()?;
    telemetry.install_subscriber();
    // Dropping `telemetry` (or calling `telemetry.shutdown()`) flushes exporters.
    Ok(())
}
```

## Features

| Feature | Description |
|---|---|
| `prometheus` | Enables `OTEL_METRICS_EXPORTER=prometheus` and `PrometheusScrape`. |
| `otlp-json` | Enables `OtlpProtocol::HttpJson` (`OTEL_EXPORTER_OTLP_PROTOCOL=http/json`). |
