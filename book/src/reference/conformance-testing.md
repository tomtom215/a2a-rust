<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Conformance testing

How to check an A2A server against the specification with the official suites
this repository runs: the A2A project's official `a2aproject/a2a-tck`, the
official Go `a2aproject/a2a-inspector`, and ACTS from `a2aproject/a2a-itk`,
alongside the in-repo 4-binding equivalence & raw WebSocket wire suite. Each
wire suite grades the server from the outside, so it works on any A2A v1.0
server, not only one built with this SDK. Measured results and scope limits are
summarized in [Conformance Statement](./conformance-statement.md).

## Which tool do I need

| Tool | Grades | Runs as | Use it to |
|---|---|---|---|
| The `conformance` feature | Your `AgentExecutor`, in process | `cargo test` | Check the code you wrote before it is behind a server; see [Testing Your Agent](../deployment/testing.md) |
| `binding_equivalence` (`crates/a2a-protocol-sdk/tests/binding_equivalence/`) | §5.1 4-binding equivalence (JSON-RPC, HTTP+JSON, gRPC, WebSocket) and outside-in raw WebSocket wire conformance | `cargo test -p a2a-protocol-sdk --all-features --test binding_equivalence` | Check cross-binding parity and §12 WebSocket wire format locally with Cargo |
| Official `a2aproject/a2a-tck` | A running server, against the specification's MUST requirements, over JSON-RPC, HTTP+JSON and gRPC | A Python suite | Measure what the A2A project's own suite says |
| Official Go `a2aproject/a2a-inspector` | Live Agent Card schema/semantics and live exchanges over JSON-RPC, HTTP+JSON and gRPC | Prebuilt Go binary (`tck/scripts/check_a2a_inspector.py`) | Verify card validation and live wire responses against the official inspector |
| ACTS (`a2aproject/a2a-itk`) | A server that implements the ACTS test behaviours, at the MUST, SHOULD and MAY levels | Docker, through `itk/run_itk.sh` | Grade against the A2A project's second suite, as CI does |
| Official SDK interop (`ci.yml`, `scripts/go_sdk_interop.sh`, `nightly.yml`) | This SDK against the official Python, Go, JavaScript, and Java SDKs | CI workflows / Docker | Check interoperability with the reference SDKs |

## 4-Binding equivalence and WebSocket wire conformance

`crates/a2a-protocol-sdk/tests/binding_equivalence/` grades four MUST
requirements about the relation between bindings (`BIND-EQUIV-001` through
`BIND-EQUIV-004`) plus outside-in raw `tokio-tungstenite` WebSocket wire checks
(`websocket_wire.rs`) across all 11 A2A operations, streaming frame correlation,
malformed-frame handling, and HTTP upgrade auth/version negotiation:

```bash
cargo test -p a2a-protocol-sdk --all-features --test binding_equivalence
```

### Targets in this repository

| Target | Serves | Start it with |
|---|---|---|
| `examples/echo-agent` | JSON-RPC and HTTP+JSON, plus optional gRPC (`A2A_GRPC_BIND_ADDR`) and WebSocket (`A2A_WS_BIND_ADDR`) | `A2A_BIND_ADDR=127.0.0.1:9090 A2A_WS_BIND_ADDR=127.0.0.1:9091 cargo run -p echo-agent` |
| `tck/sut` | JSON-RPC, HTTP+JSON, gRPC, and optional WebSocket (`SUT_WS_HOST`) | `SUT_HOST=127.0.0.1:9999 SUT_GRPC_HOST=127.0.0.1:9998 cargo run -p a2a-tck-sut` |

`tck/sut` is the system under test driven by both `a2aproject/a2a-tck` and
`a2aproject/a2a-inspector`. `SUT_PROFILE` picks what its card declares: unset
for the full profile, `minimal` for one without streaming, push notifications
or an extended card (so the capability-rejection paths can be graded),
`extension` for the full card plus one extension declared `required: true`, and
`secured` for one that requires a bearer token (`tck-bind-equiv-004-token`).
`SUT_HOST` defaults to `127.0.0.1:9999`, and `SUT_GRPC_HOST` to the port below
it.

## The official `a2aproject/a2a-tck`

