<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# a2a-protocol-extensions

Optional `a2a-rust.com` A2A control-plane extension schemas built on `a2a-protocol-types`.

Part of [a2a-rust](https://github.com/tomtom215/a2a-rust) — an independent Rust SDK for the Agent2Agent (A2A) protocol.
[crates.io](https://crates.io/crates/a2a-protocol-extensions) · [API Docs](https://docs.rs/a2a-protocol-extensions) · [Guide](https://a2a-rust.com/reference/swarm-extensions.html)

## Installation

```toml
[dependencies]
a2a-protocol-extensions = "0.17"
a2a-protocol-types = "0.17"
```

*Preparing for first crates.io publication in `0.17`; from `main`, use `{ git = "https://github.com/tomtom215/a2a-rust" }`.*

## Quick Start

```rust
use a2a_protocol_extensions::idempotency::{declares_extension, key_of, set_key};
use a2a_protocol_types::Message;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut msg = Message::user_text("msg-1", "Run nightly report");
    set_key(&mut msg, "8f14e45fceea167a5a36dedd4bea2543")?;

    assert!(declares_extension(&msg));
    assert_eq!(key_of(&msg)?, Some("8f14e45fceea167a5a36dedd4bea2543"));
    Ok(())
}
```

## Modules

| Module | Purpose |
|---|---|
| `acceptance` | Structured refusal classification and `is_not_accepted` |
| `admin` | Authenticated admin control-plane DTOs (`/admin/v1/halts`, `/admin/v1/leases`) |
| `approval` | Human-in-the-loop approval requests, decisions, and canonical action digests (`signing`) |
| `audit` | Tamper-evident hash-chained audit records and signed checkpoints (`audit` / `audit-ring`) |
| `budget` | Multi-meter delegation budgets and hop-shrinking handles |
| `cancel_cause` | Structured cancellation causes |
| `delegation_journal` | Durable supervisor delegation ledger schemas |
| `failure` | Retryable/non-retryable `FailureClass` and `TaskFailureExt` |
| `halt` | Operator halt error details and predicates |
| `idempotency` | Client idempotency keys and server refusal details |
| `lease` | Cooperative task work leases |
| `lineage` | Delegation ancestry and call trees |
| `provenance` | AI-generated content provenance marks and JWS signatures (`signing`) |
| `steering` | In-flight task steering messages |
| `prelude` | Convenience re-exports (`FailureClass`, `TaskFailureExt`) |

## Features

| Feature | Default | Purpose |
|---|---|---|
| `crypto-aws-lc-rs` | No | `aws-lc-rs` cryptographic backend |
| `crypto-ring` | No | Opt-in `ring` fallback cryptographic backend |
| `signing` | No | `approval::action_digest` and `provenance` JWS signing/verification (`aws-lc-rs`) |
| `signing-ring` | No | Same signing helpers backed by `ring` (`crypto-ring`) |
| `audit` | No | Enables the `audit` module (implies `signing`) |
| `audit-ring` | No | Enables the `audit` module backed by `ring` (implies `signing-ring`) |

## License

Apache-2.0 — see [LICENSE](https://github.com/tomtom215/a2a-rust/blob/main/LICENSE).
