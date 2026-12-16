<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# a2a-protocol-telemetry

Standalone OpenTelemetry OTLP traces, metrics, and logs exporter for the A2A Rust SDK, built on `hyper` and `rustls` with zero dependency on `a2a-protocol-server`.

Part of [a2a-rust](https://github.com/tomtom215/a2a-rust) — an independent Rust SDK for the Agent2Agent (A2A) protocol.
[crates.io](https://crates.io/crates/a2a-protocol-telemetry) · [API Docs](https://docs.rs/a2a-protocol-telemetry) · [Guide](https://a2a-rust.com/deployment/observability.html)

## Installation

```toml
[dependencies]
a2a-protocol-telemetry = "0.17"
```

*Preparing for first crates.io publication in `0.17`; from `main`, use `{ git = "https://github.com/tomtom215/a2a-rust" }`.*

## Quick Start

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

## Public API

| Item | Purpose |
|---|---|
| `Telemetry` / `TelemetryBuilder` | Reads standard `OTEL_*` variables, builds per-signal exporters, installs global tracer/meter/logger providers, and flushes on drop or `shutdown()` |
| `OtlpProtocol` / `OtlpCompression` | Selects OTLP/gRPC, OTLP/HTTP protobuf, or OTLP/HTTP JSON (`otlp-json`) with optional gzip compression |
| `ConsoleFormat` | Formats `OTEL_*_EXPORTER=console` diagnostic output |
| `Langfuse` / `LANGFUSE_SELF_HOSTED` | Configures Langfuse trace export from `LANGFUSE_*` environment variables |
| `PrometheusScrape` | Serves `/metrics` for Prometheus scraping (`prometheus` feature) |
| `TelemetryError` | Typed configuration and export initialization errors |

## Features

| Feature | Default | Purpose |
|---|---|---|
| `crypto-aws-lc-rs` | Yes | `rustls` + `aws-lc-rs` HTTPS exporter transport (post-quantum TLS 1.3 preferred) |
| `crypto-ring` | No | Opt-in `rustls` + `ring` fallback exporter transport |
| `prometheus` | No | Enables `OTEL_METRICS_EXPORTER=prometheus` and `PrometheusScrape` |
| `otlp-json` | No | Enables `OtlpProtocol::HttpJson` (`OTEL_EXPORTER_OTLP_PROTOCOL=http/json`) |

## License

Apache-2.0 — see [LICENSE](https://github.com/tomtom215/a2a-rust/blob/main/LICENSE).
