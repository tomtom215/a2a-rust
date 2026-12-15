# `a2a-audit`

Tamper-evident per-tenant hash-chained audit trail, encrypted disk WAL spooling, privacy crypto-shredding, signed checkpoints (classical and RFC 9964 ML-DSA / async KMS), and unified GDPR Art. 15 / 17 / 20 data-subject controller for A2A servers.

## Features

- `crypto-aws-lc-rs` (default) / `crypto-ring`
- `encryption` — subject crypto-shredding (`AuditPrivacy`) and encrypted disk WAL spooling (`AuditWalSpool::open_encrypted`)
- `sqlite` / `postgres` — persistent audit stores with strict SQL driver isolation
- `signing` — checkpoint verification & KMS signing integration

## Example

```rust
use std::sync::Arc;
use a2a_audit::{AuditLog, AuditPlugin, InMemoryAuditStore};
use a2a_protocol_server::Plugin;

let store = Arc::new(InMemoryAuditStore::new());
let log = Arc::new(AuditLog::new(store).require_record(true));
let plugin = AuditPlugin::new(Arc::clone(&log));
assert_eq!(plugin.name(), "a2a-audit");
```
