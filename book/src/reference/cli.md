<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# The `a2a-rust-cli` command-line client

`a2a-rust-cli` talks to an A2A agent from a shell: fetch its agent card, send a
message, follow a stream, get, cancel, subscribe to or list tasks, and operate
the admin control plane (`halt`, `resume`, `leases`). It also signs and
verifies agent cards and verifies an exported audit chain, with no agent
needed. Use it to try an agent, or this SDK, before writing any Rust, and to
script checks and incident response in CI.

It is built on `a2a-protocol-client` and uses only that crate's public API, so
it chooses a binding, sends headers and reports errors the way an application
built on the client does. Every command prints JSON on standard output: the
protocol type serialized as it is on the wire, not reinterpreted.

The source is `tools/a2a-cli` (its
[README](https://github.com/tomtom215/a2a-rust/blob/main/tools/a2a-cli/README.md)
has a full recorded session).

## Install

`a2a-rust-cli` is not on crates.io (`publish = false`); build it from a checkout of
this repository. Its version is the SDK release's, so `a2a-rust-cli --version` says
which release it was built from.

```bash
# Install the `a2a-rust-cli` binary into ~/.cargo/bin
cargo install --path tools/a2a-cli

# Or build it in the workspace: target/release/a2a-rust-cli
cargo build -p a2a-cli --release

# Or run it without installing
cargo run -p a2a-cli -- --help
```

No package manager carries it yet. `release.yml` has a `cli-binaries` job that
builds `a2a-rust-cli` for `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`,
`aarch64-apple-darwin` and `x86_64-pc-windows-msvc`, each archive with a
`.sha256` file and SLSA build provenance, and attaches them to the GitHub
release; it runs only when the maintainer sets the repository variable
`PUBLISH_CLI_BINARIES=true`. The `packaging/` directory holds a Homebrew
formula and winget manifests that install those archives. They are drafts:
not submitted to any tap or to `winget-pkgs`, and not validated by
`brew audit` or `winget validate`
([packaging/README.md](https://github.com/tomtom215/a2a-rust/blob/main/packaging/README.md)).

## First calls

Against `examples/echo-agent` on port 3111, from the recorded session in the
README (ids are whatever the agent generated):

```bash
a2a-rust-cli card http://127.0.0.1:3111
a2a-rust-cli send http://127.0.0.1:3111 "hello from the command line"
```

```text
{
  "task": {
    "id": "d7d25ae9-8a61-47f6-9160-f7304829b92f",
    "contextId": "05ed0339-b203-48a4-a756-ff6a89494263",
    "status": {
      "state": "TASK_STATE_COMPLETED"
    },
    "artifacts": [
      {
        "artifactId": "echo-artifact",
        "parts": [
          {
            "text": "Echo: hello from the command line"
          }
        ]
      }
    ]
  }
}
```

`stream` prints one event per line, each externally tagged, and stops after
the terminal event:

```bash
a2a-rust-cli stream http://127.0.0.1:3111 "stream me"
```

```text
{"task":{"id":"a84d8021-4b7c-40e7-a67c-e56301dd4dac","contextId":"28dcafba-39c9-460c-b06a-bf36066b40fa","status":{"state":"TASK_STATE_SUBMITTED","timestamp":"2026-09-10T10:32:47.429Z"}}}
{"statusUpdate":{"taskId":"a84d8021-4b7c-40e7-a67c-e56301dd4dac","contextId":"28dcafba-39c9-460c-b06a-bf36066b40fa","status":{"state":"TASK_STATE_WORKING"}}}
{"artifactUpdate":{"taskId":"a84d8021-4b7c-40e7-a67c-e56301dd4dac","contextId":"28dcafba-39c9-460c-b06a-bf36066b40fa","artifact":{"artifactId":"echo-artifact","parts":[{"text":"Echo: stream me"}]},"lastChunk":true}}
{"statusUpdate":{"taskId":"a84d8021-4b7c-40e7-a67c-e56301dd4dac","contextId":"28dcafba-39c9-460c-b06a-bf36066b40fa","status":{"state":"TASK_STATE_COMPLETED"}}}
```

## Commands that call an agent

| Command | A2A method | Prints |
|---|---|---|
| `a2a-rust-cli card <URL>` | Agent card discovery: `GET <URL>/.well-known/agent-card.json`; a `<URL>` that ends in `agent-card.json` is fetched as it is | The card |
| `a2a-rust-cli send <URL> <TEXT> [--context-id ID] [--task-id ID] [--no-wait]` | `SendMessage`, with one text part and a fresh message id | `{"task": …}` or `{"message": …}` |
| `a2a-rust-cli stream <URL> <TEXT> [--context-id ID] [--task-id ID]` | `SendStreamingMessage` | One JSON object per line, until the terminal event |
| `a2a-rust-cli task get <URL> <TASK-ID>` | `GetTask` | The task |
| `a2a-rust-cli task cancel <URL> <TASK-ID>` | `CancelTask` | The task after cancellation |
| `a2a-rust-cli task list <URL> [--context-id ID] [--page-size N] [--page-token T]` | `ListTasks` | One page: `tasks`, `nextPageToken`, `pageSize`, `totalSize` |
| `a2a-rust-cli task subscribe <URL> <TASK-ID> [--from EVENT-ID]` | `SubscribeToTask` | One JSON event per line, until the task ends or parks (input-required, auth-required). `--from` replays the events after that SSE id first; a stream cut short fails naming the id to resume from. A task that has ended is refused by the agent, exit 1 |

- `--context-id` continues a conversation; `--task-id` addresses an existing
  task, for example one waiting in `input-required`.
- `--no-wait` sets `returnImmediately`, so `send` prints the task as soon as
  the agent accepts it. Use it to create a task to `get` or `cancel`. `stream`
  ignores it.
- `stream` stops after the first terminal event: a status update in
  `completed`, `failed`, `canceled` or `rejected`, a task already in one of
  those states, or a direct message reply. It also stops when the agent closes
  the stream.
- `task list` without `--page-size` takes the agent's default. Pass
  `--page-token` with the previous page's `nextPageToken` to read the next.

`a2a-rust-cli card <URL>` honours `--header`, `--header-env`, `--timeout`, and the TLS
flags (`--cacert`, `--client-cert`, `--client-key`), just like card discovery
on the other commands and `a2a-rust-cli card verify`.

## Admin control-plane commands

Operate an agent's authenticated admin control plane over HTTP (`/admin/v1/halts`,
`/admin/v1/leases`) or over gRPC (`a2a.admin.v1.AdminService`) when
`--binding grpc` is set:

| Command | Endpoint / RPC | Prints |
|---|---|---|
| `a2a-rust-cli halt <URL> --reason <TEXT> [--root <ROOT_ID>] [--by <ACTOR>] [--tenant <ID>]` | `POST /admin/v1/halts` | The created halt action response. Without `--tenant` or `--root`, halts the whole server; with `--tenant`, halts that tenant; with `--root` (optionally scoped by `--tenant`), halts one delegation root. |
| `a2a-rust-cli halt <URL> --list` | `GET /admin/v1/halts` | Active halts (`--list` cannot be combined with `--reason`, `--root`, or `--by`). |
| `a2a-rust-cli resume <URL> [--root <ROOT_ID>] [--by <ACTOR>] [--tenant <ID>]` | `DELETE /admin/v1/halts` | The lifted halt response for the matching scope. |
| `a2a-rust-cli leases <URL> [--limit <N>] [--tenant <ID>]` | `GET /admin/v1/leases` | Active and lapsed task leases (`--limit` must be at least 1). |

Admin endpoints require authentication on the server. Prefer passing admin
credentials from the environment with `--header-env` over `https://` (or over
gRPC TLS with `--binding grpc`). Admin commands honour `--timeout`, `--header`
/ `--header-env`, `--cacert`, `--client-cert`, `--client-key`, and
`--grpc-plaintext` (when using `--binding grpc` with a bare `host:port`):

```bash
export ADMIN_AUTH="Bearer $OPERATOR_TOKEN"

# Halt a single tenant during an incident, then inspect active halts
a2a-rust-cli halt https://agent.example.com --tenant acme --reason "runaway tool loop" \
  --header-env Authorization=ADMIN_AUTH
a2a-rust-cli halt https://agent.example.com --list \
  --header-env Authorization=ADMIN_AUTH

# Inspect active leases and resume the tenant once mitigated
a2a-rust-cli leases https://agent.example.com --tenant acme --limit 50 \
  --header-env Authorization=ADMIN_AUTH
a2a-rust-cli resume https://agent.example.com --tenant acme \
  --header-env Authorization=ADMIN_AUTH
```

## Commands that need no agent

Each reads files, prints a JSON report, and exits 1 when what it checks does
not hold, so a script can gate on it.

| Command | Does |
|---|---|
| `a2a-rust-cli card sign <CARD> --key <DER> --alg es256\|eddsa --kid <KID>` | Signs the card file and prints it with the signature added. The key is PKCS#8 DER (`openssl pkcs8 -topk8 -nocrypt -outform DER`); `--kid` is the key id the JWK Set names it by. |
| `a2a-rust-cli card verify <CARD> --jwks <JWKS>` | Checks the card's signatures against a JWK Set and prints `{"verified": true, "signatures": N}`, or exits 1. `CARD` is an agent URL (fetched as `a2a-rust-cli card` does) or a file. `JWKS` is an `https://` URL you trust, or a file; never the card's own `jku`, which is unverified until a signature is. |
| `a2a-rust-cli audit verify <RECORDS> [--checkpoints FILE] [--keys JWKS]` | Verifies an exported audit chain: hashes, order, anchors and signed checkpoints. `RECORDS` is a JSON array in `seq` order (`AuditLog::export`), `--checkpoints` a JSON array (`AuditStore::checkpoints`), `--keys` the public keys you trust to have signed checkpoints. Exits 1 unless the chain is intact. |

The `audit verify` report carries `chain`, `records`, `range`, `anchoredAt`,
`checkpointsVerified`, `signedThrough`, `unsignedTail` (records no checkpoint
covers), `intact` and `failure` (`seq` and `reason`, or `null`).
[Audit Trail](../compliance/audit.md) says how to export a chain and what each
check proves; [Provenance and Signatures](../compliance/provenance.md) covers
card signing.

## How the binding is chosen

Without `--binding`, `a2a-rust-cli` fetches the agent card from
`<URL>/.well-known/agent-card.json` and chooses the binding the way
`ClientBuilder::from_card` does: the first interface the card lists that the
client supports (spec §8.3.2). It then calls the URL the card gives for that
interface, not `<URL>`. If the card cannot be fetched, the error says so and
suggests `--binding`.

With `--binding`, no card is fetched and `<URL>` is the endpoint of that
binding: `http(s)://` for `jsonrpc` and `rest`, `ws(s)://` for `websocket`,
and `host:port` or `http(s)://` for `grpc`. Use it for an agent that publishes
no card, or to test one binding of an agent that serves several:

```bash
a2a-rust-cli send http://127.0.0.1:3111 "over rest" --binding rest
```

All four bindings are built into the binary.

## Global flags

Accepted before or after the command.

| Flag | Meaning |
|---|---|
| `--binding jsonrpc\|rest\|grpc\|websocket` | Skip discovery and speak this binding to `<URL>` (above). For admin commands (`halt`, `resume`, `leases`), `--binding grpc` selects `a2a.admin.v1.AdminService` over gRPC instead of HTTP. |
| `--timeout <SECS>` | Per-request timeout for unary calls, `--no-wait` sends, admin commands, and establishing a stream. Default `30`; `0` is refused. The TCP connect timeout stays at the library's 10 s unless this is shorter. Blocking `a2a-rust-cli send` waits up to `--send-timeout`, not `--timeout`. |
| `--send-timeout <SECS>` | How long blocking `a2a-rust-cli send` (without `--no-wait`) waits for the agent to finish its turn. Default `600` (10 minutes); `0` is refused. |
| `--header K=V` | Extra header on every request; repeatable. Split at the first `=`, so `--header "Authorization=Bearer abc=="` keeps the padding. Over gRPC the headers are request metadata; over WebSocket they go on the upgrade request. For credentials, prefer `--header-env` so secrets stay out of shell history and process listings. |
| `--header-env K=VAR` | Like `--header`, reading the header value from environment variable `VAR`; repeatable. Preferred for secrets (`Authorization`, API keys). Applied after `--header`, so `--header-env` overrides a `--header` of the same name. An unset, empty, or non-UTF-8 variable is a usage error (exit 2). |
| `--cacert <FILE>` | PEM file of extra CA certificates (or a self-signed server certificate) to trust alongside bundled Mozilla roots and `SSL_CERT_FILE` / `SSL_CERT_DIR`; repeatable. Applies to all four bindings, card/JWKS fetches, and admin commands. |
| `--client-cert <FILE>` | PEM file holding the client certificate chain for mutual TLS. Must be paired with `--client-key`. |
| `--client-key <FILE>` | PEM file holding the private key for `--client-cert`. Must be paired with `--client-cert`; read once and never printed. |
| `--follow-card-origin` | Send `--header` / `--header-env` values to the host the agent card names, even when it is not the host you typed. By default they go only to the host in the URL you gave: a card is the agent's own word, and a card naming another host would otherwise receive your credentials on every call, so with headers set the command fails and says so (and disables interface fallback). Also lets `card verify` send them to a JWK Set on another host than the card's (without it the keys are still fetched, without the header, and a note goes to stderr). A card read from a file has no host, so a JWK Set URL given with one gets the header. |
| `--tenant <ID>` | Tenant for a multi-tenant agent. Overrides the tenant the card gives for the chosen interface, and scopes `halt`, `resume`, and `leases`. |
| `--grpc-plaintext` | Dial a bare `host:port` gRPC address without TLS. By default, as in the client library, every host except loopback is dialled over TLS. No effect on an address with a scheme. |
| `--no-capability-check` | Send even when the agent card does not declare the capability the call needs. By default a client built from a card refuses, before sending anything, a stream to an agent whose card does not set `capabilities.streaming` (spec §3.3.4). No effect with `--binding`, which fetches no card. |

There is no flag to turn TLS verification off. Supply private CA roots (or a
self-signed certificate) with `--cacert` and a client identity for mTLS with
`--client-cert` / `--client-key` (or set `SSL_CERT_FILE` / `SSL_CERT_DIR`).
Following the client library's fail-closed default (spec §13.4), data-plane
commands refuse to send credentials (`Authorization`, `Proxy-Authorization`,
`Cookie`) over non-loopback `http://` or `ws://` endpoints
(`ClientError::InsecureTransport`): use `https://` (or `wss://`) for remote
authenticated agents. Loopback addresses (`127.0.0.1`, `localhost`, `::1`)
remain allowed for local development.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Success. |
| `1` | A protocol or transport error, or a failed offline check. An `error: …` line on standard error. When the agent answered with a structured error, the next line carries it as JSON, `{"error":{"code":…,"message":…}}`, so a script can read the code. The SDK's own log line for the same failure (`WARN a2a_protocol_client::transport::jsonrpc: JSON-RPC error response …`) may come before them, because the CLI installs the SDK's subscriber: read the last line, or the last two, and not the first. A network command prints nothing on standard output; an offline command still prints its report. |
| `2` | A usage error: unknown flag or command, missing argument, a value that does not parse (`--timeout 0`, `--send-timeout 0`, `--header` without `=`), an unset, empty, or non-UTF-8 `--header-env` variable, or an unreadable, empty, unpaired, or invalid `--cacert` / `--client-cert` / `--client-key` PEM file. Reported before any network call. Also returned when the `OTEL_*` environment names a telemetry configuration the SDK cannot use. |

From the recorded session, a task that does not exist:

```text
$ a2a-rust-cli task get http://127.0.0.1:3111 no-such-task
error: protocol error: [-32001] Task not found: no-such-task
{"error":{"code":-32001,"data":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","domain":"a2a-protocol.org","reason":"TASK_NOT_FOUND"}],"message":"Task not found: no-such-task"}}
```

## Scripting

Output is JSON on standard output and errors go to standard error, so `jq`
reads the result directly. Create a task without waiting for it, then cancel
it (`slow:` makes `echo-agent` keep the task working):

```bash
id=$(a2a-rust-cli send http://127.0.0.1:3111 "slow:hold on" --no-wait | jq -r '.task.id')
a2a-rust-cli task get http://127.0.0.1:3111 "$id" | jq -r '.status.state'
a2a-rust-cli task cancel http://127.0.0.1:3111 "$id"
```

A `send` that waits for a long turn can be cut by a load balancer between you
and the agent, which answers `504` while the task goes on running. Send with
`--no-wait` and follow the task with `a2a-rust-cli task get`, as above
([Behind a load balancer](../client/load-balancers.md)).

Gate a deployment on a signed card:

```bash
a2a-rust-cli card verify https://agent.example.com --jwks https://keys.example.com/jwks.json \
  || { echo "agent card signature does not verify"; exit 1; }
```

## Telemetry

With `OTEL_EXPORTER_OTLP_ENDPOINT` set (or a signal's own
`OTEL_EXPORTER_OTLP_<SIGNAL>_ENDPOINT`), `a2a-rust-cli` exports each call's `CLIENT`
span and `rpc.client.call.duration` there through the standalone
`a2a-protocol-telemetry` crate (`Telemetry`), with zero normal dependency on
`a2a-protocol-server`. Configuration follows the standard `OTEL_*` environment
variables, using service name `a2a-rust-cli` unless `OTEL_SERVICE_NAME` says otherwise,
and flushes before exit. Without an endpoint no exporter is built and nothing
is sent. Warnings and errors print on standard error either way; the startup
line a server logs is left out. [Observability](../deployment/observability.md)
describes the variables.

## Tests

`cargo test -p a2a-cli` runs unit tests for the grammar, header/env parsing,
TLS flags, binding selection, and terminal-event rules alongside two
integration test suites:

- `tests/e2e/` starts the SDK's server in-process on loopback and drives the
  compiled `a2a-rust-cli` binary as a child process, asserting exit codes, stdout JSON,
  and stderr errors across data-plane calls and OTLP export (`main.rs`), admin
  control-plane commands (`admin.rs`), TLS/mTLS flags (`tls_flags.rs`),
  `--header` / `--header-env` sources (`header_sources.rs`), cross-origin
  credential protection (`card_origin.rs`), interface-fallback pinning
  (`interface_fallback.rs`), and `task subscribe --from` resumption
  (`subscribe.rs`).
- `tests/offline.rs` exercises `card sign`, `card verify` (including tampered
  cards), and `audit verify` (including tampered chains).
