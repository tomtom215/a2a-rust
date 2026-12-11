<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# `a2a-protocol-extensions`

Optional `a2a-rust.com` A2A control-plane extensions built on top of the pure
wire types in `a2a-protocol-types`:

- `acceptance` — refusal classification and structured rejection details
- `approval` — human-in-the-loop approval requests, decisions, and action digests
- `audit` (`audit` feature) — tamper-evident SHA-256 hash chains and signed checkpoints
- `budget` — multi-meter delegation budgets and handles
- `cancel_cause` — structured cancellation causes
- `delegation_journal` — durable supervisor delegation records
- `failure` — retryable/non-retryable `FailureClass` and `TaskFailureExt`
- `halt` — operator halt error details and checks
- `idempotency` — client idempotency keys and refusal details
- `lease` — cooperative work leases
- `lineage` — delegation ancestry and call trees
- `provenance` — AI-generated content provenance marks and JWS signatures
- `steering` — in-flight task steering messages

## Features

| Feature | Description |
|---|---|
| `signing` | Enables `approval::action_digest` and `provenance` JWS signing/verification. |
| `audit` | Enables the `audit` module (implies `signing`). |
