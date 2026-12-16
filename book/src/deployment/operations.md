<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Operations Runbooks

Step-by-step procedures for the operations a deployment has to be able to carry out on a bad day: erasing or reporting
on one person, holding and retaining records, halting work, rotating keys, losing the audit store, restoring a
backup, and upgrading. The alert-by-alert runbooks are in [Alerts and runbooks](./observability/alerts.md); this page is
for operations someone starts on purpose.

Each step names the call or command that performs it. For **halts and lease
inspection**, the SDK ships an opt-in, fail-closed authenticated HTTP and gRPC
admin control plane (`AdminControlPlane` / `AdminDispatcher`, mountable on a
dedicated internal listener or via `RestDispatcher::with_admin`,
`CombinedDispatcher::with_admin`, or `GrpcDispatcher::with_admin`) along with
matching client wrappers (`AdminClient`, `AdminGrpcClient`) and CLI
subcommands (`a2a-rust-cli halt`, `a2a-rust-cli resume`, `a2a-rust-cli leases`). Erasure, access export,
retention, key rotation, and audit reconciliation remain library calls that you
wire into your own protected jobs or internal routes so access control stays
under your authority. Steps marked **(record it)** are calls made outside any
request, which the audit trail does not see unless you report them.

## Before you need any of this

- Log the handler's [profile report](./production.md#choosing-a-profile) at startup
  (`handler.profile_report()`). It lists what `build()` checked, what each escape hatch gave up, and what the
  deployment declared about controls the process cannot see.
- Know, for each store, its concrete type: the erasure and retention calls are on the concrete stores
  (`TenantAwareSqliteTaskStore`, `TenantAwarePostgresTaskStore`, …), not on the `TaskStore` trait. Keep a handle
  to each one where your admin code can reach it.
- Keep the checkpoint key's public half, and every content and HMAC key ever active, somewhere other than the
  machine that uses them.
- With `Profile::RegulatedData`, write down how each declared control is met; the declarations are in the report,
  and nothing checks them.

## Erase one person

