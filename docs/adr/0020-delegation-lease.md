<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# ADR 0020: A lease stops the children of a parent that went quiet

**Date:** 2026-10-18
**Status:** Accepted
**Author:** Tom F.

---

## Context

`a2a_protocol_client::delegation` cancels a child task when its parent
cancels, loses the child's stream, or drops the handle. It cannot cover a
parent that crashes, hangs, or is partitioned away: the handle dies with the
parent. `docs/swarm-orchestration.md` called this G1-B and recommended a
lease. The control map's ASI08 row (OWASP Agentic Security, "Cascading
Failures") was `partial` for this one gap: "a parent that crashes leaves its
children running".

A2A v1.0.1 has no lease, and `GetTask` carries no metadata. Any lease is
therefore an extension in the style of the idempotency, failure-class and
approval extensions.

## Options

1. **Renew by holding a stream.** A child stays alive while some
   subscription to it is open. That needs no new call, but the
   subscription can land on a different replica from the executor, and an
   SSE disconnect is detected only on the next write. Neither gives a
   bound.
2. **Renew with an explicit call, the deadline held where the executor
   runs.** Simple, but behind a load balancer a renewal landing on another
   replica never reaches the executor's. That would stop a child whose
   parent is alive, which is worse than no lease.
3. **Renew with an explicit call, the deadline held in a shared store.**
   Any replica records a renewal, and the executor's replica reads the
   deadline. It costs a store write per renewal and a store read per check.

## Decision

Option 3.

- **Grant.** A message carries `{"ttlMs": n}` in `Message.metadata` under
  `a2a-rust.com/lease`, and `https://a2a-rust.com/extensions/lease/v1` in
  `Message.extensions` (`a2a_protocol_types::lease::Lease`). A server with
  a `LeaseStore` (`RequestHandlerBuilder::with_lease_store`) declares the
  extension on its card. It refuses a grant outside 1 s
  (`MIN_LEASE_TTL`) to `with_max_lease_ttl` (default one hour) before any
  work, refuses the send if the grant cannot be stored, and stores the time
  to live and a deadline per tenant and task.
- **Renewal.** A `GetTask` of the task whose request activates the
  extension (`A2A-Extensions`) moves the deadline to now plus the time to
  live, after the read succeeds, so only a caller allowed to read the task
  can renew it. A plain read renews nothing, so a dashboard polling tasks
  cannot keep an orphan alive. `A2aClient::renew_lease` sends that request,
  keeping any extensions the client already asks for.
- **Lapse.** The replica running the turn checks the deadline every quarter
  of the time to live, at most once a second. Past the deadline it stops
  the turn as a halt does, and the task ends `canceled`. A turn that ends
  terminal releases the lease. One that ends parked keeps it for the turn
  that continues the task, whose grant replaces it.
- **Store outage.** A store that cannot be read counts as a live parent. A
  database blip must not cancel every leased child. The child then runs
  until the store answers or its own executor timeout ends it.
- **Client.** `Delegation::start_leased` attaches the grant and renews
  every third of the time to live until the handle settles, is cancelled,
  detached or dropped.
- **Stores.** `InMemoryLeaseStore` for one process, `PostgresLeaseStore`
  for replicas (`a2a_leases`, keyed by tenant and task).

## Consequences

- A child of a parent that went quiet stops within about one time to live
  plus one check. `delegation_lease_tests.rs` measures that against a real
  server, with a parent that detaches as a crashed one would, and checks
  that a live parent keeps its child running past three times the TTL.
- Over WebSocket, `A2A-Extensions` is sent only with the upgrade.
  `renew_lease` renews only on a connection that asked for the extension.
  The client docs say so.
- What stays open on ASI08: a peer that does not implement the extension
  ignores the grant, and its children run as before. Leases are opt-in on
  both sides. G5 (deadline and budget propagation) is not built. *(Built
  since: ADR 0023, 2026-10-21. Note added 2026-11-25.)*
- Tests: the store contract (in-memory and PostgreSQL), ten handler tests
  (lapse, renewal on two replicas, a plain read not renewing, bounds, a
  malformed grant, no store, an unreadable store, a refused grant,
  release, the card), three client end-to-end tests, and the types
  round-trip.

