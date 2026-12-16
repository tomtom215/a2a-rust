<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# a2a-cli

A command-line client for A2A agents, built on `a2a-protocol-client`.

It is **unpublished** (`publish = false`) and is built from this repository.
Its version tracks the SDK release, so a release binary reports which release
it is:

```sh
cargo run -p a2a-cli -- --help
# or build once and put the binary on your PATH
cargo build -p a2a-cli --release   # target/release/a2a-rust-cli
```

Every command prints its result to stdout as JSON — the protocol type
serialized as it is on the wire (`{"task": …}` / `{"message": …}` for
`send`, one externally tagged event per line for `stream`). Nothing is
reinterpreted, so what you read is what the agent sent.

## Commands

| Command | A2A method | Output |
|---|---|---|
| `a2a-rust-cli card <URL>` | agent card discovery (`GET /.well-known/agent-card.json`; a `<URL>` ending in `agent-card.json` is fetched as-is) | the card, pretty JSON |
| `a2a-rust-cli send <URL> <TEXT> [--context-id ID] [--task-id ID] [--no-wait]` | `SendMessage` with one text part | `{"task": …}` or `{"message": …}`, pretty JSON |
| `a2a-rust-cli stream <URL> <TEXT> [--context-id ID] [--task-id ID] [--no-wait]` | `SendStreamingMessage` | one JSON object per line, until the terminal event |
| `a2a-rust-cli task get <URL> <TASK-ID>` | `GetTask` | the task, pretty JSON |
| `a2a-rust-cli task cancel <URL> <TASK-ID>` | `CancelTask` | the task after cancellation, pretty JSON |
| `a2a-rust-cli task list <URL> [--context-id ID] [--page-size N] [--page-token T]` | `ListTasks` | one page: `tasks`, `nextPageToken`, `pageSize`, `totalSize` |
| `a2a-rust-cli task subscribe <URL> <TASK-ID> [--from EVENT-ID]` | `SubscribeToTask` | one JSON event per line, until the task ends or parks; `--from` replays the events after that id first (a cut stream's error names it) |

Offline commands need no agent. Each prints JSON and exits 1 when what it
checks does not hold, so a script can gate on it:

| Command | Does | Notes |
|---|---|---|
| `a2a-rust-cli card sign <CARD> --key <DER> --alg es256\|eddsa --kid <KID>` | Adds a signature to a card file and prints the card | Key: PKCS#8 DER (`openssl pkcs8 -topk8 -nocrypt -outform DER`) |
| `a2a-rust-cli card verify <CARD> --jwks <JWKS>` | Checks the card's signatures against a JWK Set | `CARD`: an agent URL or a file. `JWKS`: an `https://` URL you trust, or a file; never the card's own `jku` |
| `a2a-rust-cli audit verify <RECORDS> [--checkpoints F] [--keys JWKS]` | Verifies an exported audit chain: hashes, order, anchors, signed checkpoints | Prints the chain report; `unsignedTail` counts records no checkpoint covers |

`--no-wait` sets `returnImmediately`, so `send` prints the task as soon as it
is accepted; useful for creating something to `task get` or `task cancel`.

`stream` stops after the first terminal event — a status update in a terminal
state (`completed`, `failed`, `canceled`, `rejected`), a task object already
in one, or a message reply — or when the agent closes the stream, whichever
comes first.

## Global flags

Accepted before or after the subcommand.

| Flag | Meaning |
|---|---|
| `--binding jsonrpc\|rest\|grpc\|websocket` | Which binding to speak to `<URL>` with. **Default: none given — the agent card is fetched from `<URL>/.well-known/agent-card.json` and the binding is chosen the way `ClientBuilder::from_card` does: the first interface the card lists that this client supports (spec §8.3.2); the card's URL for that interface is used, not `<URL>`.** When a call then cannot reach that URL (a connection, DNS or timeout failure: an in-cluster name behind `kubectl port-forward`, a card that advertises its bind address), the error names the card's URL, its binding and the `--binding` value that calls `<URL>` directly. With the flag no card is fetched and `<URL>` is the endpoint of that binding: `http(s)://` for `jsonrpc` and `rest`, `ws(s)://` for `websocket`, `host:port` or `http(s)://` for `grpc`. |
| `--timeout <SECS>` | Per-request timeout; also bounds establishing a stream. Default 30. The TCP connect timeout stays at the library's 10 s unless this is shorter. Does not bound `send` (next row). |
| `--send-timeout <SECS>` | How long `send` waits for the agent to finish its turn. Default 600. A blocking send is answered only when the turn ends, which for an agent calling a model takes as long as the model does; until 2026-10-29 `send` gave up at `--timeout`'s 30 s while the task went on running. `stream` shows the turn as it happens instead. |
| `--header K=V` | Extra header on every request; repeatable. A name compares without case and a repeated name keeps the last (`X-A=1 x-a=2` sends `x-a: 2`). Split at the first `=`, so `--header "Authorization=Bearer abc=="` keeps the padding. Over gRPC the headers become request metadata; over WebSocket they go on the upgrade request. `a2a-rust-cli card` sends them too, and is bounded by `--timeout`. A value on the command line is visible to other users of the machine in the process list: for a credential use `--header-env`. |
| `--header-env K=VAR` | Like `--header`, but the value is read from the environment variable `VAR` (`export A2A_AUTH='Bearer abc'`, then `--header-env Authorization=A2A_AUTH`). The value is the whole header value, `Bearer ` included. It never appears in the process list. An unset or empty variable is a usage error (exit 2) that names the variable. A header from the environment wins over a `--header` of the same name, and is held to the same host rule (`--follow-card-origin`). |
| `--follow-card-origin` | Send `--header` values to the host the agent card names, even when it is not the host you typed. By default they go only to the host in the URL you gave: a card is the agent's own word, and a card naming another host would otherwise receive your credentials on every call, so with `--header` set the command fails and says so. Also lets `card verify` send them to a JWK Set on another host than the card's (without it the keys are still fetched, without the header, and a note goes to stderr). A card read from a file has no host, so a JWK Set URL given with one gets the header. |
| `--cacert <FILE>` | A PEM file of CA certificates to trust, in addition to Mozilla's roots and those `SSL_CERT_FILE` / `SSL_CERT_DIR` name. Repeatable. For a private CA, or a self-signed agent: pass its certificate, which trusts that certificate and nothing else it could sign. Reaches every binding, the card fetch and the JWK Set fetch. A file that is missing or holds no certificate is a usage error (exit 2). |
| `--client-cert <FILE>`, `--client-key <FILE>` | The client certificate chain and its private key (PEM), presented when the agent asks for one (mutual TLS). Give both. A key that is not the certificate's is a usage error (exit 2). The key is read once and never printed. (`--key` is `card sign`'s signing key.) |
| `--tenant <ID>` | Tenant for multi-tenant agents. Overrides the tenant the card advertises for the chosen interface. |
| `--grpc-plaintext` | Dial a bare `host:port` gRPC address without TLS. The default is the library's: TLS for every host except loopback. No effect on an address that carries a scheme. |
| `--no-capability-check` | Run `stream` even when the agent card does not set `capabilities.streaming` to `true`. By default, as `ClientBuilder::from_card` does (spec §3.3.4), the stream is refused before anything is sent. For an agent that streams without declaring it. No effect with `--binding`, which fetches no card. |