The task store knows a task by the caller who made it, the audit trail by the people its records name, and the
step journal by a run's recorded owner. Each is erased by its own call, and none reaches the others.
[GDPR](../compliance/gdpr.md#erasing-and-retaining) has the full map and what erasure does not reach.

1. **Find the identities.** A caller is named by how it authenticated: `bearer:<label>`, `api-key:<label>` or
   `jwt:<issuer>:<sub>`. List every one the person used, and every tenant they used it in.
2. **Check for a legal hold** on each tenant's audit chain (see [Legal hold](#legal-hold)). An erasure under a
   hold is refused; that is GDPR Art. 17(3)(e), and the refusal is the right outcome. Release the hold only if
   the reason for it has ended.
3. **Tasks and webhooks:** `erase_caller(identity)` on the tenant-aware task store and on the tenant-aware
   push-config store. It removes the caller's partitions in every tenant: tasks, logged events, idempotency
   keys, webhooks. The SQL stores do it in one transaction. **(record it)**: `log.record_erasure(chain, by,
   Erased::Caller { caller, partitions, rows })` with what it returned
   ([Audit Trail](./audit.md#erasure-of-tasks-is-on-record-too)).
4. **Step journal** (tool loop): `journal.runs_of(principal, Some(tenant))` to see what will go, then
   `journal.erase(principal, Some(tenant))`, for each tenant. A person named only inside a run's content is not
   found by it.
5. **Audit trail** (needs `AuditLog::with_privacy`): `log.erase_subject(chain, subject, by)` for each tenant's
   chain. It destroys the person's keys and writes a `subject.erased` record. Read the returned `Erasure`:
   `in_clear` lists the records that name the person in the clear (written before protection was on); those
   cannot be erased without breaking the chain, and an empty list is the only answer that means nothing names
   them any longer.
6. **Tasks about the person made by someone else** are found only by id: delete each with `TaskStore::delete`
   through the audited store, which records `task.deleted`.
7. **Outside the SDK:** backups, a SQLite file's write-ahead log, PostgreSQL's dead tuples until `VACUUM`,
   telemetry back ends, webhook receivers and agents that tasks were delegated to. Restoring a backup taken
   before the erasure brings the data back (see [Restore from a backup](#restore-from-a-backup)), so keep a
   record of erasures outside the databases they erased.

## Answer an access request

What the SDK gives here is partial; [GDPR](../compliance/gdpr.md#what-the-sdk-gives-you-article-by-article) grades it.

- **Tasks and webhooks:** a caller lists and reads exactly its own, through `ListTasks`, `GetTask` and the push-config
  methods, with its own credential. The SDK has no operator call that lists one caller's tasks.
- **Step journal:** `journal.runs_of(principal, tenant)` lists the person's runs (key, revision, owner, whether it
  completed, when it was last written), without their content.
- **Audit trail:** `log.export(chain)` gives a single chain's records, or
  `log.export_logical(base_chain)` when replicas write per-replica sharded
  streams (`AuditLog::with_replica_id`) to merge the legacy chain and all
  `#replica/*` streams deterministically by `(time, chain, seq)`. With
  `with_privacy`, `log.reveal(&record)` opens what a record says about people,
  and its `erased` field names what was erased. Verify first (`log.verify(chain)`
  or `log.verify_logical(base_chain)`): `reveal` does not check a record against
  the chain.

## Legal hold

A hold covers one tenant's whole audit chain. While it is placed, `AuditLog::purge` deletes nothing in that chain
and `erase_subject` is refused there. It does not hold tasks: `purge_expired` and `erase_caller` on the task stores
do not read it, so suspend those jobs for the tenant yourself.

1. `log.place_hold(chain, reason, by)`; it writes `hold.placed`, naming `by`.
2. Suspend the task-store retention job and any erasure for that tenant.
3. When it ends: `log.release_hold(chain, by)`, which writes `hold.released` and returns whether a hold was
   there. Resume the jobs.

A hold and a purge are serialised across replicas sharing a SQLite or PostgreSQL audit store: a hold that has
completed stops a purge that began before it.

## Retention jobs

Nothing deletes on its own. Run each of these from a scheduler you already have, outside peak traffic; each is safe to
run from several replicas.

- **Finished tasks on the SQL stores:** `store.purge_expired(&RetentionPolicy::new(max_age))`. It deletes terminal
  tasks only, with their events and journal, and parked tasks only with `with_parked_max_age`. **(record it)** with
  `Erased::Expired { tasks }`.
- **Audit records:** `log.purge(AuditRetention::six_months(), now_ms)`. It needs the checkpoint signer, because it
  signs an anchor before deleting, and it never deletes a chain's newest record or anything in a held chain.
- **Step journal:** `journal.sweep(completed_before_ms, unfinished_before_ms)`. Keep the unfinished cutoff well past
  your longest run and its approvals: a run swept while still going is refused its next write.
- **Unresolved calls** (required audit): `log.reconcile_unresolved(chain, after, older_than)`. This deletes nothing;
  it closes the calls a crash left open. Run it at startup and on a schedule; see
  [The audit store is unavailable](#the-audit-store-is-unavailable).

[Retention, erasure and audit](../building-agents/stores/retention.md) and
[Audit Trail](./audit.md#retention-and-legal-holds) have the details.

## Halt a tenant or a job

### Using the authenticated admin control plane and CLI

When `AdminControlPlane` is mounted (on a dedicated internal `AdminDispatcher`
listener, or opted in on `RestDispatcher::with_admin`,
`CombinedDispatcher::with_admin`, or `GrpcDispatcher::with_admin`), operators
can manage halts and inspect leases over HTTP (`/admin/v1/halts`,
`/admin/v1/leases`) or gRPC (`a2a.admin.v1.AdminService`) via `AdminClient`,
`AdminGrpcClient`, or the `a2a` CLI:

```bash
# List active halts and leases (add --binding grpc for gRPC endpoints)
a2a-rust-cli halt https://admin.internal:9090 --list
a2a-rust-cli leases https://admin.internal:9090 --limit 100

# Halt a tenant, a single delegation root, or the whole fleet (omit --tenant/--root)
a2a-rust-cli halt https://admin.internal:9090 --tenant acme --reason "investigating runaway loop"
a2a-rust-cli halt https://admin.internal:9090 --tenant acme --root task-root-42 --reason "stuck job"

# Lift the halt
a2a-rust-cli resume https://admin.internal:9090 --tenant acme
```

`AdminControlPlane::new` fails closed if its `ServerInterceptor` does not
authenticate (`authenticates() == false`), and every request is authenticated
before any body is buffered or handler state is touched.

### Using the in-process handler API

1. See what would stop: `handler.running_in_root(tenant, root)` for one job.
2. `handler.halt(HaltScope::Tenant(tenant), by, reason)`, `HaltScope::root(tenant, root)` for one job, or
   `HaltScope::All`. New sends are refused with reason `HALTED`; running tasks are cancelled; reads and cancels
   are still served. It returns a `HaltReport` with the tasks it stopped.
3. Across replicas, the handlers must share a halt store (`with_halt_store(PostgresHaltStore)`): each reads it
   every `with_halt_poll_interval` (one second by default), so a halt given on one replica stops the others
   within one interval. Without a shared store a halt reaches only the process it was given to.
4. To lift it: `handler.resume(scope, by)`.

With the audit trail, both are `halt` records naming `by`. [Human Oversight](./oversight.md#halting) covers what a
halt does to a running executor and to delegated sub-tasks. Before 0.16 is on every replica, give no root halts: see
[Upgrade from 0.15 to 0.16](#upgrade-from-015-to-016).

## Rotate keys

There are three kinds of key. None is re-sealed by the SDK: a value stays sealed under the key that sealed it, so
an old key stays in the ring for as long as anything it sealed is stored, backups included.

**Content keys** (`EncryptedTaskStore`, the SQL push-config stores, the journal cipher, and the key-encryption key of
audit privacy), all `ContentCipher`s:

1. Build the cipher with the new key active and the old ones added:
   `Aes256GcmCipher::new("2026-11", new_key)?.with_key("2026-10", old_key)?`.
2. Roll it out to every replica. Each seals under the new key from then on and opens under any key in the ring.
3. Rotate before the active key nears its seal budget: `seal_count()` is this process's count, and the bound of
   2^32 is shared by every process holding the key ([Security](./security.md#data-at-rest)).
4. Drop an old key only once nothing sealed under it is stored, including in backups you may restore. A value
   whose key is gone cannot be opened: a task part that does not open fails the whole read.

**The audit HMAC key** (`AuditPrivacy`): build it with the new key active and add the old ones,
`AuditPrivacy::new(kek, "h2", new_hmac)?.with_hmac_key("h1", old_hmac)?`. Keep each old one for as long as people's
keys made under it may exist; without it, `erase_subject` cannot find them and reports nothing erased.

**The checkpoint key:**

1. Make the new key ([Audit Trail](./audit.md#the-checkpoint-key)) under a new `kid`.
2. Sign one last checkpoint under the old key (`log.checkpoint(chain)` for each
   chain, or `log.merkle_checkpoint(base_chain)` for each logical tenant when
   using per-replica sharded streams via `AuditLog::with_replica_id`), then
   restart with `with_signer(new_signer, every)`.
3. Give the log the old public key: `.with_retired_key(old_public_key)`. Without it, `log.verify` (and `log.verify_logical`) reports the
   chain's earlier checkpoints as unverifiable, since each names the old `kid`.
4. Give auditors both public keys: `a2a-rust-cli audit verify --keys` reads a JWK Set, which can hold both.

## The audit store is unavailable

What happens depends on whether the log is required (`require_record(true)`):

- **Not required:** calls are served unrecorded. Each failed append is counted in `log.failures()` and reported as a
  persistence error on `audit_append` (alert `A2APersistenceErrors`). The records are not recovered.
- **Required:** a call whose `call.started` cannot be written is refused, so the outage of the audit store is an
  outage of the agent. Records refused after a call is admitted are spooled and replayed when the store
  answers, oldest first. By default the spool is in memory; attach a bounded checksummed NDJSON disk WAL with
  `AuditLog::with_wal_spool(AuditWalSpool::open(path, AuditWalConfig::default())?)` (defaults: `10_000` records,
  `16 MiB`, `fsync = true`) so spooled records survive a process crash or restart and replay automatically on startup
  via `AuditLog::flush_pending()` and the background retry loop.

Then:

1. Watch `log.pending_outcomes()` (records waiting) and `log.outcomes_lost()` (records that did not fit the
   spool bound, or were refused eight times). Any non-zero `outcomes_lost` is a record that does not exist.
2. Without a disk WAL spool (`!log.has_wal_spool()`), do not restart a process with records waiting unless you
   accept losing them: the default wait lives only in memory. With `AuditWalSpool` attached, a restart recovers
   every intact WAL record into `pending_outcomes()` and compacts any torn tail line.
3. When the store is back, flush pending records (`log.flush_pending().await`) and run
   `log.reconcile_unresolved(chain, 0, older_than)` for every chain (`log.store().chains()`), with `older_than`
   longer than your longest request. Each call started and never closed gets a `call.unresolved` record. It is
   safe to run twice and from several replicas.
4. Verify the chains: `log.verify(chain)` for single-chain deployments, or `log.verify_logical(base_chain)` for
   per-replica sharded deployments (`with_replica_id`).

[Audit Trail](./audit.md#required-mode) explains the mode.

## Restore from a backup

A restore is a rollback of state, and some of what the SDK guarantees is about state moving forward. Before you
restore:

1. **Keys.** Have every content and HMAC key that was active when the backup was taken, and the checkpoint public
   keys. Without them the restored data does not open.
2. **Copy SQLite files consistently.** A copy of the database file alone, taken while the process runs, can miss
   what is still in its write-ahead log. Take backups with SQLite's own backup API or `VACUUM INTO`, or with the
   process stopped.

After the restore, before serving:

3. **Re-apply erasures** made since the backup was taken, from your own record of them: the restored databases,
   the audit chain included, no longer show them.
4. **Verify each audit chain** (`log.verify(chain)`, or `log.verify_logical(base_chain)`
   when using per-replica sharded streams) against checkpoints kept off the machine. A restored chain that ends before a
   checkpoint you hold is reported as a tail removed, which is what happened; the records written after the
   backup are gone.
5. **Reconcile** unresolved calls (`reconcile_unresolved`), as after an audit outage.
6. **Halts** in a restored halt store are the ones in force when the backup was taken: check them against what
   should be halted now.

What follows from restoring older state, though nothing in the SDK reports it: webhook deliveries in the restored push outbox that were
sent after the backup are pending again; tasks running when the backup was taken are restored as running.

## Upgrade from 0.16 to 0.17

[Upgrading from 0.16 to 0.17](../reference/upgrading/0.16-to-0.17.md) lists every change. 0.17 supports an **offline**
upgrade only: a fleet whose durable writers run 0.16 and 0.17 at once, on SQLite or PostgreSQL, is not supported, and
neither is a rolling upgrade from 0.16.

1. **Drain.** Take the replicas out of the load balancer so they get no new work, and let what runs finish: turns in
   progress, leased delegations (a lease granted by 0.16 names no caller; with `PostgresLeaseStore` and callers isolated,
   any that remains keeps `/ready` refusing after the upgrade), and the push outbox's deliveries. If a tenant's outbox
   still holds more than 0.17's default quota (100,000 rows or 256 MiB per tenant, 1,000,000 rows or 2 GiB in total),
   set larger quotas in the 0.17 configuration.
2. **Stop every 0.16 writer**: each replica, worker or job that opens a task, claim, lease, push-outbox, push-config,
   halt or audit store. None may run against the database once a 0.17 process has opened it.
3. **Back up** every database, with nothing writing it: a copy of each SQLite file made with `sqlite3 FILE ".backup
   COPY"` (a plain copy needs the `-wal` file too), and a `pg_dump` of each PostgreSQL database.
4. **Migrate**: start one 0.17 process. Each store brings its schema up to date as it opens: the task stores' numbered
   migrations advance from version 9 to **12** on SQLite and **13** on PostgreSQL (recorded in `schema_versions` when
   opened with `with_migrations`):
   - **Migration 10:** adds the idempotency key's request `fingerprint`.
   - **Migration 11:** adds `pending_until` for fenced uncommitted idempotency claims.
   - **Migration 12:** creates normalized message history tables (`a2a_task_messages` / `a2a_tenant_task_messages`) for
     `O(1)` continuation appends (pre-Migration-12 embedded history remains readable and migrates lazily on the next write).
   - **Migration 13 (PostgreSQL):** adds `a2a_replica_heartbeats`, `heartbeat_managed` turn claims, and indexed
     `hand_off_until` for amortized replica heartbeats.

   Alongside the task store migrations, PostgreSQL's lease table gains a grant `generation` (`SqliteLeaseStore` is new
   in 0.17); the push outboxes gain `bytes`, `a2a_push_outbox_usage` (filled on first start while holding writers off),
   dead-letter quarantine columns (`dead_lettered_at` / `dead_lettered_ms`, `dead_letter_reason`), and on PostgreSQL
   `a2a_push_outbox_leases` for replica-local global quota leases; and the first task or claim store to open a database
   writes its identity to `a2a_claim_authority`.
5. **Validate** before any traffic: `SELECT max(version) FROM schema_versions` answers **12** on SQLite and **13** on
   PostgreSQL for task stores opened with `with_migrations`; `profile_report()` lists what you expect; `/ready` answers
   ready (`readiness()` reports no `pre_partition_leases`); with `PostgresLeaseStore` and callers isolated,
   `SELECT count(*) FROM a2a_leases WHERE key_version IS NULL` answers 0 (ADR 0020's amendment has the procedure for a
   row the reaper reports `UNRESOLVED`); each audit chain verifies (`AuditLog::verify` or `AuditLog::verify_logical`);
   known tasks read back. Then start the other replicas on 0.17 and route traffic to them.

**Rollback.** Until step 4, start 0.16 again. After it, the supported rollback is to stop every 0.17 process, restore
the step 3 backup and start 0.16; everything written after the backup is lost (tasks, their events, outbox deliveries
and audit records). A 0.16.0 binary opens a migrated database without refusing it, since it runs only migrations
numbered above the recorded version, but 0.16 on 0.17's schema is not qualified. Tests replay 0.16's own lease and
idempotency statements against the new columns (`store/lease/tests/generation_upgrade.rs`, rollback included, and
`tests/idempotency_fingerprint.rs`). Steps 1 to 5 and the restore were also rehearsed once, on 2026-12-06, outside the
test suite (at the initial 0.17 schema-10 cut, before Migrations 11–13 landed), with the 0.16.0 crates from crates.io
and this release, on a SQLite file and on PostgreSQL 16: 0.16.0 wrote
tasks (one of them parked), idempotency keys and a webhook ending it could not deliver; 0.17 under `DurableProduction`
migrated the database to version 10, read the tasks back, answered each 0.16 key by its message id and left it without a
fingerprint, bound a new key to its request, continued the parked task, delivered the owed ending under the delivery id
0.16 had given it, and granted and released a fenced lease; the backup, restored, had 0.16's schema and row counts, and
0.16.0 read its tasks back from it. 0.16 never ran on the migrated database. The rehearsal used plain stores with tasks
shared across callers: tenant-aware and encrypted stores, isolated callers' leases, halt stores and audit chains were not
in it. Its record is in [the pull request that prepared 0.17.0](https://github.com/tomtom215/a2a-rust/pull/244).

## Upgrade from 0.15 to 0.16

[Upgrading from 0.15 to 0.16](../reference/upgrading/0.15-to-0.16.md) lists every code change. For the data:

1. **Back up** every database.
2. **Replace the replicas.** On PostgreSQL, one at a time, in any order: the database keeps 0.15 and 0.16 replicas
   off each other's turns ([Upgrading a fleet](./horizontal-scaling.md#upgrading-a-fleet-from-015-to-016)). If the
   0.15 fleet ran with session affinity, keep it until the last 0.15 replica is gone. Give no job halt until then: a
   0.15 replica cannot read a job halt's row in a shared halt store and stops reading the store. Processes sharing
   one SQLite file are replaced together.
3. **Start 0.16.** Each task store brings its schema up to date when it is opened. `with_migrations` runs the
   numbered migrations and records them in `schema_versions`: SQLite from version 8 to 9, PostgreSQL from 7 to 9.
   `new` and `from_pool` create what is missing in place without recording a version. On SQLite the change is one
   added table (`a2a_task_claims`) and its index.
4. **Verify:** the profile report, each audit chain, and a read of known tasks.

To roll back on SQLite, stop 0.16 and start 0.15 on the same files: 0.15 ignores the added table, opens the audit
records 0.16 wrote (privacy-sealed ones included), appends to the chain, and the chain verifies. That was rehearsed with
one program built against both versions
([migration inventory](https://github.com/tomtom215/a2a-rust/blob/main/docs/audits/2026-11-13-adversarial-review/migration-inventory.md)
§4). A rollback on PostgreSQL has not been rehearsed: restore the backup from step 1 instead.
