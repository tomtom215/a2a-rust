<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# a2a-rust-cli

Command-line client for Agent2Agent (A2A) agents, built on `a2a-protocol-client` and standalone `a2a-protocol-telemetry` (with zero normal dependency on `a2a-protocol-server`).

Package name: `a2a-cli` (`publish = false`, built from source). Binary name: `a2a-rust-cli`. Full guide: [The `a2a-rust-cli` Command-Line Client](https://a2a-rust.com/reference/cli.html).

```bash
cargo run -p a2a-cli -- --help
cargo build -p a2a-cli --release        # target/release/a2a-rust-cli
cargo install --path tools/a2a-cli      # installs `a2a-rust-cli` into ~/.cargo/bin
```

Every command prints raw wire JSON to stdout (pretty JSON for unary calls, one JSON object per line for streams).

## Commands

### Agent Data Plane

| Command | A2A Method | Output |
|---|---|---|
| `a2a-rust-cli card <URL>` | `GET /.well-known/agent-card.json` (or `<URL>` verbatim if ending in `agent-card.json`) | Agent Card (pretty JSON) |
| `a2a-rust-cli send <URL> <TEXT> [--context-id ID] [--task-id ID] [--no-wait]` | `SendMessage` | `{"task": ...}` or `{"message": ...}` |
| `a2a-rust-cli stream <URL> <TEXT> [--context-id ID] [--task-id ID]` | `SendStreamingMessage` | One JSON event per line until terminal event |
| `a2a-rust-cli task get <URL> <TASK-ID>` | `GetTask` | Task object |
| `a2a-rust-cli task cancel <URL> <TASK-ID>` | `CancelTask` | Canceled task |
| `a2a-rust-cli task list <URL> [--context-id ID] [--page-size N] [--page-token TOKEN]` | `ListTasks` | Paginated `tasks`, `nextPageToken`, `pageSize`, `totalSize` |
| `a2a-rust-cli task subscribe <URL> <TASK-ID> [--from EVENT-ID]` | `SubscribeToTask` | One JSON event per line; `--from` replays events after SSE id |

### Admin Control Plane

Operates an agent's authenticated admin control plane over HTTP (`/admin/v1/halts`, `/admin/v1/leases`) or gRPC (`a2a.admin.v1.AdminService` with `--binding grpc`):

| Command | Endpoint / RPC | Description |
|---|---|---|
| `a2a-rust-cli halt <URL> --reason <TEXT> [--tenant ID] [--root ROOT_ID] [--by ACTOR]` | `POST /admin/v1/halts` | Halt server, tenant (`--tenant`), or delegation root (`--root`) |
| `a2a-rust-cli halt <URL> --list` | `GET /admin/v1/halts` | List active halts |
| `a2a-rust-cli resume <URL> [--tenant ID] [--root ROOT_ID] [--by ACTOR]` | `DELETE /admin/v1/halts` | Lift an active halt matching the scope |
| `a2a-rust-cli leases <URL> [--tenant ID] [--limit N]` | `GET /admin/v1/leases` | List active and lapsed task leases |

```bash
export ADMIN_AUTH="Bearer $OPERATOR_TOKEN"
a2a-rust-cli halt https://agent.example.com --tenant acme --reason "incident" --header-env Authorization=ADMIN_AUTH
a2a-rust-cli leases https://agent.example.com --tenant acme --limit 50 --header-env Authorization=ADMIN_AUTH
a2a-rust-cli resume https://agent.example.com --tenant acme --header-env Authorization=ADMIN_AUTH
```

### Offline Signing & Verification

Each command prints a JSON report and exits `1` when verification fails:

| Command | Description |
|---|---|
| `a2a-rust-cli card sign <CARD> --key <DER> --alg es256\|eddsa --kid <KID>` | Signs a card file using a PKCS#8 DER key and prints the signed card |
| `a2a-rust-cli card verify <CARD> --jwks <URL\|FILE>` | Verifies a card (URL or file) against an explicitly trusted JWKS URL or file |
| `a2a-rust-cli audit verify <RECORDS> [--checkpoints FILE] [--keys JWKS]` | Verifies an exported audit chain's hashes, sequence order, anchors, and signed checkpoints |

## Global Flags

Accepted before or after any subcommand:

| Flag | Meaning |
|---|---|
| `--binding jsonrpc\|rest\|grpc\|websocket` | Skip card discovery and talk directly to `<URL>` using this binding (or select gRPC for admin commands). Without it, the card is fetched and the first supported interface is selected per A2A §8.3.2 |
| `--timeout <SECS>` | Per-request timeout for unary calls, `--no-wait`, admin commands, and stream connection (default `30`, `>= 1`) |
| `--send-timeout <SECS>` | Timeout for blocking `send` turns (default `600`, `>= 1`) |
| `--header K=V` | Extra request header (repeatable; split at first `=`). Avoid for secrets (visible in process listings) |
| `--header-env K=VAR` | Reads header value from environment variable `VAR` (repeatable; preferred for secrets; overrides `--header`) |
| `--follow-card-origin` | Explicit opt-in to send credentials to a different host named by an Agent Card or allow a TLS-to-plaintext interface downgrade |
| `--cacert <FILE>` | Extra PEM CA roots or self-signed server certificate to trust (repeatable; applies to all bindings, card/JWKS fetches, and admin calls) |
| `--client-cert <FILE>`, `--client-key <FILE>` | Client certificate chain and private key (PEM) for mutual TLS (must be provided together) |
| `--tenant <ID>` | Multi-tenant identifier overriding the Agent Card interface tenant, or scoping admin commands |
| `--grpc-plaintext` | Dial a bare `host:port` gRPC target without TLS (default dials TLS for all non-loopback hosts) |
| `--no-capability-check` | Allow `stream` even when the Agent Card omits `capabilities.streaming` (spec §3.3.4) |

## Transport Security (`InsecureTransport`)

- **No certificate-verification bypass:** There is no `--insecure` flag. Trust private CAs or self-signed agents by passing their certificate via `--cacert` (or `SSL_CERT_FILE` / `SSL_CERT_DIR`).
- **Fail-closed plaintext credential guard (`ClientError::InsecureTransport`):** Both data-plane and admin commands enforce `require_https_credentials()` by default and refuse to transmit credentials (`Authorization`, `Proxy-Authorization`, `Cookie`, etc.) over non-loopback plaintext `http://`, `ws://`, or insecure gRPC endpoints. Use `https://`, `wss://`, or gRPC TLS for remote authenticated agents; loopback addresses (`127.0.0.1`, `localhost`, `::1`) remain allowed for local development.
- **Origin & downgrade pinning:** Without `--follow-card-origin`, credentials (`--header`, `--header-env`, `--client-cert`) are never forwarded to a host other than the URL you typed, and an `https://` / `wss://` card never silently downgrades or falls back to a plaintext interface.

## Telemetry & Exit Codes

When `OTEL_EXPORTER_OTLP_ENDPOINT` (or a per-signal `OTEL_EXPORTER_OTLP_<SIGNAL>_ENDPOINT`) is set, `a2a-rust-cli` exports `CLIENT` spans and `rpc.client.call.duration` metrics via `a2a-protocol-telemetry` (default `service.name`: `a2a-rust-cli`) and flushes on exit. Unset, no exporter is initialized.

| Exit Code | Meaning |
|---|---|
| `0` | Success |
| `1` | Protocol, transport, or offline-verification error (`error: ...` on stderr, plus structured JSON error when returned by the agent) |
| `2` | Usage error (invalid arguments, missing/empty `--header-env`, unreadable/mismatched PEM files, or invalid `OTEL_*` configuration) |

## Tests

```bash
cargo test -p a2a-cli
```

Exercises CLI grammar, header/env parsing, TLS/mTLS flags, cross-origin and downgrade guards, admin control-plane commands, SSE `--from` resumption, OTLP export, and offline `card sign`/`verify` and `audit verify`.
