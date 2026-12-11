<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Retention, erasure and audit

What the stores keep, how to delete what you no longer may keep, and what the audit trail records about it.

The in-memory store forgets: terminal tasks expire after `task_ttl` (one hour by
default). The SQL stores keep every task until you say otherwise. Call
`purge_expired(&RetentionPolicy::new(max_age))` on a concrete store from your
own scheduler. By default it deletes only terminal tasks (`Completed`, `Failed`,
`Canceled`, and `Rejected`) and expired idempotency keys
(`RetentionPolicy::with_idempotency_key_max_age`, default 24 h, floored at the
retained task age so keys always outlive their tasks), in batches, and is safe
to run from several replicas
([Running More Than One Replica](../../deployment/horizontal-scaling.md)). To
also delete abandoned parked tasks (`InputRequired` and `AuthRequired` with no
live turn claim), opt in with `RetentionPolicy::with_parked_max_age(max_age)`;
deleted parked tasks are reported in `PurgeReport::parked_tasks_deleted`.

A task that runs for a long time also grows its event log for as long as it
runs: those rows go only when the finished task is purged. With
`.with_max_events_per_live_task(Some(n))` the same sweep compacts each live
task's log to its newest `n` events, dropping only events the stored task
already reflects (ADR 0047). A subscriber that asks to resume from a dropped
position receives the task's snapshot instead, as a subscriber that fell
behind does, never a replay with a silent gap. The in-memory store bounds its
logs itself (`TaskStoreConfig::max_events_per_task`).

The tenant-aware stores also have `erase_caller(identity)`, which removes a
caller's partitions with their tasks, logged events and idempotency keys (the
push-config stores, its webhooks); the SQL stores do it in one transaction.
`migrate_caller_keys(map)` (SQLite and PostgreSQL, task and push-config stores)
moves partitions stored under the bare caller names earlier releases used to
`bearer:<label>`, `api-key:<label>` or `jwt:<issuer>:<sub>`; run it once per
store before serving 0.15
([Upgrading](../../reference/upgrading/0.14-to-0.15/authentication.md#a-caller-is-named-by-how-it-authenticated)).

With `audit`, a task deleted through the audited task store is recorded in the
hash chain. Multi-replica deployments can avoid cross-replica chain contention
by sharding per replica with `AuditLog::with_replica_id` (verifiable across
replicas via `AuditLog::verify_logical` and summarized with
`merkle_checkpoint`), and can back outages of the primary audit store with a
bounded disk WAL fallback spool (`AuditWalSpool` / `AuditWalConfig`).
`purge_expired` and `erase_caller` are calls you make outside any request, so
you report what they returned yourself
([Audit Trail](../../deployment/audit.md#erasure-of-tasks-is-on-record-too)).
With `encryption`, `store::encrypted::EncryptedTaskStore` seals the parts of a
task's history, status message and artifacts before they reach the wrapped
store, using a `ContentCipher` such as the built-in
`store::encrypted::Aes256GcmCipher` (which also seals SQL push configs and push
outbox payloads).
