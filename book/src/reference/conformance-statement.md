<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Conformance statement

What this release claims about the A2A specification, what each claim rests on,
and where it stops. The target specification is **A2A v1.0.1** (wire version
`1.0` per §3.6). See [`SPEC_COMPLIANCE.md`](https://github.com/tomtom215/a2a-rust/blob/main/SPEC_COMPLIANCE.md)
for the requirement-by-requirement traceability matrix.

## What is claimed

* **Bindings:** JSON-RPC 2.0 over HTTP (§9), gRPC (§10), and HTTP+JSON (§11), all three graded by the A2A project's official suites.
  The WebSocket binding (§12 custom binding, `websocket`) is this SDK's own extension binding and is graded by the in-repo 4-binding equivalence and raw wire test suite (`binding_equivalence`).
* **Protocol version 1.0.** The client sends `A2A-Version: 1.0` and selects only interfaces whose `protocolVersion` is
  `1.0` (ignoring patch numbers per §3.6; opt-in `compat-v0` enables `v0.3.0` interop). Servers default to `ProtocolVersion::V1_0` while supporting dual-version routing
  when opted in (`DispatchConfig::supported_versions` / `GrpcConfig::supported_versions`, including early `ProtocolVersion::V1_1` preview),
  and clients skip unrecognized future `StreamResponse` frames fail-open (`EventStream::skipped_frames()`).

For a shared task, the server retains its complete history and selects fields
for each reader before signing. A 1.0 response keeps `status.timestamp` and
omits the 1.1 event timestamp, generation, timeline, task dates and artifact
generation spans. Webhooks use their explicit delivery version or inherit
the version of the request that registered them.

## External suites

**Official `a2aproject/a2a-tck`** (pinned at `5e6f37c2d38eb3d7684686243c34d365c83df49b`, run in `.github/workflows/ci.yml` against `tck/sut`):

| Profile | Passed | Failed | Skipped | MUST graded (floor) | Gate |
|---|---|---|---|---|---|
| Full | 244 | 0 | 19 | 87 (87) | No failure; empty failure baseline |
| Minimal capability | 179 | 0 | 84 | 65 (65) | No failure; empty failure baseline |
| Required extension | 2 | 0 | — | 1 (CORE-CAP-004) | Passed |

In the full profile the suite classifies the requirements it models as:

| Level | Pass | Fail | Skipped | Manual | Not tested |
|---|---|---|---|---|---|
| MUST | 87 | 0 | 5 | 7 | 16 |
| SHOULD | 9 | 0 | 1 | 2 | 2 |
| MAY | 4 | 0 | 0 | 0 | 0 |

**Official Go `a2aproject/a2a-inspector`** (`v1.0.0-alpha.2`, run in `.github/workflows/ci.yml`): **0 findings** across JSON-RPC, HTTP+JSON, and gRPC.

**Official `a2aproject/a2a-itk` ACTS** (pinned at `604239c6`, run in `.github/workflows/nightly.yml` and `.github/workflows/release.yml`): v1.0 conformant across JSON-RPC (101/101), gRPC (88/88), and HTTP+JSON (94/94). The [standalone run](./conformance-testing.md#run-the-newer-acts-corpus-locally)
at `04aed595` grades 102/102 JSON-RPC, 89/89 gRPC and 95/95 HTTP+JSON
checks on 1.0. These counts include checks repeated across bindings.
The separate 1.1 run at the same revision passed 186/186 JSON-RPC,
180/180 gRPC and 177/177 HTTP+JSON checks. These results apply to the
[preview corpus](https://github.com/a2aproject/a2a-itk/tree/04aed595bbcf5eeb445507e2363a4724948b7b5f/scenarios/acts).
The 1.1 specification may still change before release.

## Where the claim stops

* **What the agent builder writes.** Application-level requirements (such as skill logic and business policies) belong to your agent. Use the `conformance` feature to grade your `AgentExecutor` in process ([Grading an executor](../deployment/testing/conformance.md)).
* **Requirements no external suite grades.** The 7 MUSTs marked manual and 16 marked not tested in `a2a-tck` are verified only by this repository's own test suites.
* **The WebSocket binding** is outside the external A2A suites and is covered by the in-repo `binding_equivalence` and raw wire suite.
* **Deployment qualification.** Conformance suites run against `tck/sut` with in-memory stores in a single process. Multi-replica durability and fault behavior are covered separately in the [Qualification Matrix](./qualification-matrix.md) and [Support Matrix](./support-matrix.md).

How to run each conformance suite locally is documented in [Conformance Testing](./conformance-testing.md).
