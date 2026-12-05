<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# ADR 0058: The push outbox's quota is per tenant and in total, read from counts its triggers keep

**Date:** 2026-12-04
**Status:** Accepted (the owner's decision on R-004/R-005 of 2026-12-03, and
the owner's obligation of 2026-12-04 on register row X4-4: a hard global and
per-tenant bound, with handling for a recording that can never fit, ending
headroom under both, and no silent relaxation).
**Author:** Tom F.

---

## Context

The quota first built for X4-4 bounded each tenant's rows and bytes, read by
scanning the tenant's rows under a per-tenant advisory lock. It had no bound
across tenants, so many tenants each under their quota could fill the store.
It also admitted a recording of any size into a tenant that held nothing, so
that an event larger than the quota would wait for a drain rather than forever:
the bound could be exceeded by one recording, and the requirement was a hard
bound.

## Decision

1. **Two bounds, each with ending headroom.** `OutboxQuota` keeps a per-tenant
   bound and a total bound across every tenant (default 1 000 000 rows and
   2 GiB, `with_total`), each with headroom only a delivery that ends a turn
   may use (`with_ending_headroom`, `with_total_ending_headroom`). A row is
   admitted only when it fits under both.
2. **Counts, not scans.** The SQL stores read use from `a2a_push_outbox_usage`:
   one row per tenant (`t:tenant`) and, for the total, sixteen shard rows in
   PostgreSQL (`s:0` to `s:15`, by `hashtext(tenant) & 15`) or one row (`*`)
   in SQLite. Triggers on `a2a_push_outbox` keep them in the transaction that
   changes a row: statement-level insert and delete triggers with transition
   tables and a row-level update trigger in PostgreSQL, row triggers in SQLite,
   and a truncate trigger in PostgreSQL, which fires no delete trigger. A
   replica of an earlier release writes rows without knowing of the counts,
   and they are counted all the same. The table is created and filled from
   the rows there once, with writers locked out until that commits.
3. **One lock.** In PostgreSQL every recorder takes one transaction advisory
   lock before anything else in its transaction, in place of the per-tenant
   one: two tenants' recorders may not both read room for the total's last
   row. Taken first, so a recorder never waits for it while holding a count
   row's lock that its own delete took. SQLite's write lock already serializes
   recorders. The in-memory outbox counts its rows under its own mutex.
4. **A recording that can never fit is refused for good.** When a recording's
   own rows, with nothing else held, pass either bound, the store answers
   `outbox_oversized` (reason `PUSH_OUTBOX_OVERSIZED`) instead of
   `outbox_full`, and nothing of it is written. Waiting cannot help, so it is
   not tried again. Under `Profile::DurableProduction` the event is not stored,
   the run stops and the task is failed (`FailReason::PushOversized`, class
   budget exhausted); a blocking send is answered with the refusal. Otherwise
   its deliveries are sent once from memory. Both are counted `oversized`.

## Alternatives not taken

- **Scan every tenant's rows under one lock.** Exact and simple, but each
  recording would read the whole outbox, in time growing with the backlog the
  quota exists to bound.
- **Total as tenants times the per-tenant quota.** No bound at all when
  tenants are many.
- **Keep admitting an oversized recording into an empty tenant.** It exceeds
  the bound, which the decision asks to be hard.
- **One total row.** Every delivery's delete would update it, serializing
  deliveries across tenants; sixteen shards spread those updates while the
  advisory lock, not the row, serializes recorders.

## Consequences

- A recording costs a lock and one indexed read of at most seventeen rows,
  whatever the backlog. Deliveries' deletes update two count rows each.
- The defaults bound a runaway tenant and the store; they are not measured
  against a workload. A deployment holding more must raise them before
  upgrading.
- The byte bounds count stored event bodies, not what a row costs to hold.
  The in-memory outbox was measured on 2026-12-04 (a program outside the
  tree filling it through its public API, one process per size, 4 vCPUs at
  2.10 GHz, cargo's default release profile): about 1 360 bytes resident
  per row of a 93-byte status event, so its memory is bounded by its row
  bound, not by its byte bound; and a recording's time grows with what it
  holds (39 µs at 1 000 rows, 942-1 001 µs over five runs at 10 000, about
  3 ms at 30 000), its duplicate-id check and use being sums over its rows.
  It is not changed here; the SQL stores' read does not grow (their
  plans read the counts only).
- The quota holds once every replica runs this release; rows an earlier
  release writes are counted, but that release does not check the bound.
- A function body is replaced only by a later release's
  (`pg_schema::function_if_older`), so a database that ran a development
  build of this release keeps that build's trigger bodies; dropping the three
  `a2a_push_outbox_usage_*` functions with `CASCADE` and the counts table
  makes the next start install and fill them again.
