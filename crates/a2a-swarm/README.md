<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# a2a-swarm

Multi-agent swarm orchestration and fleet control plane for A2A: cascade cancellation, hop-shrinking budgets, durable leases, halts, fenced delegation journals, and fan-out groups.

Part of [a2a-rust](https://github.com/tomtom215/a2a-rust) — an independent Rust SDK for the Agent2Agent (A2A) protocol.
[crates.io](https://crates.io/crates/a2a-swarm) · [API Docs](https://docs.rs/a2a-swarm) · [Guide](https://a2a-rust.com/client/delegation.html)

## Installation

```toml
[dependencies]
a2a-swarm = "0.17"
```

*Preparing for first crates.io publication in `0.17`; from `main`, use `{ git = "https://github.com/tomtom215/a2a-rust" }`. Also re-exported at `a2a_protocol_sdk::swarm`.*

## Quick Start

```rust
use a2a_swarm::{HaltScope, InMemoryHaltStore, InMemoryLeaseStore};

fn main() {
    let _leases = InMemoryLeaseStore::new();
    let _halts = InMemoryHaltStore::new();
    let scope = HaltScope::root("acme", "job-1");
    assert_eq!(scope, HaltScope::root("acme", "job-1"));
}
```

## Modules

| Module | Purpose |
|---|---|
| `delegation` | Client-side `Delegation`, `DelegationGroup`, `LeaseGroup`, `RenewalWheel`, `CancellationDrain`, `SupervisorRecovery` |
| `lease` | `LeaseStore`, `InMemoryLeaseStore`, `SqliteLeaseStore` (`sqlite`), `PostgresLeaseStore` (`postgres`) |
| `halt` | `HaltStore`, `InMemoryHaltStore`, `SqliteHaltStore` (`sqlite`), `PostgresHaltStore` (`postgres`), `AdminControlPlane`, `AdminDispatcher` |
| `delegation_journal` | Fenced `SqliteDelegationJournal` (`sqlite`) and `PostgresDelegationJournal` (`postgres`) |
| `conformance` | Kill-switch and store conformance harness (`check_store`, `check_handlers`; `conformance` feature) |
| *(re-exports)* | `lineage`, `budget`, `cancel_cause`, `approval`, `steering`, `provenance`, `admin` wire extension schemas |

## Features

| Feature | Default | Purpose |
|---|---|---|
| `tracing` | Yes | Structured logging via `tracing` |
| `tls-rustls` | No | HTTPS / TLS support for client delegation calls and server hooks |
| `sqlite` | No | SQLite-backed lease, halt, and fenced delegation journal stores (links SQLite driver only) |
| `postgres` | No | PostgreSQL-backed lease, halt, and fenced delegation journal stores (links PostgreSQL driver only) |
| `conformance` | No | Kill-switch and durable-store conformance test harness |

## License

Apache-2.0 — see [LICENSE](https://github.com/tomtom215/a2a-rust/blob/main/LICENSE).
