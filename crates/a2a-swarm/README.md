# `a2a-swarm`

Multi-agent swarm orchestration and fleet control plane for A2A agents:

- **Client-side delegation & fan-out:** `Delegation`, `DelegationGroup`, `LeaseGroup`, `RenewalWheel`, `CancellationDrain`, `SupervisorRecovery`.
- **Control-plane extensions:** `lineage`, `budget` (hop-shrinking deadlines & meters), `lease`, `halt`, `cancel_cause`, `steering`, `approval`, `provenance`.
- **Durable multi-replica fleet stores:** `SqliteLeaseStore` / `PostgresLeaseStore`, `SqliteHaltStore` / `PostgresHaltStore`, and fenced `SqliteDelegationJournal` / `PostgresDelegationJournal`.
- **Kill-switch conformance harness** (`conformance` feature): `check_store` and `check_handlers`.

## Example

```rust
use a2a_swarm::{HaltScope, InMemoryHaltStore, InMemoryLeaseStore};

let leases = InMemoryLeaseStore::new();
let halts = InMemoryHaltStore::new();
let scope = HaltScope::root("acme", "job-1");
assert_eq!(scope, HaltScope::root("acme", "job-1"));
let _ = (leases, halts);
```
