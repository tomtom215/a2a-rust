<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# a2a-audit

Tamper-evident per-tenant hash-chained audit trail, encrypted disk WAL spooling, privacy crypto-shredding, signed checkpoints, and GDPR Art. 15 / 17 / 20 data-subject controller for A2A agents.

Part of [a2a-rust](https://github.com/tomtom215/a2a-rust) — an independent Rust SDK for the Agent2Agent (A2A) protocol.
[crates.io](https://crates.io/crates/a2a-audit) · [API Docs](https://docs.rs/a2a-audit) · [Guide](https://a2a-rust.com/deployment/audit.html)

## Installation

```toml
[dependencies]
a2a-audit = "0.17"
a2a-protocol-server = "0.17"
```

*Preparing for first crates.io publication in `0.17`; from `main`, use `{ git = "https://github.com/tomtom215/a2a-rust" }`. Also re-exported via `a2a-protocol-sdk` (`audit` or `audit-ring` feature).*

## Quick Start

```rust
use std::sync::Arc;

use a2a_audit::{AuditLog, AuditPlugin, InMemoryAuditStore};
use a2a_protocol_server::Plugin;

fn main() {
    let store = Arc::new(InMemoryAuditStore::new());
    let log = Arc::new(AuditLog::new(store).require_record(true));
    let plugin = AuditPlugin::new(Arc::clone(&log));
    assert_eq!(plugin.name(), "a2a-audit");
}
```

## Modules

| Module | Purpose |
|---|---|
| `audit` | `AuditLog`, `AuditStore`, `InMemoryAuditStore`, `SqliteAuditStore` (`sqlite`), `PostgresAuditStore` (`postgres`), `AuditWalSpool`, `AuditPrivacy` (`encryption`), `AuditRetention`, `LegalHold` |
| `gdpr` | Unified `CallerDataController`, `CallerDataExport`, `CallerErasureReport`, and `CallerStepJournal` |
| *(crate root)* | `AuditPlugin` implementing `a2a_protocol_server::Plugin` |

## Features

| Feature | Default | Purpose |
|---|---|---|
| `crypto-aws-lc-rs` | Yes | Default `aws-lc-rs` cryptographic backend (SHA-256 / SHA-384, HMAC, HKDF, AEAD) |
| `tracing` | Yes | Structured logging via `tracing` |
| `crypto-ring` | No | Opt-in `ring` fallback cryptographic backend (zero `aws-lc-rs` dependency) |
| `signing` | No | Signed checkpoint helpers (classical + RFC 9964 `ML-DSA` + async KMS) |
| `encryption` | No | Subject crypto-shredding (`AuditPrivacy`) and encrypted disk WAL (`AuditWalSpool::open_encrypted`) |
| `sqlite` | No | SQLite-backed `SqliteAuditStore` (links SQLite driver only) |
| `postgres` | No | PostgreSQL-backed `PostgresAuditStore` (links PostgreSQL driver only) |

## License

Apache-2.0 — see [LICENSE](https://github.com/tomtom215/a2a-rust/blob/main/LICENSE).
