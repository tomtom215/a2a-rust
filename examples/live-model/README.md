<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# live-model

Exercises the SDK end to end against a live OpenAI-compatible model: streamed tool loop across all four bindings, signed cards, provenance refusal, idempotency, budgets, delegation, halt, and two-approver quorum.

## Run

```bash
LIVE_BASE_URL=http://127.0.0.1:8080/v1 cargo run --release -p live-model
```

## Key Environment

- `LIVE_BASE_URL` (default `http://127.0.0.1:8080/v1`), `LIVE_MODEL`, `LIVE_THINKING`, `LIVE_MODEL_TIMEOUT_SECS`, `LIVE_EXTRA_BODY`, `OTEL_EXPORTER_OTLP_ENDPOINT`.

Full walkthrough: [Live Model](https://a2a-rust.com/examples/live-model.html).