There is no `--insecure-http`. The client library accepts `http://` without
an opt-in (its HTTPS connector is `https_or_http`), and this tool does not add
or remove any policy of its own: TLS verification is the library's, with no way
to turn it off here. It trusts Mozilla's roots plus the certificates
`SSL_CERT_FILE` and `SSL_CERT_DIR` name, on every binding (gRPC too, since
0.16.0), so `SSL_CERT_FILE=/path/ca.pem a2a-rust-cli send https://internal-agent ...`
reaches an agent behind a private CA. `--cacert` adds more, and `--client-cert`
with `--client-key` presents a client certificate.

## Telemetry

With `OTEL_EXPORTER_OTLP_ENDPOINT` set, `a2a-rust-cli` exports each call's `CLIENT`
span and `rpc.client.call.duration` there through the SDK's `Telemetry`,
configured by the standard `OTEL_*` environment (service name `a2a-rust-cli` unless
`OTEL_SERVICE_NAME` says otherwise), and flushes before it exits. Unset, no
exporter is built and nothing is sent; warnings and errors still print on
standard error, but no startup line.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Success. |
| `1` | Protocol or transport error. An `error: …` line on stderr; when the agent answered with a structured error, the next line carries it as JSON, `{"error":{"code":…,"message":…}}`, so a script can read the code. The SDK's own log line for the same failure (`WARN a2a_protocol_client::transport::jsonrpc: JSON-RPC error response method="GetTask" code=-32001`) may come before them, because the CLI installs the SDK's subscriber (see *Telemetry*): read the last line, or the last two, and not the first. A network command prints nothing on stdout; an offline command still prints its report there. |
| `2` | Usage error: unknown flag or command, missing argument, a value that does not parse (`--timeout 0`, `--header` without `=`), reported by `clap`; or an `OTEL_*` setting the telemetry cannot use, reported in one `error:` line. No network is touched. |

