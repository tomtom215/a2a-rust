# SLIMRPC over AGNTCY SLIM (Retired)

> **Status:** `bindings/a2a-protocol-slimrpc` has been retired from this
> repository. If your deployment needs A2A over the AGNTCY SLIM fabric, use the
> A2A project's first-party [`a2a-slimrpc`](https://crates.io/crates/a2a-slimrpc)
> crate in [`a2aproject/a2a-rs`](https://github.com/a2aproject/a2a-rs).

## Why this binding was retired

`a2a-protocol-slimrpc` was never part of the ratified A2A v1.0 specification and
was never published to crates.io. Evaluating `agntcy-slim-rpc` `3.5.1` and
`3.5.2` (the latest published releases on crates.io) against our production
release criteria showed two unresolved upstream blockers:

1. **A2A §12.4 structured wire error details remain dropped on the wire:**
   Although `slim_rpc::RpcError` carries an in-memory `details: Option<Vec<u8>>`
   field, `send_error_to` in `agntcy-slim-rpc` `3.5.1` and `3.5.2` only transmits
   `error.message()` and `STATUS_CODE_KEY`, and the client receive path
   reconstructs `RpcError::new(code, msg_text)` with `details: None`.
2. **Unresolved `RUSTSEC-2026-0620` transitive dependency:**
   `agntcy-slim-rpc` `3.5.1`/`3.5.2` depend on `agntcy-slim-auth` `0.19.x`, which
   still depends on `ed25519-dalek ^2.1` → `curve25519-dalek ^4` (`4.1.3`),
   whereas `RUSTSEC-2026-0620` is patched only in `curve25519-dalek >= 5.1.0`.

## Supported transports in `a2a-rust`

`a2a-rust` ships and tests four first-class transports:

- **JSON-RPC 2.0** (`JSONRPC`, spec §9)
- **HTTP+JSON / REST** (`HTTP+JSON`, spec §11)
- **gRPC** (`GRPC`, spec §10, feature `grpc`)
- **WebSocket** (`https://a2a-rust.com/bindings/websocket/v1`, spec §12 custom
  binding, feature `websocket`)

Custom transports can still be plugged into `ClientBuilder::with_custom_transport`
and `RequestHandler` without modifying any workspace crate.
