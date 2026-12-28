<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# A2A Conformance & SUT Infrastructure (`tck/`)

Conformance harness artifacts for grading `a2a-rust` against the official
Linux Foundation / AAIF tooling (`a2aproject/a2a-tck` and
`a2aproject/a2a-inspector`).

## Layout

| Path | Purpose |
|------|---------|
| `tck/sut/` | `a2a-tck-sut` workspace binary serving JSON-RPC, HTTP+JSON, gRPC, and optional WebSocket with the `messageId`-keyed behavior contract expected by `a2aproject/a2a-tck` |
| `tck/conformance-baseline.json` | Differential baseline of known MUST-level findings (currently empty — 0 open defects) |
| `tck/scripts/check_conformance.py` | Differential gate enforcing exact baseline match and `--min-graded` floor in [`.github/workflows/ci.yml`](../.github/workflows/ci.yml) (`conformance`) |
| `tck/scripts/check_a2a_inspector.py` | Headless driver for the official Go `a2aproject/a2a-inspector` (`v1.0.0-alpha.2`, SHA-256 verified) validating card discovery and live exchanges over JSON-RPC, HTTP+JSON, and gRPC |
| `tck/scripts/grpc_wire_compat.py` | Forward/reverse protobuf wire-compatibility check against the official Python `a2a-sdk` |
| `tck/fixtures/grpc/` | Golden protobuf binary and ProtoJSON corpus verified by `proto_golden_fixtures` and `grpc_wire_compat.py` |

## Cross-Binding Equivalence & WebSocket Wire Conformance

Four-binding equivalence (`BIND-EQUIV-001..004`, `VER-CLIENT-001/002`,
`VER-SERVER-001`, `CARD-EXT-002`) and raw outside-in §12 WebSocket wire
conformance live in `crates/a2a-protocol-sdk/tests/binding_equivalence/`:

```bash
cargo test -p a2a-protocol-sdk --all-features --test binding_equivalence
```

## Running the Official TCK & Go `a2a-inspector` Locally

```bash
cargo build --profile ci -p a2a-tck-sut
SUT_HOST=127.0.0.1:9999 SUT_GRPC_HOST=127.0.0.1:9998 ./target/ci/a2a-tck-sut &
python3 tck/scripts/check_a2a_inspector.py --inspector /path/to/a2a-inspector --sut-url http://127.0.0.1:9999
```

## License

Apache-2.0