## Transcript

Captured 2026-09-10 from a real run of the debug binary against
`examples/echo-agent` in server-only mode (`A2A_BIND_ADDR=127.0.0.1:3111
cargo run -p echo-agent`, which serves JSON-RPC and HTTP+JSON on one port and
a card advertising both) and `cargo run -p hello-agent` on port 3000. Each
command is followed by its exit code. Ids and timestamps are whatever the
agents generated. The 404 from `hello-agent` below is from before it published
a card (fixed the same day, see *What building it found*); discovery against
it now succeeds.

```console
$ a2a card http://127.0.0.1:3111
{
  "name": "Echo Agent",
  "description": "A simple echo agent that mirrors your input",
  "version": "1.0.0",
  "supportedInterfaces": [
    {
      "url": "http://127.0.0.1:3111",
      "protocolBinding": "JSONRPC",
      "protocolVersion": "1.0"
    },
    {
      "url": "http://127.0.0.1:3111",
      "protocolBinding": "HTTP+JSON",
      "protocolVersion": "1.0"
    }
  ],
  "defaultInputModes": [
    "text/plain"
  ],
  "defaultOutputModes": [
    "text/plain"
  ],
  "skills": [
    {
      "id": "echo",
      "name": "Echo",
      "description": "Echoes your message back as an artifact",
      "tags": [
        "echo",
        "demo"
      ]
    }
  ],
  "capabilities": {
    "streaming": true,
    "pushNotifications": true,
    "extendedAgentCard": true
  }
}
# exit 0

$ a2a send http://127.0.0.1:3111 "hello from the command line"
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
# exit 0

$ a2a send http://127.0.0.1:3111 "over rest" --binding rest
{
  "task": {
    "id": "2991a0d8-1b4b-4126-84e7-a708fe9bd45b",
    "contextId": "2990f2e5-258d-4061-8b05-6adb2983509e",
    "status": {
      "state": "TASK_STATE_COMPLETED"
    },
    "artifacts": [
      {
        "artifactId": "echo-artifact",
        "parts": [
          {
            "text": "Echo: over rest"
          }
        ]
      }
    ]
  }
}
# exit 0

$ a2a stream http://127.0.0.1:3111 "stream me"
{"task":{"id":"a84d8021-4b7c-40e7-a67c-e56301dd4dac","contextId":"28dcafba-39c9-460c-b06a-bf36066b40fa","status":{"state":"TASK_STATE_SUBMITTED","timestamp":"2026-09-10T10:32:47.429Z"}}}
{"statusUpdate":{"taskId":"a84d8021-4b7c-40e7-a67c-e56301dd4dac","contextId":"28dcafba-39c9-460c-b06a-bf36066b40fa","status":{"state":"TASK_STATE_WORKING"}}}
{"artifactUpdate":{"taskId":"a84d8021-4b7c-40e7-a67c-e56301dd4dac","contextId":"28dcafba-39c9-460c-b06a-bf36066b40fa","artifact":{"artifactId":"echo-artifact","parts":[{"text":"Echo: stream me"}]},"lastChunk":true}}
{"statusUpdate":{"taskId":"a84d8021-4b7c-40e7-a67c-e56301dd4dac","contextId":"28dcafba-39c9-460c-b06a-bf36066b40fa","status":{"state":"TASK_STATE_COMPLETED"}}}
# exit 0

$ a2a send http://127.0.0.1:3111 "slow:hold on" --no-wait
{
  "task": {
    "id": "6feac0e8-7bb5-425d-9db5-f6c529a88090",
    "contextId": "f09e695c-67c2-41c6-95c8-7f4ef3ee88af",
    "status": {
      "state": "TASK_STATE_SUBMITTED",
      "timestamp": "2026-09-10T10:32:47.441Z"
    }
  }
}
# exit 0

$ a2a task get http://127.0.0.1:3111 6feac0e8-7bb5-425d-9db5-f6c529a88090
{
  "id": "6feac0e8-7bb5-425d-9db5-f6c529a88090",
  "contextId": "f09e695c-67c2-41c6-95c8-7f4ef3ee88af",
  "status": {
    "state": "TASK_STATE_WORKING"
  },
  "history": [
    {
      "messageId": "4e2e85c1-5719-4b12-9ec4-f418a24de365",
      "role": "ROLE_USER",
      "parts": [
        {
          "text": "slow:hold on"
        }
      ]
    }
  ]
}
# exit 0

$ a2a task cancel http://127.0.0.1:3111 6feac0e8-7bb5-425d-9db5-f6c529a88090
{
  "id": "6feac0e8-7bb5-425d-9db5-f6c529a88090",
  "contextId": "f09e695c-67c2-41c6-95c8-7f4ef3ee88af",
  "status": {
    "state": "TASK_STATE_CANCELED",
    "timestamp": "2026-09-10T10:32:47.495Z"
  },
  "history": [
    {
      "messageId": "4e2e85c1-5719-4b12-9ec4-f418a24de365",
      "role": "ROLE_USER",
      "parts": [
        {
          "text": "slow:hold on"
        }
      ]
    }
  ]
}
# exit 0

$ a2a task list http://127.0.0.1:3111 --page-size 2
{
  "tasks": [
    {
      "id": "6feac0e8-7bb5-425d-9db5-f6c529a88090",
      "contextId": "f09e695c-67c2-41c6-95c8-7f4ef3ee88af",
      "status": {
        "state": "TASK_STATE_CANCELED",
        "timestamp": "2026-09-10T10:32:47.495Z"
      },
      "history": [
        {
          "messageId": "4e2e85c1-5719-4b12-9ec4-f418a24de365",
          "role": "ROLE_USER",
          "parts": [
            {
              "text": "slow:hold on"
            }
          ]
        }
      ]
    },
    {
      "id": "a84d8021-4b7c-40e7-a67c-e56301dd4dac",
      "contextId": "28dcafba-39c9-460c-b06a-bf36066b40fa",
      "status": {
        "state": "TASK_STATE_COMPLETED"
      },
      "history": [
        {
          "messageId": "fa8730ed-a2e7-4a0f-bd7d-cb00cb193dfe",
          "role": "ROLE_USER",
          "parts": [
            {
              "text": "stream me"
            }
          ]
        }
      ]
    }
  ],
  "nextPageToken": "1789036367429:11",
  "pageSize": 2,
  "totalSize": 4
}
# exit 0

$ a2a task get http://127.0.0.1:3111 no-such-task
error: protocol error: [-32001] Task not found: no-such-task
{"error":{"code":-32001,"data":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","domain":"a2a-protocol.org","reason":"TASK_NOT_FOUND"}],"message":"Task not found: no-such-task"}}
# exit 1

$ a2a send http://127.0.0.1:3000 Ada
error: could not fetch the agent card from http://127.0.0.1:3000: unexpected HTTP status 404: {"error":"agent card not configured"}
hint: pass --binding to skip discovery and use the URL directly
# exit 1

$ a2a send http://127.0.0.1:3000 Ada --binding jsonrpc
{
  "task": {
    "id": "a95b31a6-f448-4b6a-9b14-cf3dfe993ef7",
    "contextId": "0bded4a9-7e49-4750-90cb-6fbd1d4ac993",
    "status": {
      "state": "TASK_STATE_COMPLETED"
    },
    "artifacts": [
      {
        "artifactId": "greeting",
        "parts": [
          {
            "text": "Hello, Ada!"
          }
        ]
      }
    ]
  }
}
# exit 0

$ a2a card http://127.0.0.1:3111 --timeout 0
error: invalid value '0' for '--timeout <SECS>': 0 is not in 1..18446744073709551615

For more information, try '--help'.
# exit 2
```

