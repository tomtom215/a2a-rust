<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Configuring `Telemetry`

This page is the code side of exporting: which Cargo features you need, how
to build `Telemetry` and install its subscriber, what each builder method
does, how flushing and shutdown report a loss, and how a handler's metrics
reach the exporter. The environment side — every `OTEL_*` variable and which
setting wins — is [Environment variables](#environment-variables).

## Turning them on

```toml
a2a-protocol-sdk = { version = "0.17", features = ["otlp"] }   # `tracing` and `otel` are defaults; `otlp` is opt-in
```

* **`tracing`** — on by default in the client, the server and the SDK; with
  `default-features = false` the logging calls and spans compile to nothing.
  With it, your binary still has to install a subscriber; the library emits
  events and spans and does not decide where they go.
* **`otel`** — on by default in the client, the server and the SDK:
  `OtelMetrics`, and each span's OpenTelemetry bridge, so the server's
  `SERVER` span takes the caller's `traceparent` as its parent and each client
  call's `traceparent` names the call's own span (see
  [Spans reference](./spans.md)). The OpenTelemetry API only: recorded to the
  provider your process installs, or to nothing.
* **`otlp`** — opt-in on both `a2a-protocol-sdk` and `a2a-protocol-server`
  (`features = ["otlp"]`): makes `Telemetry` available for OTLP export of
  traces, metrics and logs, configured by the standard `OTEL_*` environment.
* **`otel-prometheus`** — off by default (implies `otlp`): serves the
  metrics at `/metrics` for a Prometheus that scrapes
  (`OTEL_METRICS_EXPORTER=prometheus`; see
  [Prometheus](#scrape-the-agent-no-collector)).
* **`otlp-json`** — off by default (implies `otlp`): OTLP/HTTP with JSON bodies
  ([below](#json-bodies)).

> **Standalone telemetry crate.** Client-only applications and CLIs (such as
> `a2a-cli`) that want `Telemetry`, Langfuse, or Prometheus scraping without
> depending on `a2a-protocol-server` can depend directly on
> `a2a-protocol-telemetry = "0.17"` (with optional `prometheus` and `otlp-json`
> features). `a2a-protocol-server`'s `otlp` feature wraps
> `a2a-protocol-telemetry` and adds `Telemetry::otel_metrics()`.

## Building it and installing the subscriber

`Telemetry` (ADR 0013, option 5) builds one OTLP exporter per signal, on the
transport the environment names, installs the tracer and meter providers and
the W3C `tracecontext` and `baggage` propagators as the process-global ones,
and returns a guard whose drop — or explicit `shutdown` — flushes all three.
`telemetry.layer()` is the `tracing` layer that turns spans into OpenTelemetry
spans and events into OpenTelemetry log records; add it next to whatever other
layers you run, or call `telemetry.install_subscriber()` to install it as the
process's global subscriber (returns `()`, never replacing one already set;
call `telemetry.try_install_subscriber()` to get a `bool` reporting whether it
was installed). The subscriber it installs also prints warnings and
errors to standard error, `INFO` lines from your own crate (named after
`with_default_service_name`), and `telemetry.describe()` once; an application
with a subscriber of its own gets the same diagnostics from
`telemetry.describe()` and `telemetry.notices()`.

A binary that must run as well without a collector as with one builds it with
`with_export_where_configured()`: each signal is then built only when an
endpoint names where it goes — `OTEL_EXPORTER_OTLP_ENDPOINT`, the signal's own
`OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` / `_METRICS_` / `_LOGS_ENDPOINT`, or
`with_otlp_endpoint` in code — and a signal with none has no exporter and no
export thread. Most agent examples and the `a2a` CLI follow this pattern
(`examples/langfuse-agent` does too: with `LANGFUSE_PUBLIC_KEY` set the preset
names the traces endpoint, and without it and without an endpoint nothing is
built):

```rust,no_run
use a2a_protocol_sdk::server::otel::Telemetry;

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let telemetry = Telemetry::builder()
    .with_default_service_name("my-agent")
    .with_export_where_configured()
    .build()?;
telemetry.install_subscriber();
# Ok(())
# }
```

With a subscriber of your own, add the layer instead:

```rust,no_run
use a2a_protocol_sdk::server::otel::Telemetry;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
let telemetry = Telemetry::builder()
    .with_default_service_name("my-agent") // OTEL_SERVICE_NAME wins over it
    .build()?;
tracing_subscriber::registry().with(telemetry.layer()).init();

// Serve, and on the way out:
telemetry.shutdown()?; // or let it drop: both flush
# Ok(())
# }
```

Built plainly, as here, `Telemetry` exports every signal — to `localhost`
(port 4318, or 4317 over gRPC) when no endpoint is named — so an export with
nothing listening where it goes is lost. `shutdown` returns an error naming the
signal and the count, and a warning says so as it happens wherever a layer
that prints warnings is installed, as `install_subscriber` does (the registry
above has none; see [Debugging telemetry](./alerts.md#when-something-is-wrong)).
`Telemetry::init()` is the same as `Telemetry::builder().build()`: the
specification's defaults, `localhost` included, kept so a deployment with a
collector beside it (a sidecar) and no `OTEL_*` variable goes on exporting.
`Telemetry::init_where_configured()` is `builder().with_export_where_configured().build()`,
for a binary that must run as well without a collector as with one.
`Telemetry` is `#[must_use]`: `Telemetry::init()?;` on its own line drops
the guard at once, which shuts every exporter down, and emits a compiler warning.

Each process also reports a `service.instance.id`, a random UUID unless
`OTEL_RESOURCE_ATTRIBUTES` names one: it is what tells replicas of one service
apart (Prometheus turns it into the `instance` label). See
[Resource attributes](#resource-attributes).

To send traces to Langfuse instead of a collector, see
[Langfuse](#langfuse).

## The builder

Every `TelemetryBuilder` method, what it sets and what it defaults to. Where an
`OTEL_*` variable sets the same thing, [Environment variables](#which-setting-wins)
says which one wins.

| Method | What it does | Default |
|---|---|---|
| `with_default_service_name(name)` | The `service.name` when the environment names none | `unknown_service` (the OpenTelemetry SDK's) |
| `with_traces(bool)`, `with_metrics(bool)`, `with_logs(bool)` | Whether the signal is exported when its `OTEL_*_EXPORTER` is unset | On; metrics and logs off with `with_langfuse` |
| `with_export_where_configured()` | Builds a signal only where an endpoint is configured for it | Off: every signal is built |
| `with_log_level(Level)` | The least severe event exported as a log record; spans are not filtered by it | `INFO` |
| `with_span_level(Level)` | The least severe span exported, and event recorded on a span | `INFO` |
| `with_otlp_endpoint(url)` | The collector's base URL for every signal; OTLP/HTTP appends `/v1/traces`, `/v1/metrics`, `/v1/logs` | From the environment, else `localhost` |
| `with_otlp_protocol(OtlpProtocol)` | `Grpc`, `HttpProtobuf`, or `HttpJson` with `otlp-json` | From the environment, else `HttpProtobuf` |
| `with_otlp_header(name, value)` | A header sent with every export, alongside `OTEL_EXPORTER_OTLP_HEADERS` | None |
| `with_compression(OtlpCompression::Gzip)` | gzip every export body | From the environment, else none |
| `with_proxy(url)`, `without_proxy()` | One `http://` proxy for every destination, ignoring `NO_PROXY`; or no proxy at all | The `*_PROXY` variables, as curl reads them |
| `with_ca_certificate_pem(pem)` | CA certificates trusted alongside the default roots | Mozilla roots plus `SSL_CERT_FILE` / `SSL_CERT_DIR` |
| `with_client_certificate_pem(chain, key)` | A client certificate and key for mutual TLS | None |
| `without_resource_detection()` | Leaves `host.*`, `os.type` and `process.*` out of the resource | Detected |
| `without_startup_summary()` | Leaves the startup line out of what `install_subscriber` logs; warnings still print | Logged |
| `with_langfuse(Langfuse)` | Traces to Langfuse ([Langfuse](#what-the-preset-sets)) | Off |
| `install_globally(bool)` | Whether the providers and the W3C propagators become the process-global ones | On |
| `with_console_format(ConsoleFormat)` | `Text`, or `Json`: one JSON object per line with `trace_id`, `span_id`, `trace_flags` ([Logs](./spans.md#json-lines-with-the-trace-context)) | `A2A_LOG_FORMAT`, else `Text` |
| `without_prometheus_listener()` | Under `OTEL_METRICS_EXPORTER=prometheus`, binds nothing; serve `Telemetry::prometheus()`'s text yourself ([Prometheus](#on-the-applications-own-port)) | A listener on `OTEL_EXPORTER_PROMETHEUS_HOST`:`_PORT` |
| `without_process_metrics()` | Reports no `process.*` or `tokio.runtime.*` metrics ([Metrics](./metrics.md#process-and-runtime)) | Reported when metrics are exported |
| `with_tokio_runtime(Handle)` | The runtime whose `tokio.runtime.*` metrics are reported | The runtime `build` runs in, if any |
| `build()` | Builds the exporters; fails on a value it cannot do without (an endpoint with no scheme, an unreadable certificate file); a wrong exporter name, protocol, compression, timeout or port is a line in `notices()` instead | — |

## Without global providers

`install_globally(false)` builds the exporters and changes nothing global: no
global tracer or meter provider, no global propagator. It is for a test, or
for a process that installs providers of its own and wants this one only for
some of its signals. `telemetry.layer()` still records spans and log records
through this telemetry's own providers, and `telemetry.otel_metrics()` gives
an `OtelMetrics` recording through its meter provider, for a handler:

```rust,no_run
use a2a_protocol_sdk::server::RequestHandlerBuilder;
use a2a_protocol_sdk::server::otel::Telemetry;

fn wire(
    builder: RequestHandlerBuilder,
) -> Result<(RequestHandlerBuilder, Telemetry), Box<dyn std::error::Error>> {
    let telemetry = Telemetry::builder()
        .with_default_service_name("my-agent")
        .install_globally(false)
        .build()?;
    // Keep `telemetry` alive as long as the handler: dropping it flushes and
    // shuts its providers down.
    Ok((builder.with_metrics(telemetry.otel_metrics()), telemetry))
}
```

Only the instruments `OtelMetrics` records take that route — the catalogue on
the [landing page](../observability.md#the-catalogue). Everything else records
to the global meter provider as it stands at each measurement:
`rpc.client.call.duration`, the agent card's `http.server.request.duration`,
the webhook's `http.client.request.duration`, the task store's
`db.client.operation.duration` and the tool loop's `gen_ai.*` instruments
(`ToolLoop::with_meter` sends the last to a meter you choose). With
`install_globally(false)` and no global provider of your own, those record to
OpenTelemetry's no-op meter. With metrics off, `otel_metrics()` records into a
no-op meter too.

The providers themselves are `tracer_provider()`, `meter_provider()` and
`logger_provider()`, each `None` when its signal is off.

## How metrics reach the exporter

`Metrics` is a trait with a **default no-op implementation for every method**.
What a handler records to by default is `OtelMetrics` on the global meter
provider; with no provider installed that records nothing and reports no
problem. That is correct — a library should not force a metrics backend — but
it means "no data" and "misconfigured exporter" look identical from the
outside. [Debugging telemetry](./alerts.md#is-the-sdk-recording-at-all)
shows how to tell them apart.

With `otel`, `OtelMetrics` records the catalogue, and with `otlp` `Telemetry`
exports it over OTLP. `otel` is a default feature, and with it a handler given
no `with_metrics` records through `OtelMetrics` instruments on the global
meter provider as it stands at each measurement, built again when the process
installs another: install `Telemetry` before or after building the handler and
nothing else is needed. The client's `rpc.client.call.duration` binds the same
way.

`with_metrics` *replaces* that default, so a handler given a counter of its
own stops exporting `rpc.server.call.duration` and the `a2a.server.*`
instruments. To count something of your own beside the export, use
`.with_additional_metrics(my_metrics)`: each callback goes to the default (or
to whatever `with_metrics` set), then to yours. The trait's callbacks are
listed in the [Metrics reference](./metrics.md#the-metrics-trait).

## Flushing and shutting down

Dropping `Telemetry` flushes and shuts every provider down, best-effort.
`shutdown()` does the same and returns what it can see failed;
`force_flush()` exports everything recorded so far without shutting down.
Either is safe on any thread, inside a Tokio runtime of either flavour or
outside one, and may block while a collector is slow: each of the three
providers is given the OpenTelemetry SDK's 5 s shutdown timeout, one after the
other ([Quick start](./quick-start.md#stopping) has the measured times).

`build`, `shutdown` and `force_flush` return `TelemetryError`:

| Variant | When |
|---|---|
| `Config { variable, value, reason }` | A variable, or a value given in code, this crate cannot do without: an endpoint with no scheme, an unreadable certificate or key file, a client certificate without its key |
| `Exporter { signal, source }` | `opentelemetry-otlp` refused to build an exporter |
| `Tls(String)` | The TLS configuration could not be built |
| `Runtime(io::Error)` | The export thread could not be started |
| `Export(Vec<String>)` | A flush or shutdown failed, or exports were lost since the last report, per signal |

## What it handles for you

Things it gets right that hand-wiring tends not to, each covered by a test (in
`crates/a2a-protocol-server/tests/telemetry_export/` or the unit tests beside
the code), except the one that `deny.toml` enforces:

* **It works from anywhere**: a plain `fn main`, a `current_thread` runtime,
  a test. Export runs on a private runtime of its own, so building the gRPC
  exporter does not need yours, and shutting down from inside a
  `current_thread` runtime neither deadlocks nor loses the final flush.
  (The obvious hand-wiring — `opentelemetry-otlp`'s default blocking HTTP
  client under a simple span processor, inside Tokio — panics with "Cannot
  drop a runtime in a context where blocking is not allowed" and exports
  nothing; that was observed, not predicted.)
* **OTLP/HTTP without reqwest.** Export goes over this crate's own hyper and
  rustls (ring) stack; `deny.toml` keeps reqwest out of the graph.
* **TLS to a gRPC collector verifies against real roots.** For an `https://`
  endpoint `opentelemetry-otlp` 0.33.1 builds an empty `ClientTlsConfig`, which
  in tonic 0.14 enables no roots; `Telemetry` passes the Mozilla roots and
  any extra CA explicitly.
* **The exporter's own stack is never exported.** Spans and events from
  `opentelemetry`, `opentelemetry_sdk`, `opentelemetry_otlp`, `opentelemetry_http`,
  `hyper`, `hyper_util`, `h2`, `tonic`, `tower`, `rustls`,
  `a2a_protocol_telemetry`, and `a2a_protocol_server::otel::telemetry` are
  filtered out of the layer, so an export cannot
  produce telemetry that needs exporting. They still reach your other layers,
  so a `fmt` layer still shows an export error.
* **A lost export is reported, on either transport.** `opentelemetry-otlp`
  retries a failed export (four attempts by default, with backoff), and when
  it gives up the SDK's batch processor logs the failure and drops the batch;
  its `shutdown` returns `Ok` regardless (`opentelemetry_sdk` 0.33.1).
  `Telemetry` counts each export its exporter gave up on, and `shutdown` and
  `force_flush` return `TelemetryError::Export` naming the signal and the
  count. An export refused once and delivered on retry is not counted.
* **Both log records and spans default to `INFO` and above.**
  `with_log_level(Level)` sets the minimum exported log record level, and
  `with_span_level(Level)` sets the minimum exported span (and span event)
  level — so `DEBUG` and `TRACE` events from dependencies inside a span are not
  exported unless you explicitly lower `with_span_level`. See [Logs](./spans.md#logs).

## JSON bodies

JSON bodies (`http/json`) are the `otlp-json` feature, off by default even in
`a2a-protocol-sdk`: `opentelemetry-otlp`'s `http-json` feature also makes JSON
the protocol of every exporter in the process that is built without one, and
Cargo's feature unification would impose that on an application's own
exporters.

## Migrating from `init_otlp_pipeline` (removed)

`init_otlp_pipeline` and `init_otlp_pipeline_with_endpoint` predated
`Telemetry` and were removed after deprecation in 0.16.0. They exported **metrics only**,
over **gRPC only**
(`OTEL_EXPORTER_OTLP_PROTOCOL` has no effect on them), with no TLS of their own
(an `https://` collector is not reachable), must be called from inside a Tokio
runtime — outside one they panic with `there is no reactor running` — and do
none of what `Telemetry` does since: no `service.instance.id` (two replicas
with one service name write one series), no `OTEL_SDK_DISABLED` or
`OTEL_METRICS_EXPORTER`, no percent-decoding of `OTEL_RESOURCE_ATTRIBUTES`, no
proxy, and no count of lost exports. Calling one twice replaces the
first provider and silently orphans it.

The same metrics, with all of that, from `Telemetry`:

```rust,no_run
use a2a_protocol_sdk::server::otel::{OtlpProtocol, Telemetry};

# fn main() -> Result<(), Box<dyn std::error::Error>> {
// Was: let provider = init_otlp_pipeline(Some("my-agent"))?;
let telemetry = Telemetry::builder()
    .with_default_service_name("my-agent") // OTEL_SERVICE_NAME still wins
    .with_traces(false)
    .with_logs(false)
    .with_otlp_protocol(OtlpProtocol::Grpc) // the old transport; drop for HTTP/protobuf
    .build()?;
// Was: init_otlp_pipeline_with_endpoint(name, "http://collector:4317")
//      — add `.with_otlp_endpoint("http://collector:4317")` above.

// Was: provider.shutdown()
telemetry.shutdown()?; // or let it drop at the end of `main`
# Ok(())
# }
```

`telemetry.meter_provider()` is the `SdkMeterProvider` the old functions
returned, and the provider is installed as the global one in the same way
(`install_globally(false)` keeps it local, and `telemetry.otel_metrics()` then
records to it).


## Environment variables

`Telemetry` reads the environment as the OpenTelemetry specification defines
it, and most variables have a builder method that sets the same thing in code.
This page is the one table of both: what each variable does, its per-signal
form, the method that matches it, which of the two wins, and the default.

A value it cannot use is reported, not fatal, as the OpenTelemetry
specification asks. An exporter name it does not have, a protocol, a
compression, a timeout or a Prometheus port it cannot read, and an
`OTEL_PROPAGATORS` name it does not have are
each noted in `Telemetry::notices`, which `install_subscriber` prints at
`WARN`, with what was used instead. Three variables are read by the
OpenTelemetry crates themselves, which fall back on their own and warn before
any subscriber exists, so that warning is not seen: `OTEL_TRACES_SAMPLER` (an
unrecognised or unimplemented sampler becomes `parentbased_always_on`),
`OTEL_TRACES_SAMPLER_ARG` (a ratio sampler without a number samples every
trace) and `OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE` (anything but
`cumulative`, `delta` or `lowmemory` is `cumulative`). Since 0.16.0
`Telemetry` checks those values by the crates' own rules and notes each it
falls back on, as it does `OTEL_METRIC_EXPORT_INTERVAL` when that is not a
number; the sampler only when traces are built, the
temporality only when metrics go over OTLP. `OTEL_METRICS_EXEMPLAR_FILTER`
set to anything but `always_off` is noted as well: the pinned OpenTelemetry SDK
(0.33.1) records no exemplars, whatever it says. What stays an error naming the variable, and `build`
fails, is what it cannot do without: an OTLP/HTTP endpoint with no scheme or
that is not a URL, a certificate or key file that cannot be read or is not PEM,
a client certificate without its key, a header name that is not one, a
Prometheus address that cannot be listened on. An empty value is read as unset,
as the specification asks.

### The matrix

"Per signal" means the variable also exists as
`OTEL_EXPORTER_OTLP_TRACES_…`, `…_METRICS_…` and `…_LOGS_…`, and the
signal's own form wins over the general one.

| Variable | Per signal | Builder method | Which wins | Default | Effect |
|---|---|---|---|---|---|
| `OTEL_SDK_DISABLED` | — | — | — | unset | `true` (in any case) builds no providers and no exporters, the layer records nothing; `install_subscriber` still installs the layer that prints warnings and errors to standard error, because the variable turns off the SDK and not the process's own diagnostics; the W3C propagators are still installed. Non-boolean values (such as `1` or `yes`) do not disable the SDK and emit a notice in `Telemetry::notices` |
| `OTEL_TRACES_EXPORTER`, `OTEL_METRICS_EXPORTER`, `OTEL_LOGS_EXPORTER` | each is one signal's | `with_traces`, `with_metrics`, `with_logs` | **The variable** | `otlp` (metrics and logs off with `with_langfuse`) | A comma list: `otlp`, `console` (print to standard output) and, for metrics with the `otel-prometheus` feature, `prometheus` (serve `/metrics`); `none` anywhere turns the signal off. Any other name (`zipkin`, `jaeger`, …) is dropped with a notice naming it; with none left, the variable counts as unset and the default applies |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | yes | `with_otlp_endpoint` | **The code** | `http://localhost:4318` (HTTP), `http://localhost:4317` (gRPC) | The collector. OTLP/HTTP appends `/v1/traces`, `/v1/metrics` or `/v1/logs` to the general variable and to the code's URL; a per-signal variable is used as given. Over OTLP/HTTP it needs its scheme |
| `OTEL_EXPORTER_OTLP_PROTOCOL` | yes | `with_otlp_protocol` | **The code** | `http/protobuf` | `grpc`, `http/protobuf` or, with the `otlp-json` feature, `http/json` (in any case); anything else, and `http/json` without the feature, is noted and `http/protobuf` used |
| `OTEL_EXPORTER_OTLP_INSECURE` | yes | — | — | `false` | Only for an OTLP/gRPC endpoint written without a scheme: `true` reads it as `http://`, otherwise `https://` |
| `OTEL_EXPORTER_OTLP_HEADERS` | yes | `with_otlp_header` | **The variable**, for a header of the same name; headers with different names are all sent | none | Sent with every export |
| `OTEL_EXPORTER_OTLP_TIMEOUT` | yes | — | — | 10 s | Milliseconds, per export; a value that is not a number is noted and 10 s used |
| `OTEL_EXPORTER_OTLP_COMPRESSION` | yes | `with_compression` | **The code**, but code cannot turn off what the variable turned on | none | `gzip` or `none`; `zstd` (it needs a C library) and anything else is noted and the export is not compressed |
| `OTEL_EXPORTER_OTLP_CERTIFICATE` | yes | `with_ca_certificate_pem` | **Both**: the code's CAs are added to the file's | Mozilla roots + `SSL_CERT_FILE` / `SSL_CERT_DIR` | A PEM file of CA certificates trusted alongside the default roots (Mozilla roots plus any PEM bundles loaded via `SSL_CERT_FILE` / `SSL_CERT_DIR`) |
| `SSL_CERT_FILE`, `SSL_CERT_DIR` | — | — | Additive with `OTEL_EXPORTER_OTLP_CERTIFICATE` and `with_ca_certificate_pem` | unset | PEM files or directories (`:`-separated on Unix, `;`-separated on Windows) loaded once per process alongside Mozilla roots for all outbound TLS including OTLP export |
| `OTEL_EXPORTER_OTLP_CLIENT_CERTIFICATE`, `OTEL_EXPORTER_OTLP_CLIENT_KEY` | yes | `with_client_certificate_pem` | **The variables** | none | PEM files of the client certificate chain and its key, for a collector that requires mutual TLS; one without the other is an error |
| `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY` (either case) | — | `with_proxy`, `without_proxy` | **The code** | direct | Export goes through an `http://` proxy. Unsupported proxy schemes (`https://`, `socks5://`) are **not** listed in `Telemetry::notices`; on OTLP/HTTP they fail closed at connection time rather than bypassing the proxy. See [TLS, proxies and compression](#proxies) |
| `A2A_PROXY_LOOPBACK` | — | — | — | unset (loopback bypasses env proxies) | Set to `1`, `true`, `yes` or `on` to route loopback destinations through `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` (explicit `with_proxy` always proxies loopback) |
| `OTEL_EXPORTER_PROMETHEUS_HOST`, `OTEL_EXPORTER_PROMETHEUS_PORT` | — | — | — | `localhost`, 9464 | Where `prometheus` serves `/metrics`; port `0` lets the operating system choose (`Telemetry::prometheus_addr` returns it); a port that is not a number is noted and 9464 used |
| `OTEL_PROPAGATORS` | — | `with_propagators` (client and server builders) | **The code** | `tracecontext,baggage` | `tracecontext`, `baggage`, `none`, in a list; another name (`b3`, `jaeger`, …) is reported and skipped (`Telemetry::notices`, a warning from the client and the server), not an error. Also decides what the A2A wire carries: without `tracecontext` no `traceparent` is sent or continued, without `baggage` none is read or written ([Trace context](./spans.md#baggage-opt-in-by-key)) |
| `OTEL_SERVICE_NAME` | — | `with_default_service_name` | **The variable** | `unknown_service` | `service.name`; see [Resource attributes](#resource-attributes) |
| `OTEL_RESOURCE_ATTRIBUTES` | — | — | — | — | Resource attributes, `key=value,…`. `service.name` here also wins over `with_default_service_name`. `,` and `=` inside a value are written percent-encoded (`prod%2Cwest` is `prod,west`) and decoded; an entry that is not valid percent-encoding is kept as written and reported at startup |
| `OTEL_TRACES_SAMPLER`, `OTEL_TRACES_SAMPLER_ARG` | — | — | — | `parentbased_always_on` | Read by the OpenTelemetry SDK itself |
| `OTEL_BSP_*`, `OTEL_BLRP_*` | — | — | — | the SDK's | The span and log batch processors' queue size, batch size and delay, read by the OpenTelemetry SDK |
| `OTEL_METRIC_EXPORT_INTERVAL` | — | — | — | 60 s | Milliseconds between metric exports, read by the OpenTelemetry SDK |
| `OTEL_SPAN_*_LIMIT` | — | — | — | the SDK's | Span attribute, event and link limits, read by the OpenTelemetry SDK |
| `OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE` | metrics only | — | — | cumulative | `delta` for a backend that wants it, read by `opentelemetry-otlp`. **Prometheus refuses delta** unless it converts it: without `--enable-feature=otlp-deltatocumulative` its OTLP receiver answers HTTP 500 ("invalid temporality and type combination") and the series never appear, so every shipped panel and rule goes empty. The compose stack enables the conversion; [Prometheus](#delta-temporality) has the details |
| `A2A_LOG_FORMAT` | — | `with_console_format` | **The code** | `text` | `json` prints one JSON object per line with `trace_id`, `span_id`, `trace_flags`; see [Logs](./spans.md#json-lines-with-the-trace-context) |
| `RUST_LOG` | — | — | — | `warn` everywhere, plus `info` for telemetry startup and the application's crate (`with_default_service_name`) | What `install_subscriber` prints to standard error, in `target=level` form, not what is exported; see [Logs](./spans.md#what-is-exported-and-what-is-printed) |
| `NO_COLOR` | — | — | — | unset | Any non-empty value turns off colour in what `install_subscriber` prints; colour is used only on a terminal anyway |
| `LANGFUSE_PUBLIC_KEY`, `LANGFUSE_SECRET_KEY`, `LANGFUSE_BASE_URL` | — | `Langfuse::new` | — | base URL `http://localhost:3000` | Read by `Langfuse::from_env()`; see [Langfuse](#langfuse) |

The variables the OpenTelemetry crates read themselves (the sampler, the
batch processors, the export interval, the limits, and the temporality) are
delegated directly to `opentelemetry_sdk`.

### Which setting wins

As in the OpenTelemetry SDK, a value set in code wins over the variable: that
is `with_otlp_endpoint`, `with_otlp_protocol`, `with_compression` and the
proxy methods. Four settings differ:

* `OTEL_TRACES_EXPORTER`, `OTEL_METRICS_EXPORTER` and `OTEL_LOGS_EXPORTER` win
  over `with_traces`, `with_metrics` and `with_logs`, which in turn win over
  `with_export_where_configured`.
* A header variable that names the same header as `with_otlp_header` wins over
  it (headers with different names are all sent).
* `with_ca_certificate_pem` adds to the CA file `OTEL_EXPORTER_OTLP_CERTIFICATE`
  names rather than replacing it, and both are trusted.
* The client certificate files the environment names win over
  `with_client_certificate_pem`.

The certificate and key are parsed when the exporters are built, so a file
that is not PEM, or (on OTLP/HTTP) a key that is not the certificate's, fails
`build` rather than every export. An unreadable file stops the process at
startup, naming the variable.

### Choosing which signals are built

Three things decide whether a signal gets an exporter, in this order:

1. `OTEL_SDK_DISABLED=true` turns all three off.
2. The signal's `OTEL_*_EXPORTER` variable, when set, decides (`none` is off).
3. Otherwise `with_traces` / `with_metrics` / `with_logs`, when called, decide;
   otherwise, with `with_export_where_configured()`, the signal is built only if
   an endpoint is configured for it — `OTEL_EXPORTER_OTLP_ENDPOINT`, its own
   `OTEL_EXPORTER_OTLP_<SIGNAL>_ENDPOINT`, `with_otlp_endpoint`, or (traces)
   `with_langfuse`; without it, every signal is built. Under `with_langfuse`,
   metrics and logs default to off either way.

`reference/configuration.md` lists these variables beside the rest of the
SDK's configuration ([Configuration Reference](../../reference/configuration.md)).


## Resource attributes

Every export carries a *resource*: the attributes that say which process sent
it. This page lists what `Telemetry` puts there, how to set the two that
matter most — the service's name and the instance's identity — and what they
become in Prometheus.

### What the resource says

| Attribute | Where it comes from |
|---|---|
| `service.name` | `OTEL_SERVICE_NAME`, else `service.name` in `OTEL_RESOURCE_ATTRIBUTES`, else `with_default_service_name`, else the OpenTelemetry SDK's `unknown_service` |
| `service.instance.id` | `OTEL_RESOURCE_ATTRIBUTES` when it names one, else a random UUID per process |
| `telemetry.sdk.*` | The OpenTelemetry SDK |
| `host.name` | `HOSTNAME` or `COMPUTERNAME`, else the kernel's hostname file on Linux |
| `host.arch`, `os.type` | The build target |
| `process.pid`, `process.executable.name` | The running process |
| anything else | `OTEL_RESOURCE_ATTRIBUTES` |

Each detected attribute (`host.*`, `os.type`, `process.*`) is set only if
`OTEL_RESOURCE_ATTRIBUTES` does not name it (on `hello-agent`,
`host.name=from-env` won). This crate forbids `unsafe`, which
`gethostname(2)` needs, so a macOS process that does not export `HOSTNAME`
carries no `host.name` rather than a wrong one. In a container these are the
container's hostname and the container's process ids, and no `k8s.*`
attribute is detected: see the Kubernetes recipe in the
[quick start](./quick-start.md#kubernetes).

These identify the machine and the process to whoever receives the export;
`TelemetryBuilder::without_resource_detection()` leaves them out.
`service.name`, `service.instance.id` and `telemetry.sdk.*` stay.

In `OTEL_RESOURCE_ATTRIBUTES`, `,` and `=` inside a value are written
percent-encoded (`deployment.environment.name=prod%2Cwest` is `prod,west`) and
decoded; an entry that is not valid percent-encoding is kept as written and
reported at startup.

### One identity per replica

`service.instance.id` is what tells replicas of one service apart. Without
one set, each process invents a random UUID, so two replicas never write the
same series — but every restart is a new series too, and an alert of your own
keyed on the instance fires for each one a rollout retires (the shipped ones
are keyed on the job and on instance counts, so they do not). Set it to
something stable per replica:

```bash
OTEL_SERVICE_NAME=my-agent \
OTEL_RESOURCE_ATTRIBUTES=service.instance.id=$(hostname) \
OTEL_EXPORTER_OTLP_ENDPOINT=http://otel-collector:4318 \
my-agent
```

In Kubernetes `$(hostname)` is not a shell: a manifest's `$(NAME)` names
another variable in the same list, so take the pod's name from the downward
API ([the manifest block](./quick-start.md#kubernetes)).

### What they become in Prometheus

Prometheus, whether it receives OTLP itself or scrapes a Collector with
`honor_labels: true`, turns `service.name` into the `job` label and
`service.instance.id` into `instance`. Every series also carries
`otel_scope_name`: `a2a.server` for the server's instruments (the default
meter name, changeable with `OtelMetricsBuilder::meter_name`) and `a2a.client`
for the client's. Alongside them the exporter emits `target_info`, a gauge
whose labels are the rest of the resource; its `service_name` label is
`OTEL_SERVICE_NAME` (or `service.name` in `OTEL_RESOURCE_ATTRIBUTES`) when
set, otherwise the name given to `Telemetry`'s `with_default_service_name` (or
to `init_otlp_pipeline`). The shipped `A2AAgentSilent` alert is built on
`target_info`, because an agent that pushes has no `up` series.

Other resource attributes are not labels on every series by default.
`deploy/observability/prometheus/prometheus.yml` promotes two
(`promote_resource_attributes: [service.version, deployment.environment.name]`)
so dashboards can group by them; [Prometheus](#the-prometheus-configuration)
explains that file.


## TLS, proxies and compression

How the exporter reaches a collector that is not a plain `http://` port on
the same network: over TLS with a public or private CA, with a client
certificate, through an HTTP proxy, and with compressed bodies. Each setting
is also in the [Environment variables](#environment-variables) matrix.

### TLS

`OTEL_EXPORTER_OTLP_ENDPOINT=https://collector.example:4318`. A certificate
from a public CA needs nothing more: the exporter trusts Mozilla's bundled
roots plus any PEM certificates pointed to by `SSL_CERT_FILE` and
`SSL_CERT_DIR` (loaded once per process, matching curl, OpenSSL, and Go). It
does not scan `/etc/ssl/certs` automatically unless `SSL_CERT_FILE` or
`SSL_CERT_DIR` names it.

| You have | Set |
|---|---|
| A container or host CA bundle | `SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt` or `SSL_CERT_DIR` (applies to every outbound TLS client, including OTLP export) |
| A collector-specific private CA | `OTEL_EXPORTER_OTLP_CERTIFICATE=/etc/otel/ca.pem` (a PEM file, trusted in addition to the default roots), or `with_ca_certificate_pem` in code |
| A collector that requires a client certificate | `OTEL_EXPORTER_OTLP_CLIENT_CERTIFICATE` and `OTEL_EXPORTER_OTLP_CLIENT_KEY`, also PEM files, or `with_client_certificate_pem` |
| A self-signed collector certificate | Make it with `-addext basicConstraints=critical,CA:FALSE` (and the collector's host in `subjectAltName`), then name the certificate itself in `OTEL_EXPORTER_OTLP_CERTIFICATE` |
| An endpoint by IP address | The address in the certificate's `subjectAltName` |

A self-signed certificate is refused if it is marked a CA, which
`openssl req -x509` does unless told otherwise; hence the `CA:FALSE` above.

An unreadable certificate or key file stops the process at startup, naming
the variable; a file that is not PEM, or (on OTLP/HTTP) a key that is not the
certificate's, fails `build`. Without the CA, the warning that follows a lost
export says what to set; so it does for a certificate for another host name,
an expired one, a collector that wants a client certificate and got none or
one it does not trust, and an `http://`/`https://` scheme that does not match
the receiver ([Debugging telemetry](./alerts.md#when-something-is-wrong)
shows the warning).

#### An endpoint needs its scheme over OTLP/HTTP

`127.0.0.1:4318` is an error that says to write `http://127.0.0.1:4318` or
`https://…`. OTLP/gRPC reads a bare `host:port` in
`OTEL_EXPORTER_OTLP_ENDPOINT` as `https://`, or as `http://` when
`OTEL_EXPORTER_OTLP_INSECURE=true`; in code, give `with_otlp_endpoint` a full
URL.

### Proxies

`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` and `NO_PROXY` are read in upper or
lower case, and the upper-case one wins when both are set (curl reads
`http_proxy` in lower case only and prefers lower case, so a process that sets
both differently behaves differently here and in curl). The startup line says
`via proxy` and names the proxy, without its login.

* **How it is sent.** A collector at an `https://` address is reached through
  an `HTTP CONNECT` tunnel with TLS inside it, so its certificate is still
  checked against your CAs. A plain `http://` collector over OTLP/HTTP is sent
  as a forward-proxy request, with `Proxy-Authorization` from the login in the
  proxy's URL; over OTLP/gRPC it is tunnelled too.
* **A login** goes in the proxy's URL (`http://user:password@proxy:3128`); the
  startup line and the warnings show the proxy without it. When the proxy
  refuses, the warning says it was the proxy.
* **Only `http://` proxies are supported.** On OTLP/HTTP, an unsupported proxy
  scheme (`https://` or `socks5://`) **fails closed** at connection time with
  an error refusing to bypass the proxy rather than silently exporting direct.
  (On OTLP/gRPC, tunnel interception matches `http://` proxy URLs only, so
  unsupported schemes are not tunnelled.)
* **In code**, `with_proxy(url)` names one proxy for every destination and,
  being explicit, does not consult `NO_PROXY`; `without_proxy()` ignores the
  environment.

#### `NO_PROXY` and an in-cluster collector

A proxy cannot reach a collector inside the cluster, so exempt it with
`NO_PROXY`. It is a comma list of hosts, domain suffixes, CIDR ranges and `*`.
With `HTTP_PROXY` pointing at nothing, a collector at
`otel-collector.observability.svc.cluster.local` was:

| `NO_PROXY` | Result |
|---|---|
| `.svc` | Sent through the proxy, and lost: `.svc` does not match `x.ns.svc.cluster.local` |
| `.cluster.local` | Direct |
| `.svc.cluster.local` | Direct |
| `.svc,.cluster.local,10.0.0.0/8` | Direct |

A CIDR entry matches a collector addressed by IP and never one addressed by
name, even a name that resolves into the range. An IPv6 address may be
written bare or in brackets (`::1`, `[::1]`, `fd00::/8`). The entries are read
as Go's `net/http` reads them, so `*.example.com` exempts the subdomains of
`example.com` as `.example.com` does. An entry with a port (`host:8080`) is
not supported: it is ignored with one warning and exempts nothing.

**Loopback is never sent to a proxy** (`localhost`, `127.0.0.0/8`, `::1`, and
the IPv4-mapped `::ffff:127.0.0.1`), whatever `NO_PROXY` says, matching Go's
`net/http` convention so local credentials are not accidentally forwarded to a
corporate proxy. To send loopback through the proxy anyway,
set `A2A_PROXY_LOOPBACK` to `1`, `true`, `yes`, or `on`. A proxy named in code
(`with_proxy(url)`) is explicit and still carries loopback.

A pod that sets `HTTP_PROXY` for its other traffic sends its export through
the proxy too unless `NO_PROXY` exempts the collector; check that when
upgrading from a release before 0.16.0, which read none of these variables
([upgrade guide](../../reference/upgrading.md)).

### Compression

`OTEL_EXPORTER_OTLP_COMPRESSION=gzip` (and the per-signal forms) sends bodies
as `Content-Encoding: gzip` over OTLP/HTTP and `grpc-encoding: gzip` over
OTLP/gRPC, and the startup line says `gzip`. On `hello-agent` the first traces
export went from 6,031 to 1,607 bytes and the first metrics export from 2,484
to 1,080 (body bytes on the wire, one run each; sizes vary a little with the
process). `with_compression(OtlpCompression::Gzip)` asks for it in code; code
cannot turn off what the variable turned on. `zstd` is not supported (it needs
a C library): setting `OTEL_EXPORTER_OTLP_COMPRESSION=zstd` records a notice in
`Telemetry::notices` and sends exports uncompressed.

### Verification coverage

TLS and proxy behavior for OTLP/HTTP and OTLP/gRPC covers private CAs, mutual
TLS (`client_ca_file`), expired or mismatched certificates, forward HTTP
proxies, `CONNECT` tunnels for TLS and gRPC, proxy authentication, and
`NO_PROXY` exemptions. Hint matching for TLS and proxy transport errors is
covered by `crates/a2a-protocol-telemetry/src/hints/tests.rs`.

Not covered by end-to-end tests: IPv6 on the wire (IPv6 `NO_PROXY` matching is
unit-tested) and endpoints backed by a public CA.


## Prometheus

There are four ways to get an agent's metrics into Prometheus, and the shipped
dashboards and rules work with all four, because each ends with the same
metric and label names. This page compares them, explains the Prometheus
configuration files in `deploy/observability/prometheus/`, and gives the name
translation that connects an OpenTelemetry instrument to its series.

| Path | Signals | Use it when | Configuration |
|---|---|---|---|
| Agent → Collector → Prometheus's OTLP receiver | all three (traces to Tempo, logs to Loki) | You want traces and logs too; the compose stack does this | `docker-compose.yml`, `otel-collector/config-compose.yaml`, `prometheus/prometheus-compose.yml` |
| Agent → Prometheus's OTLP receiver | metrics | You run Prometheus and nothing else | `prometheus/prometheus.yml` |
| Agent → Collector ← Prometheus scrapes `:8889` | all three (traces and logs to the Collector's `debug` exporter until you add backends) | You already scrape a Collector | `otel-collector/config.yaml`, `prometheus/prometheus-collector.yml` |
| Prometheus scrapes the agent's `/metrics` | metrics | No collector at all, Prometheus scrapes pods | `otel-prometheus` feature, `OTEL_METRICS_EXPORTER=prometheus` |

### Push to Prometheus directly

Prometheus 3 receives OTLP itself when started with
`--web.enable-otlp-receiver`. Point the agent's metrics at it and turn the
other two signals off, since Prometheus takes metrics only:

```bash
OTEL_SERVICE_NAME=my-agent \
OTEL_RESOURCE_ATTRIBUTES=service.instance.id=$(hostname) \
OTEL_EXPORTER_OTLP_ENDPOINT=http://prometheus:9090/api/v1/otlp \
OTEL_EXPORTER_OTLP_PROTOCOL=http/protobuf \
OTEL_TRACES_EXPORTER=none OTEL_LOGS_EXPORTER=none \
my-agent
```

OTLP/HTTP appends `/v1/metrics` to the base endpoint, which is the path
Prometheus's receiver serves under `/api/v1/otlp`. `service.name` becomes the
`job` label and `service.instance.id` the `instance` label.

### Through the Collector into Prometheus

The compose stack's Collector (`otel-collector/config-compose.yaml`) receives
all three signals on 4317 and 4318 and forwards metrics with its
`otlphttp/prometheus` exporter to `http://prometheus:9090/api/v1/otlp`, traces
to Tempo and logs to Loki. Because metrics still arrive at Prometheus over
OTLP, `job` and `instance` come out exactly as when an agent pushes to
Prometheus itself, and nothing downstream changes. The agent sets only:

```bash
OTEL_SERVICE_NAME=my-agent \
OTEL_RESOURCE_ATTRIBUTES=service.instance.id=$(hostname) \
OTEL_EXPORTER_OTLP_ENDPOINT=http://otel-collector:4318 \
my-agent
```

Both Collector configurations put `memory_limiter` first in every pipeline (a
burst is refused and the agent retries, rather than the Collector being killed
for memory; its limits are 80% and 20% of the container's memory limit) and
answer health checks on 13133 (`GET /` is 200 once the pipelines run). The
compose file gives the Collector a 1 GiB limit, so the limiter refuses above
819 MiB; its exporters keep their queues on disk
(`file_storage`), so a restart sends what was queued.

#### The Collector watches itself

Both configurations serve the Collector's own metrics on 8888
(`service.telemetry.metrics`), and Prometheus scrapes them as job `otelcol`:
received, refused and failed items per receiver, sent and failed items and
the queue's size and capacity per exporter. `rules/stack-alerts.yml` alerts on
a Collector that cannot be scraped, an exporter that gives up on items, a
receiver that refuses, and a queue over 80% full ([Alerts and
runbooks](./alerts.md#otelcollectordown)). The compose stack currently pins
`otelcol-contrib 0.166.0`; since `0.163.2` it has named these counters without
`_total` (`otelcol_receiver_refused_spans`,
`otelcol_exporter_send_failed_log_records`), and the rules accept both spellings.
The compose Prometheus also scrapes Alertmanager, Tempo and Loki.

### Scrape a Collector

`otel-collector/config.yaml` is the Collector on its own: OTLP in on 4317 and
4318, and a `prometheus` exporter serving the metrics on 8889 with
`translation_strategy: UnderscoreEscapingWithSuffixes` and
`resource_to_telemetry_conversion` off. `prometheus/prometheus-collector.yml`
scrapes it:

```yaml
scrape_configs:
  - job_name: otel-collector
    honor_labels: true
    static_configs:
      - targets: ["otel-collector:8889"]
```

`honor_labels: true` is what keeps the agents apart. The exporter labels each
series with the agent's own `job` (`service.name`) and `instance`
(`service.instance.id`); without `honor_labels` Prometheus replaces them with
the Collector's, and every agent's series reads `job="otel-collector"` with the
agent moved to `exported_job` (checked against a live Prometheus). Traces and
logs go to the Collector's `debug` exporter in this file: add exporters for
your trace and log backends.

### Scrape the agent, no collector

With the `otel-prometheus` feature on `a2a-protocol-sdk` or
`a2a-protocol-server` (which implies `otlp`; for standalone use without the
server crate, depend on
`a2a-protocol-telemetry = { version = "0.17", features = ["prometheus"] }`),
`OTEL_METRICS_EXPORTER=prometheus` serves
the metrics at `/metrics` in the Prometheus text format, for a Prometheus that
scrapes this process with no collector between them. It listens on
`OTEL_EXPORTER_PROMETHEUS_HOST` (`localhost`) and `_PORT` (9464), the
specification's defaults, and is the `otlp,prometheus` list's other half if
you want both. Port `0` lets the operating system choose;
`Telemetry::prometheus_addr()` returns the address it bound.

The names are the ones [below](#what-the-names-become), because it is the same
translation: on `hello-agent` one `SendMessage` made
`a2a_server_requests_total{method="SendMessage",otel_scope_name="a2a.server"} 1`
and `rpc_server_call_duration_seconds_count{…} 1`. The listener is bound when
`Telemetry` is built, so a port in use fails there and names the variable. It
answers `GET` and `HEAD` on `/metrics`, `405` with `Allow: GET, HEAD` to any
other method there, and `404` elsewhere.

It is plain HTTP and unauthenticated: with `OTEL_EXPORTER_PROMETHEUS_HOST=0.0.0.0`
(a scraper on another machine needs that or an address) anyone who can reach
the port can read every metric, so it belongs behind the network policy that
already protects your other metrics ports. Without the feature the value is
noted (`Telemetry::notices`, printed at `WARN`) and dropped, and a signal with
no other exporter named gets its default. The feature is off by
default, in the SDK as well, and `deploy-agent` is built without it.

The listener serves at most 16 connections at once (a further one waits in the
listen backlog), one request per connection (`Connection: close`), and closes
any connection after 30 seconds however far it got, with 10 seconds for the
request's headers.

#### On the application's own port

To serve `/metrics` behind the application's own authentication and
connection limits, bind nothing and serve the same text yourself: build with
`Telemetry::builder().without_prometheus_listener()` (then
`OTEL_EXPORTER_PROMETHEUS_HOST` and `_PORT` are not read), take
`telemetry.prometheus()`, and answer `GET /metrics` in your own router, behind
your own authentication, with `200`, a `Content-Type` of
`PrometheusScrape::CONTENT_TYPE` and the body `scrape.render()?`.

`Telemetry::prometheus()` is `None` unless the `prometheus` exporter is
chosen, and `prometheus_addr()` is `None` without the listener. The default
host stays `localhost`, the specification's (ADR 0038 §3).

A scraped agent has an `up` series; one that pushes has none, which is why
the shipped `A2AAgentSilent` alert watches `target_info` instead.

### The Prometheus configuration

`prometheus/prometheus.yml` is Prometheus for agents that push OTLP to it,
directly or through a Collector. `prometheus/prometheus-compose.yml`, which
the compose stack runs, is the same file plus an `alerting` block (its
Alertmanager) and scrape jobs for the stack's own components;
`scripts/check_stack.py` fails if their shared blocks differ:

```yaml
otlp:
  promote_resource_attributes:
    - service.version
    - deployment.environment.name
  translation_strategy: UnderscoreEscapingWithSuffixes

storage:
  tsdb:
    out_of_order_time_window: 30m
    retention:
      time: 7d
      size: 5GB

rule_files:
  - rules/*.yml
```

* **`promote_resource_attributes`.** `service.name` and `service.instance.id`
  become `job` and `instance` without promotion; these two more are promoted
  to labels on every series so dashboards can group by them. Every other
  resource attribute stays on `target_info` only.
* **`translation_strategy: UnderscoreEscapingWithSuffixes`.** Dots become
  underscores and the unit and type suffixes are added
  (`rpc.server.call.duration` → `rpc_server_call_duration_seconds`), the same
  names the Collector's Prometheus exporter and the agent's own `/metrics`
  produce, so the rules and dashboards work on every path.
* **`out_of_order_time_window: 30m`.** OTLP pushes arrive out of order under
  retries; this accepts samples up to 30 minutes late rather than dropping
  them.
* **`retention`.** Seven days or 5 GB of blocks, whichever comes first; the
  size bound keeps a burst of new series from filling the disk.
  Until 0.16.0 the compose stack set only `--storage.tsdb.retention.time=7d`,
  a flag Prometheus 3.15 marks deprecated in favour of this block.
* **`rule_files`** loads the recording and alerting rules
  ([Dashboards, alerts and recording rules](./dashboards.md)).
  `prometheus-collector.yml` loads the same rules.

### The Prometheus feature flags

The compose stack starts Prometheus with
`--enable-feature=exemplar-storage,otlp-deltatocumulative,created-timestamp-zero-ingestion`
and `--web.enable-remote-write-receiver`. Pass the same to your own
Prometheus for the same behaviour:

* **`otlp-deltatocumulative`** converts delta sums and histograms to the
  cumulative series every rule and panel reads ([below](#delta-temporality)).
* **`created-timestamp-zero-ingestion`** writes a zero at each OTLP point's
  start time. A process that exports once (a CLI run, a batch job) then has
  two samples, `0` at its start and its count at exit, so `rate()` sees it
  (without this flag, one-shot runs produce single-sample series and rate panels
  stay empty). Each run is still a new set of series; see
  [Dashboards](./dashboards.md#a2a-client).
* **`exemplar-storage`** keeps exemplars: the trace id of one measurement
  behind a point. Tempo's span metrics carry them (remote-written, hence
  `--web.enable-remote-write-receiver`), and Grafana links each to its trace.
  The SDK's own metrics carry none: OpenTelemetry Rust 0.33 records no
  exemplars.

### Delta temporality

`OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE=delta` makes the exporter
send each export's change instead of the running total. Prometheus stores
cumulative series only: measured on Prometheus 3.15.1, a delta sum sent to
its OTLP receiver without `otlp-deltatocumulative` is refused with HTTP 500
and the log line `invalid temporality and type combination`, so the series
never appear and every shipped panel and rule is empty. With the
flag three delta points of 2 were stored as 2, 4, 6, and five CLI runs with
the variable set showed as five series. For the scrape path
(`otel-collector/config.yaml`), the Collector's `deltatocumulative` processor
does the same before its Prometheus exporter. Either converter keeps state
per series, so all of a series' points must reach the same one: one
Prometheus, or one Collector, per set of agents.

### What the names become

The dots are correct: OpenTelemetry names metrics this way
(`http.server.request.duration`), and the exporter translates `.` to `_`.
Counters gain `_total`; a histogram or gauge whose unit is `s` gains
`_seconds`; a brace-annotated unit (`{token}`, `{request}`) adds nothing; and
attribute dots become underscores (`rpc.system.name` → `rpc_system_name`). A
histogram is the usual `_bucket`, `_sum` and `_count` series under that name.

| Instrument | Prometheus name |
|---|---|
| `rpc.server.call.duration` | `rpc_server_call_duration_seconds` |
| `rpc.client.call.duration` | `rpc_client_call_duration_seconds` |
| `a2a.server.requests` | `a2a_server_requests_total` |
| `a2a.server.request.duration` | `a2a_server_request_duration_seconds` |
| `a2a.server.queue_depth` | `a2a_server_queue_depth` |
| `db.client.operation.duration` | `db_client_operation_duration_seconds` |
| `gen_ai.client.inference.usage.input_tokens` | `gen_ai_client_inference_usage_input_tokens_total` |
| `gen_ai.client.inference.operation.input_tokens` | `gen_ai_client_inference_operation_input_tokens` (no unit suffix) |

The [Metrics reference](./metrics.md#prometheus-names) has the name of every
instrument, and which were read from a live Prometheus and which follow from
the rule.


## Langfuse

[Langfuse](https://langfuse.com) ingests OpenTelemetry traces and has SDKs
for Python and JavaScript; for every other language it points at its OTLP
endpoint. An agent built on this SDK needs nothing Langfuse-specific to use
that endpoint — its spans already carry the conventions Langfuse maps — only
configuration, which `Langfuse::from_env()` reads from the three variables
Langfuse's own SDKs read and `Telemetry::builder().with_langfuse(..)` applies.
A Rust agent is configured exactly like the Python agents next to it. This
page runs a Langfuse, points an agent at it, says exactly what the preset
sets and what you see, and what has not been verified.

The preset defaults to a Langfuse you run yourself, at
`http://localhost:3000` (the constant `LANGFUSE_SELF_HOSTED`). That is
deliberate: Langfuse's own SDKs default to its cloud service, and an agent
configured from this page sends nothing off the machine unless
`LANGFUSE_BASE_URL` names somewhere else.

### Run Langfuse

Langfuse is open source and its repository ships a `docker-compose.yml`. From
a clone of `langfuse/langfuse`, these variables make it create an
organisation, a project with known keys and a user on first start;
`TELEMETRY_ENABLED=false` turns off Langfuse's own usage reporting:

```bash
cat > langfuse.env <<'ENV'
TELEMETRY_ENABLED=false
LANGFUSE_INIT_ORG_ID=local
LANGFUSE_INIT_PROJECT_ID=local
LANGFUSE_INIT_PROJECT_PUBLIC_KEY=pk-lf-local
LANGFUSE_INIT_PROJECT_SECRET_KEY=sk-lf-local
LANGFUSE_INIT_USER_EMAIL=you@example.com
LANGFUSE_INIT_USER_PASSWORD=change-me-please
ENV
docker compose --env-file langfuse.env up -d
```

The UI is then at `http://localhost:3000`. Before running it anywhere but a
laptop, follow Langfuse's self-hosting documentation
(<https://langfuse.com/self-hosting>): the compose file's own comments mark
the secrets to change. Langfuse's port 3000 is also the port the
[observability stack's](./quick-start.md#walkthrough-the-local-stack) Grafana publishes, so
run one or the other on a machine, or remap one.

### Point an agent at it

```toml
a2a-protocol-sdk   = { version = "0.17", features = ["otlp"] }   # `otlp` is opt-in (for standalone use without the server crate, use `a2a-protocol-telemetry = "0.17"`)
tokio              = { version = "1", features = ["full"] }
tracing-subscriber = "0.3"
```

```bash
export LANGFUSE_PUBLIC_KEY=pk-lf-local     # the project's keys
export LANGFUSE_SECRET_KEY=sk-lf-local
export LANGFUSE_BASE_URL=http://localhost:3000   # the default; set it for any other instance
```

```rust,no_run
use a2a_protocol_sdk::server::otel::{Langfuse, Telemetry};
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
let telemetry = Telemetry::builder()
    .with_default_service_name("my-agent")
    .with_langfuse(Langfuse::from_env()?)
    .build()?;
tracing_subscriber::registry().with(telemetry.layer()).init();

// ... build the handler, serve ...

telemetry.shutdown()?;
# Ok(())
# }
```

`Langfuse::from_env()` fails with `TelemetryError::Config` naming
`LANGFUSE_PUBLIC_KEY` or `LANGFUSE_SECRET_KEY` when one is missing; the error
never contains a key's value, and the preset's `Debug` output redacts the
secret. To take the keys from somewhere other than the environment — a secret
store, a configuration file — build the preset with `Langfuse::new`:

```rust,no_run
use a2a_protocol_sdk::server::otel::{LANGFUSE_SELF_HOSTED, Langfuse, Telemetry};

# fn main() -> Result<(), Box<dyn std::error::Error>> {
# let (public_key, secret_key) = ("pk-lf-local", "sk-lf-local");
// The base URL, then the project's public and secret keys.
let langfuse = Langfuse::new(LANGFUSE_SELF_HOSTED, public_key, secret_key);
let telemetry = Telemetry::builder()
    .with_default_service_name("my-agent")
    .with_langfuse(langfuse)
    .build()?;
telemetry.install_subscriber();
# Ok(())
# }
```

#### The runnable example

`examples/langfuse-agent` is a runnable version: an orchestrator agent that
delegates to a worker agent, both traced into one Langfuse trace, with no
tracing code in either. From a checkout of this repository, with the Langfuse
above running:

```bash
LANGFUSE_PUBLIC_KEY=pk-lf-local LANGFUSE_SECRET_KEY=sk-lf-local \
cargo run -p langfuse-agent -- "summarise the quarterly report"
```

Without `LANGFUSE_PUBLIC_KEY` it exports to whatever `OTEL_EXPORTER_OTLP_*`
names, and exports nothing, without an error, when none is set: it builds
`Telemetry` with `with_export_where_configured()`, and the preset counts as
the traces endpoint. [The example's page](../../examples/langfuse-agent.md) walks
through it.

### What the preset sets

Every item below was read from Langfuse rather than assumed: the endpoint and
transports from its OpenTelemetry integration page, the rest from the
`langfuse/langfuse` source at `1a21a42` (2026-10-06).

| Setting | Value |
|---|---|
| Traces endpoint | `{LANGFUSE_BASE_URL}/api/public/otel/v1/traces` (a trailing `/` on the base URL is ignored) |
| Transport | OTLP/HTTP with protobuf bodies — Langfuse's documentation says "gRPC is not supported yet" |
| Headers | `Authorization: Basic base64(public:secret)` and `x-langfuse-ingestion-version: 4`, the header Langfuse's documentation says keeps directly ingested spans from being delayed |
| Metrics and logs | Off by default |

* **Metrics and logs are off** because Langfuse accepts OTLP metrics and
  discards them (`web/src/pages/api/public/otel/v1/metrics/index.ts` is a
  handler that does nothing), and has no OTLP logs route. To keep them, set
  `OTEL_METRICS_EXPORTER=otlp` / `OTEL_LOGS_EXPORTER=otlp` and point
  `OTEL_EXPORTER_OTLP_ENDPOINT` at a collector: traces still go to Langfuse,
  the other two to the collector.
* **The preset's endpoint is set in code**, so for traces it wins over
  `OTEL_EXPORTER_OTLP_ENDPOINT`. Its two headers are added to those in
  `OTEL_EXPORTER_OTLP_HEADERS`; a header of the same name in the variable (say
  `Authorization`) replaces the preset's, so leave those out.
* To send traces somewhere else, do not apply the preset.

### What you see

Measured against a self-hosted Langfuse 4.53.0 (`docker compose up` from the
`langfuse/langfuse` repository), with the SDK's own spans and nothing added:

| Span | Langfuse shows | Because |
|---|---|---|
| `invoke_agent {name}` (the executor) | an **AGENT** observation | `gen_ai.operation.name = invoke_agent` (`ObservationTypeMapper.ts`, priority 3) |
| `lf.a2a.v1.A2AService/SendMessage`, server and client | a SPAN | no GenAI operation; the A2A attributes land under `metadata.attributes` |
| every span of a context | one **session**, the A2A `contextId` | `gen_ai.conversation.id` (`extractSessionId`) |
| `gen_ai.input.messages`, `gen_ai.output.messages` | the observation's input and output | the same JSON-string shape as Langfuse's own OpenTelemetry GenAI fixture |

The last row needs `with_span_content_capture(true)` on the handler builder —
it copies what users and agents say into Langfuse, so it is off by default.
The spans and their attributes are listed in the
[Spans reference](./spans.md#the-executors-run).

A delegation chain is one trace. Measured: a caller's root span, the call to
an orchestrator agent, the orchestrator's server span and `invoke_agent`, its
call to a worker agent, the worker's server span and `invoke_agent` — seven
observations, each the child of the one before, in a single trace, with no
propagation code in either agent: the client sends its own span as the
`traceparent` (see [Distributed tracing across agents](./spans.md#distributed-tracing-across-agents)).

### Langfuse Cloud

The same preset works with Langfuse's hosted service: set `LANGFUSE_BASE_URL`
to the region's address (`https://cloud.langfuse.com`,
`https://us.cloud.langfuse.com`) and use that project's keys, or pass the same
URL to `Langfuse::new`. Nothing else changes. As noted below, this SDK has not
been run against it.

### When you already run a collector

Leave the preset off, point `OTEL_EXPORTER_OTLP_ENDPOINT` at the collector,
and let the collector forward traces to Langfuse with its `otlphttp`
exporter and the same two headers. Metrics and logs then go wherever the
collector sends them.

### What was not verified

* **Langfuse Cloud.** Only the self-hosted 4.53.0 above; the preset's cloud
  URL and region names come from Langfuse's documentation.
* **A chain that crosses languages.** `traceparent` is W3C Trace Context, so
  a Python or JavaScript agent traced into the same Langfuse project should
  join the same trace; that has not been run. Note that Langfuse's Python SDK
  v4 exports only spans it recognises as LLM-related by default
  (`should_export_span`), which filters what *that* process sends, not what a
  Rust agent sends.
* **Langfuse's UI.** The table above is what Langfuse's public API returned
  (`/api/public/v2/observations`), not screenshots of its interface.
