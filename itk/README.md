<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# A2A Integration Test Kit (ITK) & Official SDK Interop (`itk/`)

Cross-SDK interoperability harness built around the official A2A Integration
Testing Kit ([`a2aproject/a2a-itk`](https://github.com/a2aproject/a2a-itk)) and
targeted official-SDK wire interop checks.

## Architecture

```text
itk/
├── Cargo.toml, Cargo.lock,  # The a2a-itk "current" agent (itk-current-agent);
│   build.rs, src/, protos/  # see README-current-agent.md
├── run_itk.sh               # Shim over a2a-itk's shared driver (ITK + ACTS)
├── Dockerfile.rust-agent    # Builds the Rust echo agent container image
├── interop/
│   ├── itk_traversal_selftest.py  # In-repo self-test of itk-current-agent
│   ├── python_client_vs_rust.py   # Official Python a2a-sdk client vs our server
│   ├── python_refusing_peer.py    # Official Python a2a-sdk refusing peer (delegation)
│   ├── card_signature_interop.py  # Agent Card signatures vs a2a-sdk, both ways
│   ├── extension_numbers.py       # Protobuf Struct numeric extension checks
│   └── go-sdk-client/             # Official a2a-go/v2 client & server (scripts/go_sdk_interop.sh)
├── README.md
└── README-current-agent.md
```

- `interop/go-sdk-client/` (and `cmd/server/`) is driven by
  `scripts/go_sdk_interop.sh` (the `interop` job in
  [`.github/workflows/nightly.yml`](../.github/workflows/nightly.yml)).
- `interop/itk_traversal_selftest.py`, `interop/python_client_vs_rust.py`,
  `interop/python_refusing_peer.py`, and `interop/card_signature_interop.py`
  run in the `interop` job of
  [`.github/workflows/nightly.yml`](../.github/workflows/nightly.yml).

## Upstream ITK & ACTS

The A2A project's own Integration Testing Kit
([`a2aproject/a2a-itk`](https://github.com/a2aproject/a2a-itk)) mounts this
repository as the `"current"` system under test against the official Python,
JavaScript, Go, Java, and Rust (`a2a-rs`) peer SDKs over JSON-RPC, gRPC, and
HTTP+JSON, and also drives the A2A Conformance Test Suite (ACTS).

```bash
# ACTS conformance suite (pinned in .github/workflows/nightly.yml and release.yml)
A2A_ITK_REVISION=604239c697f03f9b1c012c918caf3bb543c8e4ed ITK_ACTS_RUN=1 ITK_ACTS_TRANSPORTS=jsonrpc,grpc,rest bash itk/run_itk.sh

# Full nightly traversal set against peer SDKs
A2A_ITK_REVISION=main ITK_NIGHTLY_RUN=true bash itk/run_itk.sh
```

[`.github/workflows/nightly.yml`](../.github/workflows/nightly.yml) (`acts` job)
runs ACTS and cross-SDK traversal nightly at a pinned `a2a-itk` revision (and
[`.github/workflows/release.yml`](../.github/workflows/release.yml) runs cold
ACTS validation on every release tag).

## Official Go `a2a-inspector` Validation

Live Agent Card and protocol validation against the official Go
[`a2aproject/a2a-inspector`](https://github.com/a2aproject/a2a-inspector)
release binary (`v1.0.0-alpha.2`, SHA-256 verified) runs across JSON-RPC,
HTTP+JSON, and gRPC in
[`.github/workflows/ci.yml`](../.github/workflows/ci.yml) (`conformance` job)
via `tck/scripts/check_a2a_inspector.py`.
