<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Quick start by environment

This page gets an agent's telemetry to where you can read it, for each place
an agent runs. With the opt-in `otlp` feature enabled
(`a2a-protocol-sdk = { version = "0.17", features = ["otlp"] }`, or
`a2a-protocol-telemetry = "0.17"` standalone), the code is the same everywhere
— the startup block in
the [chapter's quick start](../observability.md#quick-start-pick-your-deployment)
(used by `deploy-agent` and the harness-backed examples):
`Telemetry::builder().with_export_where_configured().build()`, then
`install_subscriber()`, then serve with `shutdown_signal()`. Only the
environment changes.

## Your machine, no collector

Set nothing: nothing is exported, and the line on standard error says so. To
see the telemetry anyway:

```bash
OTEL_TRACES_EXPORTER=console OTEL_METRICS_EXPORTER=console OTEL_LOGS_EXPORTER=console cargo run --manifest-path examples/deploy-agent/Cargo.toml
```

prints it on standard output. [Debugging telemetry](./alerts.md#seeing-it-with-no-collector)
shows what those lines look like.

## The whole stack on your machine

```bash
docker compose -f deploy/observability/docker-compose.yml up -d
```

starts a Collector, Prometheus, Tempo, Loki and Grafana with this repository's
dashboards; then set `OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4318` and
open Grafana on `http://localhost:3001`
([`deploy/observability`](https://github.com/tomtom215/a2a-rust/tree/main/deploy/observability)).
[Walkthrough: the local stack](#walkthrough-the-local-stack) takes it step by step, to a
dashboard, a trace and its logs.

## A collector on your machine

`OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4318`. 4318 is OTLP/HTTP, the
default protocol. The Collector's gRPC receiver is 4317 and also needs
`OTEL_EXPORTER_OTLP_PROTOCOL=grpc`; the wrong pairing is reported with a hint.

## Docker

`localhost` inside a container is the container. Name the collector by its
service name on a shared network (`http://otel-collector:4318` on the compose
stack's network, `a2a-observability_default`) or by an address the container
can reach. A collector on the Docker host is `http://host.docker.internal:4318`
on Docker Desktop; on Linux, run the container with
`--add-host=host.docker.internal:host-gateway` for the same name.

## Kubernetes

Name the collector's Service, and give each pod its own `service.instance.id`,
which is what tells replicas apart (Prometheus's `instance` label). Without it
each process invents a random one, and every restart is a new series.

```yaml
env:
  - name: POD_NAME
    valueFrom: {fieldRef: {fieldPath: metadata.name}}
  - name: POD_NAMESPACE
    valueFrom: {fieldRef: {fieldPath: metadata.namespace}}
  - name: OTEL_EXPORTER_OTLP_ENDPOINT
    value: "http://otel-collector.observability.svc.cluster.local:4318"
  - name: OTEL_RESOURCE_ATTRIBUTES
    value: "service.instance.id=$(POD_NAME),k8s.pod.name=$(POD_NAME),k8s.namespace.name=$(POD_NAMESPACE)"
```

Kubernetes replaces `$(POD_NAME)`, and only with a variable defined earlier in
the list. The SDK detects no `k8s.*` attribute itself: `host.name` is the
container's hostname (a pod's name, unless the manifest sets another) and
`process.pid` is 1 when the binary is the entry point (see
[Resource attributes](./telemetry.md#resource-attributes)). Stop the pod with `shutdown_signal()`,
as [below](#stopping). `examples/deploy-agent/deployment.yaml` carries this
block, commented out.

## HTTPS

`OTEL_EXPORTER_OTLP_ENDPOINT=https://collector.example:4318`. A certificate
from a public CA needs nothing more: the exporter trusts Mozilla's bundled
roots plus any PEM certificates pointed to by `SSL_CERT_FILE` or `SSL_CERT_DIR`
(it does not scan `/etc/ssl/certs` automatically unless one of those variables
names it). For an OTLP-specific private CA, mount its PEM file and name it:
`OTEL_EXPORTER_OTLP_CERTIFICATE=/etc/otel/ca.pem` (trusted in addition to the
default roots). A collector that requires a client certificate takes
`OTEL_EXPORTER_OTLP_CLIENT_CERTIFICATE` and `OTEL_EXPORTER_OTLP_CLIENT_KEY`,
also PEM files. [TLS, proxies and compression](./telemetry.md#tls) has the
rest: the errors each mistake produces, self-signed certificates, and an
endpoint by IP address.

## Behind a proxy

`HTTPS_PROXY`, `HTTP_PROXY` or `ALL_PROXY` (an `http://` proxy, in upper or
lower case) send the export through it, and the startup line says `via proxy`.
Exempt a collector inside the cluster with `NO_PROXY`, because a proxy cannot
reach it — `.cluster.local` or `.svc.cluster.local`, not `.svc`.
[TLS, proxies and compression](./telemetry.md#proxies) has the matching
rules, which entries exempt an in-cluster collector, and proxy logins.

## Prometheus scraping the pod, no collector

Build with the `otel-prometheus` feature (off by default, and `deploy-agent` is
built without it), set `OTEL_METRICS_EXPORTER=prometheus`, and set
`OTEL_EXPORTER_PROMETHEUS_HOST=0.0.0.0` so a scraper in another pod can
connect: the default is `localhost`, port 9464. It is plain HTTP with no
authentication. Without the feature the value is noted at `WARN` and dropped
(the process starts, with metrics going where they go by default), so read the
startup output. [Prometheus](./telemetry.md#prometheus) compares this with the other ways
in.

## Stopping

`shutdown_signal()` resolves on SIGTERM, which is what Kubernetes and Docker
send, and on Ctrl-C. A server that waits on `tokio::signal::ctrl_c()` alone is
ended by SIGTERM without a flush: measured on `hello-agent`, the collector then
received no spans and no metrics. The flush that follows costs what the
collector costs: on `hello-agent` the process exited 0.1 s after SIGTERM to a
collector that answers, 1.8 s to a port that refuses, and 15.0 s to one that
accepts the connection and never answers (each of the three providers waits up
to 5 s); `OTEL_EXPORTER_OTLP_TIMEOUT=2000` made the last 4.1 s (one run each,
debug build). Count that in a pod's `terminationGracePeriodSeconds`.

## It does not work

Read the line printed at startup, then the warning that follows a lost export;
each says what it knows. See [Debugging telemetry](./alerts.md#debugging-telemetry) and
[Troubleshooting](../troubleshooting.md#telemetry-is-configured-and-nothing-reaches-the-collector).

## Verification against live backends

The compose stack is validated against live Collector, Prometheus, Tempo, Loki,
and Grafana containers using `deploy/observability/scripts/check_dashboards.py`
to confirm that metrics, traces, and trace-correlated logs populate every
applicable dashboard panel.

The compose stack currently pins Collector 0.166.0, Prometheus 3.16.0,
Alertmanager 0.35.1, Tempo 3.1.1, Loki 3.7.11 and Grafana 13.3.2 (upgraded for
CVE-2026-107561 and CVE-2026-88960). CI (`ci.yml`) checks the
Prometheus rules and the Alertmanager configuration with `promtool 3.16.0` and
`amtool 0.35.1` and verifies that every image is pinned by digest; it starts no
container, and the live script above has not been re-run against these newer
patch pins.

Not run: Kubernetes (the manifest was parsed as YAML and its `$(NAME)`
references checked, nothing more; a cluster could not be started where this
was tested), IPv6 on the wire (the host had no IPv6 in its kernel; the
endpoint and `NO_PROXY` handling of IPv6 addresses is unit-tested), and an
endpoint with a public CA. A gRPC-only receiver was imitated by a socket that
closes the connection, and a real one may answer differently, though the hint
depends only on the port and on the failure carrying no HTTP status.

The TLS and proxy cases were run against a real collector and a real proxy;
[TLS, proxies and compression](./telemetry.md#verification-coverage) lists them.


## Walkthrough: the local stack

From nothing to a dashboard with data, a trace in Tempo and the log lines
written inside it, on one machine. It uses the Compose file in
`deploy/observability/`, this repository's TCK agent (`tck/sut`, which serves
JSON-RPC, HTTP+JSON, gRPC and WebSocket from one process with push
notifications enabled), the `a2a` CLI, and the traffic script the dashboards
were checked with. You need Docker with Compose and a checkout of this
repository.

### 1. Start the stack

```bash
docker compose -f deploy/observability/docker-compose.yml up -d
```

This starts six services on the network `a2a-observability_default`, after a
one-shot `volume-init` that gives the Collector's and Tempo's volumes to the
user they run as. Every port is published on `127.0.0.1` only, and every
image is pinned by digest as well as tag:

| Service | Image | Published port | Role |
|---|---|---|---|
| `otel-collector` | `otel/opentelemetry-collector-contrib:0.166.0` | 4317 (gRPC), 4318 (HTTP) | Receives OTLP; metrics to Prometheus, traces to Tempo, logs to Loki; 1 GiB memory limit; queues on disk; its own metrics on 8888 |
| `prometheus` | `prom/prometheus:v3.16.0` | 9090 | OTLP and remote-write receivers on, the rules loaded, 7 days' or 5 GB retention, delta conversion, start-time zeros and exemplars |
| `alertmanager` | `prom/alertmanager:v0.35.1` | 9093 | Receives the alerts; notifies nobody until you add a receiver ([Alerts](./alerts.md#where-alerts-go)) |
| `tempo` | `grafana/tempo:3.1.1` | 3200 | Traces, kept 24 hours; span metrics and the service graph to Prometheus. While it has nothing to compact, its backend worker logs `error calling scheduler … no jobs found` at error level every few seconds; that is idle, not a fault |
| `loki` | `grafana/loki:3.7.11` | 3100 | Logs, kept 7 days |
| `grafana` | `grafana/grafana:13.3.2` | 3001 (host), 3000 (container) | Dashboards in folder "A2A"; Tempo and Loki under Explore; alerts under Alerting |

Grafana has no login: the anonymous user is an admin, so keep it off any
network you do not control (see [On a shared host](#on-a-shared-host)).
Everything is kept in local volumes, Grafana's own state included; the
provisioned dashboards cannot be saved over from the UI ("Save as" makes a
copy).

### 2. Run an agent pointed at it

Build the agent and the CLI, then start the agent with the standard
variables. `SUT_HOST` is its HTTP address (gRPC listens one port below), and
`SUT_WS_HOST` turns on its WebSocket listener:

```bash
cargo build -p a2a-tck-sut -p a2a-cli

OTEL_SERVICE_NAME=tck-sut \
OTEL_RESOURCE_ATTRIBUTES=service.instance.id=local-1 \
OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4318 \
SUT_HOST=127.0.0.1:9999 SUT_WS_HOST=127.0.0.1:9997 \
target/debug/a2a-tck-sut
```

Its first line on standard error is the startup line: for each of traces,
metrics and logs, `otlp http/protobuf` and the endpoint, `http://localhost:4318`
with `/v1/traces`, `/v1/metrics` or `/v1/logs` appended. If it says `nothing
is exported`, the endpoint variable did not reach the process.
Any agent built on this SDK that builds `Telemetry` the
same way works here: an agent in a container on the stack's network uses
`http://otel-collector:4318` instead.

### 3. Drive traffic

`scripts/drive.sh` runs the `a2a` CLI against every binding in a loop — sends,
streams, a `GetTask` for a task that does not exist (a deliberate failure),
and `ListTasks` — and, with `WEBHOOK_OK` and `WEBHOOK_BAD` set, JSON-RPC
messages carrying an inline push config to a receiver that answers and to one
that does not, so push deliveries are both delivered and failed.
`scripts/webhook_sink.py` is the receiver that answers:

```bash
python3 deploy/observability/scripts/webhook_sink.py 8099 &

WEBHOOK_OK=http://127.0.0.1:8099/hook WEBHOOK_BAD=http://127.0.0.1:9/hook \
deploy/observability/scripts/drive.sh target/debug/a2a-rust-cli \
  http://127.0.0.1:9999 127.0.0.1:9998 ws://127.0.0.1:9997 900
```

The arguments are the CLI, the HTTP URL (JSON-RPC and HTTP+JSON), the gRPC
address, the WebSocket URL and how many seconds to run. Fifteen minutes fills
the dashboards' five-minute rates comfortably. The TCK agent allows private
webhook URLs, which the push deliveries to `127.0.0.1` need.

The CLI builds `Telemetry` too, so exporting `OTEL_EXPORTER_OTLP_ENDPOINT` in
the shell that runs `drive.sh` feeds the **A2A client** dashboard from its
calls. Each CLI run is a short-lived process that exports once, at exit, and
each run without a `service.instance.id` is a new instance, a series of its
own. The compose Prometheus writes a zero at each series' start time, so these
runs do show on the rate panels; on a Prometheus without that flag they show
only on *Calls in the range by processes that started in it* ([A2A
client](./dashboards.md#a2a-client)).

### 4. Read a dashboard

Open `http://localhost:3001`, then **Dashboards → A2A → A2A server**. Within a
few minutes the *Calls* row shows calls per second on all four bindings, and
*Caller errors* a steady rate on every binding: the deliberate task-not-found,
`-32001` over JSON-RPC, `404` over HTTP+JSON, `NOT_FOUND` over gRPC. It is the
caller's mistake, answered correctly, so *Failed calls* stays empty: until
0.16.0 the JSON-RPC half of it counted as a failure there, and paged
([what counts as a failure](./alerts.md#what-counts-as-a-failure)).
*Server span duration* has points with diamonds on them: exemplars, each one
span; click one to open its trace. *Push deliveries, by
outcome* shows `delivered` and failed outcomes side by side. *Persistence
errors* stays empty, because no store fails, and *HTTP connections* stays empty
for this agent, which serves HTTP with its own loop rather than the SDK's
`Server::serve_with_shutdown`. [Dashboards, alerts and recording rules](./dashboards.md) describes
every panel.

To see the recording rules behind the panels, open Prometheus on
`http://localhost:9090` and query `a2a:rpc_server_calls:rate5m`; **Alerts**
lists the twenty alerts, and Alertmanager on `http://localhost:9093` (or
Grafana's **Alerting**) shows any that fire. Before 0.16.0
`A2AServerErrorRatioHigh` fired on this traffic: 11% of calls were the
deliberate task-not-found. It no longer does.

### 5. Find a trace

In Grafana, **Explore → Tempo**, search by service name `tck-sut`. Each call is
a trace whose root is the `SERVER` span `lf.a2a.v1.A2AService/{Method}`, with
`invoke_agent` and the work the call spawned beneath it; a call made by the
exported CLI has the CLI's `CLIENT` span above it, in the same trace.
[Spans reference](./spans.md) lists what each span carries.

### 6. Follow a trace to its logs

On a span in Tempo, **Links → Logs for this trace** opens Loki filtered by the
span's trace id, five minutes either side: the log lines the SDK wrote inside
that call (filtering on Loki's structured metadata, where the trace id is
stored). The same menu has the
span's rate, error rate and p95 from Tempo's span metrics, and the **Service
Graph** tab draws the calls between agents. From
the other side, **Explore → Loki**, select the agent's lines by its
`service_name` label; a line with a `trace_id` links back to its trace in
Tempo. [Logs](./spans.md#logs-in-loki-linked-to-traces) explains the
provisioning that makes both links.

### 7. Stop

Stop the agent with Ctrl-C (`shutdown_signal()` flushes before it exits), then:

```bash
docker compose -f deploy/observability/docker-compose.yml down
```

Add `-v` to delete the volumes and the data in them.

### On a shared host

```bash
GRAFANA_ADMIN_PASSWORD=... docker compose \
  -f deploy/observability/docker-compose.yml \
  -f deploy/observability/docker-compose.prod.yml up -d
```

adds a Grafana login (no anonymous user, no sign-up; Compose refuses to start
without the password), publishes only Grafana and the Collector's OTLP ports,
on every interface, so Prometheus, Alertmanager, Tempo and Loki are reachable
on the Compose network only. The Collector's 1 GiB memory limit, from which
its `memory_limiter` takes its limits, is in the base file. TLS on the OTLP receivers and on Grafana, authentication on
the receivers for agents outside your network, and backups are still yours to
add. Both Collector configurations answer health checks on 13133 (`GET /` is
200 once the pipelines run), for a liveness or readiness probe.

With this override, Prometheus, Tempo, and Loki are unreachable from the host
network, Grafana requires `admin` authentication, and dashboards query backend
services through Grafana's internal data-source proxy. For Kubernetes
deployments, see [The stack on Kubernetes](#the-stack-on-kubernetes).


## The stack on Kubernetes

The compose stack (`deploy/observability/docker-compose.yml`) is for a laptop
or a test box. On Kubernetes most clusters already run Prometheus through the
Prometheus Operator and Grafana with its dashboard sidecar (the
kube-prometheus-stack Helm chart has both), and an OpenTelemetry Collector
from its own chart or operator. So this repository does not ship a chart of
its own; it ships the a2a-rust parts in the form those tools load:

| File | What it is |
|---|---|
| `deploy/kubernetes/observability/prometheusrule.yaml` | A `PrometheusRule` (`monitoring.coreos.com/v1`) with every recording rule and alert of `deploy/observability/prometheus/rules/` |
| `deploy/kubernetes/observability/grafana-dashboards.yaml` | One ConfigMap per dashboard, labelled `grafana_dashboard: "1"` and annotated `grafana_folder: A2A` |
| `deploy/kubernetes/observability/kustomization.yaml` | Both, for `kubectl apply -k` |

The first two are generated from the compose stack's files by
`deploy/observability/scripts/check_stack.py --write-kubernetes`, and CI fails
when they differ from their sources, so they cannot drift. Edit the rules or
dashboards under `deploy/observability/`, then regenerate.

```bash
kubectl apply -k deploy/kubernetes/observability -n monitoring
```

Not run here: these manifests were generated and checked against their
sources, not applied to a cluster (Kubernetes does not run on the machine
they were built on).

### What your cluster needs to match

* **Rule selection.** The Prometheus Operator loads a `PrometheusRule` only
  if its labels match the Prometheus object's `ruleSelector`.
  kube-prometheus-stack selects `release: <release name>` by default: add
  that label (a kustomize `labels` entry, or `kubectl label`), or set
  `prometheus.prometheusSpec.ruleSelectorNilUsesHelmValues: false`.
* **Dashboards.** The Grafana sidecar loads ConfigMaps labelled
  `grafana_dashboard` (kube-prometheus-stack's default label) from the
  namespaces it watches; the folder comes from the `grafana_folder`
  annotation when `sidecar.dashboards.folderAnnotation: grafana_folder` is
  set. The dashboards query the data source uid `a2a-prometheus`: provision
  your Prometheus data source with that uid (kube-prometheus-stack:
  `grafana.sidecar.datasources.uid`, or an extra data source).
* **The names.** The rules read the names Prometheus's OTLP receiver gives
  (`translation_strategy: UnderscoreEscapingWithSuffixes`), with `job` and
  `instance` from `service.name` and `service.instance.id`. On the Operator:
  `enableOTLPReceiver: true` and `otlp.translationStrategy` on the Prometheus
  object, or a Collector whose Prometheus exporter uses the same strategy
  ([Prometheus](./telemetry.md#what-the-names-become)).
* **Feature flags.** `enableFeatures: [otlp-deltatocumulative,
  created-timestamp-zero-ingestion, exemplar-storage]` gives what the compose
  stack has: agents exporting delta temporality still show, a process that
  exported once has a rate, and exemplars are kept
  ([Prometheus](./telemetry.md#the-prometheus-feature-flags)).
* **The stack alerts.** `OTelCollector*` read the Collector's own telemetry
  under `job="otelcol"`. Scrape the Collector's `:8888` (a `PodMonitor` or
  `ServiceMonitor` whose job label is `otelcol`, or change the selector), and
  set `service.telemetry.metrics` as in
  `deploy/observability/otel-collector/config-compose.yaml`.
* **Alertmanager.** The Operator's Alertmanager routes by its own
  configuration; the inhibit rules in
  `deploy/observability/alertmanager/alertmanager.yml` are worth copying.

### The agents

Each pod sets `OTEL_EXPORTER_OTLP_ENDPOINT` to the Collector's service and a
stable `service.instance.id` from the downward API (`$(hostname)` is not a
shell in a manifest); the [quick start](./quick-start.md) has the block, and
`examples/deploy-agent/deployment.yaml` carries it commented out.