## Amendment, 2026-11-26, revised 2026-11-27: a parked child's lease is read by the reaper (COR-08)

The decision's *Lapse* bullet let a turn that ends parked keep its lease for
the turn that continues the task. Nothing then read that deadline: the watcher
reads only the leases of running turns, so a child parked at `input-required`
or `auth-required` whose parent died stayed parked until ADR 0056's opt-in
expiry or for ever (E03 R8). The first version of this amendment was reviewed
before release (2026-11-27, register X2-8 to X2-11) and is replaced by what
follows; the code is `handler/claims/reaper/lapsed.rs`.

- **Who acts.** The claim reaper's parked pass, on every replica with turn
  claims, every claim time to live, on a loop of its own so that a slow hook
  delays neither the abandoned-task pass nor the completion of endings. It
  starts with the handler when a runtime is running, and from the readiness
  probe otherwise.
- **Every lapsed lease is read.** `LeaseStore::lapsed_leases` lists them a
  page at a time, the most recently lapsed first, then by tenant and task
  (`after` resumes after a lease). A pass reads the first page and, while it
  is full, the page after where the last pass stopped, so no number of rows
  it cannot act on hides another. Both SQL stores index the list's order. A
  row is deleted only by a pass that has read its task and found it finished
  or gone, and only once it lapsed more than an hour ago; the bulk
  `LeaseStore::sweep` is no longer called (it deleted the lease of a parked
  task no pass had reached).
- **Ownership.** The pass takes the task's turn claim and holds it as a turn
  does: renewed while held, and, once it is taken over or goes unproven for
  four fifths of its time to live, the pass stops and writes nothing more.
  Its writes are fenced by the claim. No timing margin stands in for this.
- **The commit point.** Under the claim, a parked task's lease is expired at
  the deadline the list showed (`LeaseStore::expire`, one conditional
  statement on the SQL stores). A renewal before it moved the deadline, and
  the pass leaves the task; a renewal after it is refused (`renew` answers
  `false`), so it does not report a lease the child no longer has. A grant
  moves the deadline and so voids the mark: a continuation, which needs the
  claim the pass holds, renews the child only by being the next turn. The
  mark is tied to the deadline it expired, so a 0.16.0 replica's renewal,
  which does not know it, voids it too.
- **How it ends.** As `CancelTask` ends a task no turn runs: the executor's
  `cancel` hook (for at most `HOOK_BUDGET` claim times to live; one that fails or hangs
  does not keep the task parked); the status `canceled` with the cause
  `lease-lapsed`; the ending in the log, the audit chain and the webhooks.
  Then the lease and the claim are released. A page's tasks are ended
  `CONCURRENCY` at a time.
- **External effects.** The SDK does not run the hook once. While the claim
  holds, no other replica runs it; a replica that dies or loses the claim
  after the hook began and before the status was stored leaves the lease
  expired and the task parked, and the next pass runs the hook again. A hook
  must be idempotent.
- **What is kept.** A lease whose ending is not done (claimed elsewhere, a
  failed read or write, ownership lost) stays for a later pass. A lapsed lease
  of a finished or missing task is kept for an hour, so an operator still
  finds it after an incident.
- **The key, and the upgrade.** A lease is kept under the task's partition
  (the tenant, and the caller when callers are isolated), the scope of its
  turn claim. It was the tenant alone. Nothing in a lease granted before says
  which caller's partition its task is in, and no request now asks for it by
  its old key, so it is not migrated by guesswork (a task id's uniqueness is
  not an authorization). `PostgresLeaseStore` marks the rows it grants
  (`key_version`); its migration adds the column in place, and
  `LeaseStore::pre_partition_leases` counts the unmarked rows. On a handler
  that isolates callers, `readiness()` answers `pre_partition_leases` while
  any remain: drain leased delegations before upgrading (let them finish or
  cancel them; the count must be zero). A rolling upgrade under caller
  isolation with live leases is not supported, and readiness enforces that.
  A handler that shares tasks across callers keys leases as before. A pass
  that finds such a lease, lapsed, with no task to read keeps it and reports
  the lease event `unresolved`. A store of your own answers `None` by default:
  it is not checked, and the handler says so once.
