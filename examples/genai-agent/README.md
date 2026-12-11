<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Genai Agent — LLM-Powered A2A Agent

Wraps the [genai](https://crates.io/crates/genai) multi-provider LLM client
behind the A2A protocol. Incoming A2A messages are forwarded to the LLM, and
the response is returned as an A2A artifact.

## Supported LLM providers

| Provider | Model name example (check the provider for current names) | Env var |
|----------|--------------|---------|
| OpenAI | `gpt-4o`, `gpt-4o-mini` | `OPENAI_API_KEY` |
| Anthropic | `claude-sonnet-4-20250514` | `ANTHROPIC_API_KEY` |
| Google Gemini | `gemini-1.5-flash` | `GEMINI_API_KEY` |
| Ollama / any local server on `:11434` | any other model name | (local, no key) |
| Groq | `llama3-70b-8192` | `GROQ_API_KEY` |
| Cohere | `command-r-plus` | `COHERE_API_KEY` |

Model names that don't match a hosted provider's prefix go to the
OpenAI-compatible API at `http://localhost:11434/v1/`, which llama.cpp's
`llama-server`, vLLM and Ollama all serve (`src/local_model.rs`). genai on
its own would send them to its Ollama adapter, which calls Ollama's native
`/api/chat`; llama-server answers that `404`.

## Running

`GENAI_MODEL` picks the model and, through its name, the provider. It
defaults to `qwen3.5:0.8b`, a local model.

```bash
# Hosted provider:
export OPENAI_API_KEY=sk-...
GENAI_MODEL=gpt-4o-mini cargo run --manifest-path examples/genai-agent/Cargo.toml

# Fully local, no API key — verified with llama.cpp's llama-server:
curl -L -o model.gguf \
  'https://huggingface.co/ggml-org/Qwen3.5-0.8B-GGUF/resolve/main/Qwen3.5-0.8B-Q4_0.gguf'
llama-server -m model.gguf --port 11434 --alias qwen3.5:0.8b \
  -c 8192 --reasoning off &   # direct answers, no thinking preamble; 8K context bounds memory
GENAI_MODEL=qwen3.5:0.8b cargo run --manifest-path examples/genai-agent/Cargo.toml
```

### vLLM

vLLM serves the same OpenAI-compatible API, from the unquantized weights
rather than a GGUF. Use it when you want throughput or a GPU; llama.cpp is the
lighter option for a laptop CPU.

```bash
pip install vllm
vllm serve Qwen/Qwen3.5-0.8B --port 11434 --served-model-name qwen3.5:0.8b
```

`--served-model-name` matters: the examples send the model name in the request
body, and vLLM rejects a name it was not started with. Setting it to the same
string llama.cpp's `--alias` uses means the same env var works against either
server, which is the point of both being OpenAI-compatible.

(Ollama works too: `ollama pull qwen3.5:0.8b`, then
`GENAI_MODEL=qwen3.5:0.8b cargo run --manifest-path examples/genai-agent/Cargo.toml`.)

### Two modes

**The default run checks itself and exits.** It serves all four bindings on
random loopback ports, says whether a model answered (`LLM leg: EXERCISED` or
`LLM leg: NOT EXERCISED`), drives every A2A method over every binding, prints
the coverage matrix, and exits `0` when all 44 cells ran, `1` when a call
failed, or `2` when a cell never ran. With no model reachable, each task
completes with a labelled mechanical answer, so the protocol surface is
measured either way.

**Server mode** starts when `A2A_BIND_ADDR` is set, and serves until Ctrl+C.
It is the deployment shape. An unreachable model fails the task
(`TASK_STATE_FAILED`) unless `A2A_ALLOW_FALLBACK=1`, and the webhook SSRF guard
is **on by default**: a push-notification URL that resolves to a loopback, private, or
link-local address is rejected. For local testing where the webhook itself
lives on localhost, set `A2A_ALLOW_PRIVATE_WEBHOOKS=1` to permit them; the
active posture is printed at startup.

Server mode serves JSON-RPC on `A2A_BIND_ADDR`; to expose the other bindings on
the same handler, set `A2A_GRPC_ADDR` and/or `A2A_WS_ADDR` (e.g.
`A2A_GRPC_ADDR=127.0.0.1:8081 A2A_WS_ADDR=127.0.0.1:8082`). Each is printed at
startup when set. `echo-agent` names the same two variables
`A2A_GRPC_BIND_ADDR` and `A2A_WS_BIND_ADDR`.

### Server-mode environment

| Variable | Effect |
|---|---|
| `A2A_BIND_ADDR` | Serve JSON-RPC here, until Ctrl+C |
| `A2A_PUBLIC_URL` | The URL the agent card advertises, for callers elsewhere (a container, a proxy). Unset, the card names the bound address, and `http://localhost:<port>` for `0.0.0.0` or `[::]`; until 0.16.0 it named `0.0.0.0`, which a client dials as its own loopback (audit NEW-a-l-5) |
| `A2A_GRPC_ADDR`, `A2A_WS_ADDR` | Also serve gRPC, WebSocket |
| `A2A_ALLOW_PRIVATE_WEBHOOKS=1` | Permit push-notification URLs on loopback, private or link-local addresses |
| `A2A_ALLOW_FALLBACK=1` | Complete a task with a labelled mechanical answer when no model is reachable, instead of failing it |
| `A2A_MAX_CONCURRENT_TASKS` | Cap on tasks a tenant runs at once; a request past it is refused with `Overloaded` |
| `A2A_BEARER_TOKEN` | Require `Authorization: Bearer <token>` |
| `A2A_API_KEY` | Require `x-api-key: <key>` |
| `A2A_JWT_HS256_SECRET` | Require an HS256 JWT. The value is a random key in base64, at least 32 bytes once decoded: make one with `openssl rand -base64 32`. A typed passphrase is refused at startup. `A2A_JWT_ISS` and `A2A_JWT_AUD` add issuer and audience checks; each unset one is not checked, and the agent says so at startup |

Set one authentication scheme: each adds an interceptor, and they compose with
AND. The plain agent card stays public.

## How it works

```
A2A Client ──→ A2A Server (JSON-RPC)
                    │
                    ▼
              GenaiAgentExecutor
                    │
              1. Extract user text (no text part → TASK_STATE_FAILED, InvalidParams)
              2. Transition to Working
              3. Call genai::Client for LLM completion
              4. Success → artifact "llm-response" + TASK_STATE_COMPLETED
                 LLM error → TASK_STATE_FAILED (server mode)
                           → a labelled fallback answer (default run, or
                             A2A_ALLOW_FALLBACK=1)
```

In server mode without `A2A_ALLOW_FALLBACK`, errors surface through the task
state, never disguised as successful artifacts, so clients can trust
`status.state`.

## Key integration point

`GenaiAgentExecutor` implements `AgentExecutor` — the only trait needed to
bridge any LLM library with A2A:

```rust
impl AgentExecutor for GenaiAgentExecutor {
    fn execute<'a>(
        &'a self,
        ctx: &'a RequestContext,          // incoming A2A message
        queue: &'a dyn EventQueueWriter,  // emit status + artifacts
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        // Extract text → call LLM → emit artifact → done
        // Returning Err(...) marks the task TASK_STATE_FAILED.
    }
}
```

## Testing

In server mode, with `A2A_BIND_ADDR=127.0.0.1:8080`:

```bash
# Agent discovery
curl http://127.0.0.1:8080/.well-known/agent-card.json

# Send a message
curl -X POST http://127.0.0.1:8080 -H 'Content-Type: application/json' -H 'A2A-Version: 1.0' -d '{
  "jsonrpc": "2.0", "id": 1, "method": "SendMessage",
  "params": {"message": {"messageId": "m1", "role": "ROLE_USER",
             "parts": [{"text": "What is 2+2?"}]}}
}'

# Full conformance suite — 21/21 graded, 1 N/A on this binding, gated by
# tck.yml's tck-example-agents job. The command below reproduces it locally.
cargo run -p a2a-tck -- --url http://127.0.0.1:8080 --binding jsonrpc
```

## Prerequisites

- Rust 1.94+ (MSRV)
- An API key for a hosted provider, **or** any local OpenAI-compatible
  server on port 11434 (llama-server, Ollama)

## License

Apache-2.0