## Tests

`cargo test -p a2a-cli` runs unit tests for the grammar, the header parser,
the binding choice and the terminal-event rule, and `tests/e2e/`, which
starts the SDK's own server in-process — a `RequestHandler` behind the
JSON-RPC and HTTP+JSON dispatchers on one ephemeral loopback port, the
routing `examples/echo-agent` uses in server-only mode — and runs the built
binary against it with `std::process::Command`, asserting exit codes and
parsing the JSON it prints. Covered: `card`, `send` (discovery, `--binding
rest`, `--binding jsonrpc`, `--context-id`), `stream`, `task get` (found and
not found), `task cancel` of a running task, `task list`, every usage-error
path, and an unreachable agent. `tests/offline.rs` runs the offline commands on
files: a card the binary signs verifies and a changed one does not, and an
exported audit chain verifies and an edited one does not.

gRPC and WebSocket are built into the binary and reachable with `--binding`,
but the integration test serves only the two HTTP bindings; the transcript
above exercises the same two.

## What building it found

This tool uses only the client crate's public surface, which makes it a check
of that surface from the outside. Three things it ran into, reported rather
than worked around, and all three closed in the 0.12 batch on 2026-09-10:

* ~~**`hello-agent` serves no agent card.**~~ It never called
  `with_agent_card`, so the JSON-RPC dispatcher answered `404 {"error":"agent
  card not configured"}` at the well-known path and the default (discovery)
  path of this tool failed against it; `--binding jsonrpc` was the way in.
  **Closed:** it publishes a card built with `AgentCard::new`, and a test
  resolves it. The transcript above still shows the `--binding` form, which
  remains the way to skip discovery on purpose.
* ~~**`resolve_agent_card` takes no headers.**~~ `--header` reached every
  method call through a `CallInterceptor`, but discovery had no such hook,
  and the fetch had its own fixed 30-second budget independent of
  `--timeout`. **Closed:** `resolve_agent_card_with_options` takes a
  `CardFetchOptions` with headers and a budget; `connect.rs` passes
  `--header` and `--timeout` through it, and so does `a2a card` (it did not until
  2026-11-01).
* ~~**The builder does not say which interface it chose.**~~ `ClientBuilder::
  from_card` picked one, but the choice was not readable, and gRPC and
  WebSocket need different constructors (`build_grpc`, a custom transport),
  so the tool re-implemented the preference rule to know which to call.
  **Closed:** `ClientBuilder::chosen_interface()`; the local copy of the
  rule is gone.