The A2A project's suite, in Python. It reports each requirement as `PASS`,
`FAIL`, `ERROR`, `SKIPPED` or `NOT TESTED`, and writes
`reports/compatibility.json`. Run it against `tck/sut` (or your own server)
with [uv](https://docs.astral.sh/uv/):

```bash
cargo build --release -p a2a-tck-sut
SUT_HOST=127.0.0.1:9999 SUT_GRPC_HOST=127.0.0.1:9998 ./target/release/a2a-tck-sut &

git clone --depth 1 https://github.com/a2aproject/a2a-tck /tmp/a2a-tck
cd /tmp/a2a-tck && uv venv && uv pip install -e .
./.venv/bin/python run_tck.py --sut-host http://127.0.0.1:9999
```

Each run overwrites `reports/compatibility.json`; copy it out before the next
profile's run. `.github/workflows/ci.yml` (`conformance` job) runs three profiles, each against its own
`tck/sut`: the full one, `minimal`, and `extension` scoped with
`-k "TestCapabilityExtensionRequired"` (the suite does not send
`A2A-Extensions` on ordinary requests). It then gates each report with
`tck/scripts/check_conformance.py` against `tck/conformance-baseline.json`:

```bash
python3 tck/scripts/check_conformance.py \
  --report /tmp/a2a-tck/reports/compatibility.json \
  --baseline tck/conformance-baseline.json \
  --min-graded 87
```

The gate fails on a MUST failure the baseline does not list, on a baselined
failure that now passes (fix the baseline in the same change, with
`--update`), and, with `--min-graded`, on a run that graded fewer MUST
requirements than the floor (87 for the full profile, 65 for the minimal, as measured
at the pinned suite).
The extension run is gated with `--require-pass CORE-CAP-004` instead, so a
renamed test fails loudly rather than selecting nothing.

Two numbers need care when you quote a result. The suite's MUST compatibility
percentage is computed over the requirements it tested, so it says nothing
about the ones it skipped or has no test for. And while pull requests, pushes
to `main`, and manual runs are pinned to `A2A_TCK_PIN`
(`5e6f37c2d38eb3d7684686243c34d365c83df49b`) for reproducible gating, the
nightly `schedule` job floats on upstream `main` as an early drift alarm — so
two runs are comparable only at the same `a2a-tck` commit.
[`docs/official-tck-findings.md`](https://github.com/tomtom215/a2a-rust/blob/main/docs/official-tck-findings.md)
§6 has every reproduction command, including the wire capture.

## ACTS

ACTS is the A2A project's second conformance suite, in `a2aproject/a2a-itk`.
It grades tests at the MUST, SHOULD and MAY levels, and its tests drive the
agent with messages whose text starts with a `tck-*` prefix (complete the
task, ask for input, reject, fail, stay working until canceled, and so on).
This repository's ITK agent implements them: the prefixes are listed in
`acts/sut-behaviors.yaml`, which the runner reads, and implemented in
`itk/src/acts.rs`.

Run it the way `.github/workflows/nightly.yml` does, with Docker or Podman. `itk/run_itk.sh`
clones `a2a-itk` at the revision you name if `itk/a2a-itk` does not exist:

```bash
cd itk
A2A_ITK_REVISION=604239c697f03f9b1c012c918caf3bb543c8e4ed \
  ITK_ACTS_RUN=1 ITK_ACTS_TRANSPORTS=jsonrpc,grpc,rest \
  bash run_itk.sh
```

The run writes `itk/acts-report-*.json`, one per binding. The ACTS job runs in
`nightly.yml` (nightly and manual dispatch) and on releases (`release.yml`),
attesting the summary onto each released `.crate`.

### Run the newer ACTS corpus locally

The nightly job also exercises multi-agent traversal, which uses a separate
instruction contract. To run just ACTS at the newer revision from the
repository root, use a separate checkout with Rust and [uv](https://docs.astral.sh/uv/).

```bash
mount_dir="$PWD/itk"
runner="$(mktemp -d)"
git clone https://github.com/a2aproject/a2a-itk.git "$runner"
cd "$runner"
git checkout --detach 04aed595bbcf5eeb445507e2363a4724948b7b5f
uv run --locked run_acts.py --mount "$mount_dir" --sdk a2a-rust \
  --language rust --transport all --spec-version 1.0 --out reports/1.0
```

Run the same command with `--spec-version 1.1 --out reports/1.1` for the
preview. Keep the reports separate. Each binding runs against a fresh
agent and the two versions have different test inventories.

## Official Go `a2a-inspector`

The `conformance` job in `.github/workflows/ci.yml` also validates the live `a2a-tck-sut` across JSON-RPC,
HTTP+JSON, and gRPC using the official Go `a2aproject/a2a-inspector` release
binary (`v1.0.0-alpha.2`, SHA-256 verified) driven by
`tck/scripts/check_a2a_inspector.py`:

```bash
python3 tck/scripts/check_a2a_inspector.py \
  --inspector /path/to/a2a-inspector \
  --sut-url http://127.0.0.1:9999
```

## Cross-language interop

Cross-SDK interoperability runs directly against official reference SDKs:

- **Go (`a2a-go/v2`):** `scripts/go_sdk_interop.sh` exercises both directions
  (Go client → Rust server and Rust client → `itk/interop/go-sdk-client/cmd/server`)
  across JSON-RPC, HTTP+JSON, and gRPC.
- **Python (`a2a-sdk`):** `.github/workflows/nightly.yml` runs the official Python SDK client against
  `examples/echo-agent`, card-signature canonicalization interop, gRPC golden
  wire fixtures, and delegation against `itk/interop/python_refusing_peer.py`.
- **Full multi-SDK traversal (`a2aproject/a2a-itk`):** `itk/run_itk.sh` mounts
  this repository's ITK agent (`itk/src/`) into the upstream ITK against
  Python, JavaScript, Go, Java, and `a2a-rs`.

[`itk/README.md`](https://github.com/tomtom215/a2a-rust/blob/main/itk/README.md)
has the local setup steps and runner details.

## What CI runs

| Workflow | Runs | Gate |
|---|---|---|
| `ci.yml` (`conformance`) | Official `a2a-tck` (three profiles) and Go `a2a-inspector` (JSON-RPC, HTTP+JSON, gRPC) against `tck/sut`, plus 4-binding equivalence | Yes, via `check_conformance.py` and `check_a2a_inspector.py` |
| `nightly.yml` | Official ACTS (`a2a-itk@604239c6`), Go & Python SDK interop, multi-SDK ITK traversal, fuzzing, and Criterion benchmarks | Scheduled & manual |
| `release.yml` | Official ACTS conformance verification and attestation on release artifacts | Yes, gates release publishing |