- **Not covered.** A handler without turn claims has no reaper, and a parked
  child there still waits for its parent, `CancelTask` or ADR 0056's expiry.
  Root halts passed parked tasks by (register X2-7) until 2026-11-28; the
  halted pass ends them through this ending (ADR 0034, amendment of that date).
- **Tests.** `handler/claims/reaper/lapsed_tests/` (the walk, the commit point
  and its races, ownership loss, two replicas over real SQLite and PostgreSQL
  task, claim and lease stores, an interrupted pass), `store/lease/tests/`
  (the paging, expiry and batched-read contract on every store, and a 0.16.0
  PostgreSQL table migrated in place), `handler/lease/upgrade_tests.rs`
  (readiness and the reaper's start) and `handler/lease/parked_tests.rs` (end
  to end on the in-memory, SQLite and PostgreSQL lease stores).

## Amendment, 2026-11-28: what the drain enforces, verified (R5)

The 2026-11-27 amendment chose an enforced drain over a migration. Checked
against the code and tests on 2026-11-28:

- *Readiness and direct admission.* `readiness()` refuses traffic while
  `pre_partition_leases()` counts any row, on every probe, so a 0.16.0
  replica granting one after the new fleet is ready makes the new replicas
  unready again
  (`upgrade_tests::a_ready_replica_turns_unready_when_a_pre_partition_lease_appears`). A request that reaches a
  new replica directly was still served (a leased send is refused since the
  amendment of 2026-11-29). Until this amendment a renewal it
  could not apply (no live lease under the caller's partition) was answered
  as renewed; a renewal that asks for the lease alone is now refused instead
  (`renewal_only_tests::a_renewal_only_read_that_renews_nothing_is_refused`,
  which fails before), and the client's renewal loop treats the refusal as a
  missed renewal and tries again at its next tick. A read that asked for
  more is answered, and the miss is logged.
- *Tasks during the transition.* A turn running on a 0.16.0 replica is
  watched there, by the key that replica granted. A parked task whose
  tenant-only lease lapses is not cancelled by a new replica's reaper on a
  handler that isolates callers: the row is kept and reported
  (`UNRESOLVED`).
- *Schema and behaviour.* The PostgreSQL table gains `key_version` in place,
  so a 0.16.0 replica can still read and write it: the schema is compatible.
  The behaviour is not: the two versions key a lease differently, and that
  is what the drain is for.
- *Not supported, and enforced only as above:* a fleet that mixes 0.16.0 and
  later replicas while leased delegations are live under caller isolation.
  Rolling back to 0.16.0 after the new release granted leases is not
  tested: a 0.16.0 replica does not read a partition-keyed lease.

## Amendment, 2026-11-29: direct admission, and draining what is left (X2-27)

- *Direct admission is refused.* While `pre_partition_leases()` counts a row
  on a handler that isolates callers, a send that asks for a lease is
  refused before any work (`RequestHandler::refuse_grant_before_the_drain`,
  called beside the halt refusal in the send path): `ServerError::Overloaded`,
  so a retry hint and the `NOT_ACCEPTED` mark on every binding, and the
  parent may refund and send again. Readiness already refused traffic; a
  request that bypassed it was granted under the new keying while a 0.16.0
  replica, which reads no such lease, might still be running. A send without
  a lease, and a renewal, are not refused (a renewal that renews nothing is
  refused since 2026-11-28). The count is one indexed read
  (`a2a_leases (tenant) WHERE key_version IS NULL`) per leased send. This
  decision was taken under the outside review's R5 directive ("direct
  requests bypassing readiness"); the maintainer may reverse it.
- *An interrupted upgrade, tested.* `lease::upgrade_postgres_tests`: on
  PostgreSQL, a ready replica; a 0.16.0 replica's grant, written with the
  four columns 0.16.0 names; the replica unready, a leased send refused with
  nothing stored, an unleased send served; the row drained; ready, and
  granting again. The test fails with the refusal removed (the leased send is
  served).
- *Draining a row the reaper reports `UNRESOLVED`* (a lapsed tenant-only
  lease whose task it cannot find, because the task's caller is not in the
  row):
  1. Stop or upgrade every 0.16.0 replica first: they are what grant such
     rows, and one still running can add another.
  2. List them: `SELECT tenant, task_id, deadline_ms, expired_deadline_ms
     FROM a2a_leases WHERE key_version IS NULL ORDER BY tenant, task_id`.
  3. A row whose `deadline_ms` is in the future is a parent still renewing
     through a 0.16.0 replica; once those are stopped it lapses within its
     time to live. Wait for it.
  4. For a lapsed row, the task is in one of the tenant's caller
     partitions. Find it as its caller (`GetTask` with that caller's
     credentials, or the task store's own rows for that task id). If it is
     parked (`input-required`, `auth-required`) and its parent is gone,
     cancel it as that caller (`CancelTask`, which runs the executor's
     `cancel` hook); if it has ended, or is not found, nothing is owed.
  5. Delete the row: `DELETE FROM a2a_leases WHERE key_version IS NULL AND
     tenant = $1 AND task_id = $2`.
  6. When the count is zero, readiness answers ready and leased sends are
     granted again.
- *Still not supported:* a rollback to 0.16.0 after this release granted
  leases (a 0.16.0 replica reads no partition-keyed lease). Untested, and
  unsupported unless the maintainer decides otherwise.


## Amendment, 2026-11-29: a grant has a generation, and a turn releases only its own (ENG07-D8)

*Approved by the maintainer 2026-11-29.* A lease is keyed by (partition, task) alone, and a turn released
it by that key when it ended. A turn whose claim had lapsed, or had been taken over, could therefore delete
the lease the replica that took the task over had just been granted: the new turn would run unwatched, and
a parked continuation would have no deadline. The ownership flag added earlier that day
(`ExecutorTurn::owns_task`) stops a turn that knows it lost its task, but not one that has not yet noticed.

So every grant now has a **generation**, raised by the store in the statement that grants
(`LeaseStore::grant_fenced`), and a turn's end deletes the lease only while it is still that grant
(`release_fenced`, one conditional `DELETE`). The store decides; no notification, flag or read before the
write is relied on. A renewal keeps the generation. `expire` was already a compare-and-set on the deadline
it lapsed at, and the reaper's other releases come after the task is stored terminal, when no turn can be
granted a lease of it.

- **SQLite:** a `generation` column (default 0) and a one-row counter, `a2a_lease_generation`, raised in
  the grant's transaction. **PostgreSQL:** the column and a sequence, `a2a_lease_generation`, its next
  value taken in the grant's single statement. On both a key released and granted again never repeats a
  generation, and no grant of this release gives 0, which every existing row reads.
- **Migration:** each step is one statement (`ADD COLUMN`, `CREATE ... IF NOT EXISTS`); interrupted, the
  next open completes it, and two processes migrating at once both succeed (SQLite's `ALTER` that loses is
  taken as success once the column is there; PostgreSQL's run under the crate's schema lock).
- **Mixed versions (a limitation):** a replica of the release before names its columns and leaves the
  generation as it was, so during a rolling upgrade a takeover by an old replica is not fenced: a turn of
  this release still holding the earlier generation releases that replica's grant. Pinned by a test, not
  hidden. Finish the rollout before relying on it.
- **Rollback:** the release before's statements work on the migrated table (tested); it ignores the column
  and the counter, and releases by key as it always did.
- `Profile::Production` refuses a lease store whose `fences_grants()` is `false` (the trait's default); the
  three stores this crate ships answer `true`. A store of your own keeps working outside that profile,
  releasing by key as before.

Evidence: `store::lease::tests::generation` (the contract, every store including PostgreSQL: the old
owner's release after the new grant deletes nothing), `generation_upgrade` (both stores: existing rows,
an interrupted migration, two processes, the old release's statements),
`handler::lease::watch_tests::a_turn_ending_after_an_unnoticed_takeover_releases_nothing` (failing before:
the new owner's grant was released), and the profile's refusal in `builder::capability_tests`.
