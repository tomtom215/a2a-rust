<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Audit Trail

With the `audit` feature, a server records who did what to which task, in a
hash chain per tenant that shows if anything was changed, removed or
reordered afterwards. It is the record an incident responder reconstructs a
multi-agent run from, and the kind the EU AI Act asks a high-risk AI system
to keep: automatic logs over the system's lifetime (Article 12), kept at
least six months (Articles 19 and 26(6)), including how the system
interacted with other AI systems (Article 72(2)). The design, its threat
model and its measured cost are in
[ADR 0015](https://github.com/tomtom215/a2a-rust/blob/main/docs/adr/0015-audit-trail.md);
which articles it does and does not help with is in the
[control map](https://github.com/tomtom215/a2a-rust/blob/main/docs/compliance/control-map.md).

## What is recorded

| Record | When | Carries |
|---|---|---|
| `call` | every RPC ends — including ones authentication refused | method, outcome, the call's id, the caller and how they authenticated, the trace, and RFC 8693 `actors` when delegation claims are present |
| `run.started` | an executor starts working on a task | task, context and message ids, digests of the message and each part, the caller, the trace, and RFC 8693 `actors` when present |
| `task.event` | the agent emits an event and it is stored | its position in the task's event log, the new state, a digest, and which `run.started` it belongs to |
| `task.cancel_requested` | `CancelTask` reaches a running task | task, the caller, the trace |
| `task.steered` | a message is accepted into a running task's inbox (ADR 0036) | task and context, the message id, a digest of the message, `delivery` (`inbox` or `handed-off`), the caller, the trace. Not written for a refused message or a replayed retry |
| `call.started` | a call is admitted, only in [required](#required-mode) mode | method, the call's id, trace |
| `call.unresolved` | [`reconcile_unresolved`](#required-mode) finds a call that was admitted and never ended | the call's id and the `call.started` it closes. The outcome is unknown, not failed |
| `tool.action` | a tool call is put to an `AuditedPolicy`, before it runs; again, as `approved`, immediately before a call a person approved runs | the tool, the tool call's id, the decision (`allow`, `deny`, `approval_required` or `approved`, with `approvedBy` naming the approver), a digest of the arguments, the caller, the task. Never the arguments |
| `approval` | the approval gate admits a decision | task, the approver, a digest of the action, `requestId`, `decision`, who asked (`requestedBy`), `reviewFor` when answered via a review grant; under a quorum, also `required`, `approvedBy`, `reachedExecutor` |
| `halt` | an operator halts or resumes | the operator, `action`, `scope` (`all`, `tenant`, or `root`, plus `root` id when scoping a single job) and, for a halt, `reason` and the ids of the tasks stopped |
| `subject.erased` | `erase_subject` destroys a person's key | the operator and the records' random handles (`sids`) |
| `subject.erasure_refused` | a legal hold was placed by another replica after an erasure's `subject.erased` record and before its keys were deleted; nothing was erased | the operator, the same `sids`, and the `seq` of the `subject.erased` record (`erasedSeq`) |
| `task.deleted`, `erasure`, `hold.placed`, `hold.released` | see [Erasure of tasks](#erasure-of-tasks-is-on-record-too) and [Retention and legal holds](#retention-and-legal-holds) | the task and its context for `task.deleted`; the operator for the others, with the scope and counts of an `erasure` and the reason of a `hold.placed`. Never content |

Content is recorded as a SHA-256 digest of its canonical JSON, never as
text. A record proves what was said — hash the message you hold and compare —
without being another copy of it.

## Turning it on

```rust,no_run
# fn card() -> a2a_protocol_types::agent_card::AgentCard {
#     use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
#     AgentCard::new("my-agent", "1.0.0", AgentInterface::jsonrpc("http://localhost:3000"))
#         .with_description("An example agent")
#         .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]))
#         .with_capabilities(AgentCapabilities::none().with_streaming(true))
#         .with_security_schemes(std::collections::HashMap::from([(
#             "bearer".to_owned(),
#             a2a_protocol_types::security::SecurityScheme::Http(
#                 a2a_protocol_types::security::HttpAuthSecurityScheme::new("Bearer"),
#             ),
#         )]))
# }
use std::sync::Arc;
use a2a_protocol_server::audit::{AuditLog, SqliteAuditStore};
use a2a_protocol_server::audit::record::{CheckpointSigner, SigningAlg};
use a2a_protocol_server::{BearerTokenAuthInterceptor, RequestHandlerBuilder};
# struct MyAgent;
# a2a_protocol_server::agent_executor!(MyAgent, |_ctx, _q| async { Ok(()) });
# async fn run() -> Result<(), Box<dyn std::error::Error>> {

// The checkpoint key: PKCS#8 DER, made as shown below. Keep it out of the
// database the records go to.
let key = std::fs::read("/run/secrets/audit-ed25519.der")?;
let signer = CheckpointSigner::from_pkcs8(SigningAlg::EdDsa, "audit-2026-10", &key)?;

let store = SqliteAuditStore::new("sqlite:audit.db?mode=rwc").await?;
let log = Arc::new(
    AuditLog::new(Arc::new(store))
        // A signed checkpoint every 1,000 records of a tenant's chain.
        .with_signer(signer, 1_000),
);

let handler = RequestHandlerBuilder::new(MyAgent)
    .with_agent_card(card())
    .with_interceptor(BearerTokenAuthInterceptor::with_labelled_tokens([
        ("token-for-billing-agent", "billing-agent"),
    ]))
    .with_audit(Arc::clone(&log))
    .build()?;
# let _ = handler;
# Ok(())
# }
```

Records name the caller only when authentication does: give each credential
a label (`with_labelled_tokens`, `with_labelled_keys`), or use JWT or mutual
TLS. The subject is the scheme and the name together: `bearer:<label>`,
`api-key:<label>`, `jwt:<issuer>:<sub>` (the issuer percent-encodes `%` and
`:`) or `mtls:<name>` (`mtls:sha256:<fingerprint>` unless
`MutualTlsAuthInterceptor::with_names` names the certificate);
`auth::caller_id` builds each. The recording interceptor is placed first in the
chain whatever order you add interceptors in, so refused calls are recorded
too. A refused call's `outcome.error` says why, with the label
`a2a.server.errors` uses: `unauthenticated` for a missing or invalid
credential, `permission_denied` for a valid one that does not permit the
operation (spec §3.3.2), and otherwise the A2A error's own label
(`task_not_found`, `invalid_params`, `version_not_supported`, …). Before
0.15.0 every refusal an interceptor made was recorded as `protocol`.

Stores: `InMemoryAuditStore` (tests, or a deployment that ships records
elsewhere), `SqliteAuditStore` with `sqlite`, `PostgresAuditStore` with
`postgres`. Replicas can share one PostgreSQL store. By default (when no
replica id is set), they append to a tenant's single chain one at a time: each
append takes a per-chain advisory lock in the database, reads the head and
stores the next record in one transaction, so replicas queue for a chain and
none loses a position and retries. An append holds one connection for its length
and reads nothing else while it does: the keys and the anchor a record needs are
read first, so appends to different chains cannot wait on each other for a
connection. Records are timed by the database's clock, so a chain's times do not
run backwards when its writers' clocks differ. For high-throughput multi-replica
fleets, give each replica its own stream with `with_replica_id` (see
[Per-replica sharded streams and Merkle checkpoints](#per-replica-sharded-streams-and-merkle-checkpoints))
to eliminate cross-replica lock contention. A store of your own keeps the
optimistic protocol unless it overrides `AuditStore::append_next`.

### Or as one profile

`Profile::Auditable` applies the audit trail and an approval gate in one
call. `build()` then refuses an incomplete configuration and names what is
missing:

- a log that is not required, which would serve calls it cannot record;
- a log that signs no checkpoints, whose chains could lose their end
  without trace;
- no authenticating interceptor, which leaves the records naming no caller;
- tasks isolated by caller, the default with an authenticating interceptor,
  which would keep the gate's approver from the requester's task. Give the
  approvers a narrow review grant (`ApprovalGate::with_review_grants()`), call
  `share_tasks_across_callers()`, or set a gate that allows self-approval
  (`ApprovalGate::allowing_self_approval()`; see
  [Human oversight](./oversight.md#the-gate)).

```rust,no_run
# fn card() -> a2a_protocol_types::agent_card::AgentCard {
#     use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
#     AgentCard::new("my-agent", "1.0.0", AgentInterface::jsonrpc("http://localhost:3000"))
#         .with_description("An example agent")
#         .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]))
#         .with_capabilities(AgentCapabilities::none().with_streaming(true))
#         .with_security_schemes(std::collections::HashMap::from([(
#             "bearer".to_owned(),
#             a2a_protocol_types::security::SecurityScheme::Http(
#                 a2a_protocol_types::security::HttpAuthSecurityScheme::new("Bearer"),
#             ),
#         )]))
# }
use std::sync::Arc;
use a2a_protocol_server::audit::{AuditLog, SqliteAuditStore};
use a2a_protocol_server::audit::record::{CheckpointSigner, SigningAlg};
use a2a_protocol_server::profile::Profile;
use a2a_protocol_server::{BearerTokenAuthInterceptor, RequestHandlerBuilder};
# struct MyAgent;
# a2a_protocol_server::agent_executor!(MyAgent, |_ctx, _q| async { Ok(()) });
# async fn run(key: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
let log = AuditLog::new(Arc::new(SqliteAuditStore::new("sqlite:audit.db?mode=rwc").await?))
    .with_signer(CheckpointSigner::from_pkcs8(SigningAlg::EdDsa, "audit-2026-10", key)?, 1_000)
    .require_record(true);
let handler = RequestHandlerBuilder::new(MyAgent)
    .with_agent_card(card())
    .with_interceptor(BearerTokenAuthInterceptor::with_labelled_tokens([("t", "billing-agent")]))
    .with_profile(Profile::Auditable(Arc::new(log)))
    .share_tasks_across_callers()
    .build()?;
# let _ = handler;
# Ok(())
# }
```

## The checkpoint key

A hash chain shows that nothing in the middle changed. Only a signed
checkpoint shows that nothing was cut off the end. Make a key with OpenSSL:

```sh
# Ed25519
openssl genpkey -algorithm ed25519 | openssl pkcs8 -topk8 -nocrypt -outform DER -out audit-ed25519.der

# or P-256 (ES256)
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 \
  | openssl pkcs8 -topk8 -nocrypt -outform DER -out audit-p256.der
```

The `pkcs8 -topk8` step matters for P-256: without it OpenSSL writes a SEC1
key, which `CheckpointSigner::from_pkcs8` refuses with that command in the
error. `log.trusted_key()` returns the public half; publish it where your
auditors can get it without trusting the machine that wrote the records.

Whoever holds the private key can rewrite a chain and sign the result, so the
key is what the records' integrity rests on. Keep it in a secret store, not
beside the database.

To rotate it, sign a last checkpoint under the old key, restart with the new
signer under a new `kid`, and give the log the old public key with
`with_retired_key`: each checkpoint names the `kid` it was signed under, so
without it `verify` reports the earlier checkpoints as unverifiable. The steps
are in [Operations Runbooks](./operations.md#rotate-keys).

## Verifying

```rust,no_run
# use a2a_protocol_server::audit::AuditLog;
# async fn check(log: &AuditLog) -> Result<(), Box<dyn std::error::Error>> {
// Cover the tail, then check the store against itself.
log.checkpoint("acme").await?;
let report = log.verify("acme").await?;
assert!(report.is_intact(), "{:?}", report.failure);
println!(
    "{} records, signed through {:?}, {} unsigned at the end",
    report.records, report.signed_through, report.unsigned_tail()
);
# Ok(())
# }
```

That checks the store against the key this process holds. An auditor should
verify an export — `log.export(chain)` and `store.checkpoints(chain)` — on
their own machine with `a2a_protocol_extensions::audit::verify_chain` and a key
they obtained independently. The `a2a` CLI does the same from files, with no
code: `a2a audit verify records.json --checkpoints checkpoints.json --keys
jwks.json` prints the report and exits 1 unless the chain is intact. It reports the first thing wrong: an edited
record, a gap, a reordering, a record from another chain, a missing start, a
checkpoint beyond the last record (the tail was removed), or a signature that
does not verify.

The three files come from the export. `records.json` is
`serde_json::to_vec(&log.export(chain).await?)` and `checkpoints.json` the
same over `store.checkpoints(chain).await?`, each a JSON array. `jwks.json` is
a JWK Set holding the checkpoint key, under the `kid` the signer was given (a
key with no `kid` matches no checkpoint); `--keys` reads `OKP`/`Ed25519` and
`EC`/`P-256` keys only. `log.trusted_key()` holds the raw public key, not a
`SubjectPublicKeyInfo`: 32 bytes for Ed25519, and for P-256 the 65-byte point,
`0x04` then X then Y. In Rust,
`Jwk::from_verifying_key(&VerifyingKey::from_bytes(key.alg.jws_name(), &key.public_key)?, Some(key.kid.as_str()))`
turns that key into a JWK; collect it with `Jwks::new(vec![..])` (all three
are in `a2a_protocol_types::signing`) and serialize it with `serde_json`. For
Ed25519 the file reads:

```json
{"keys":[{"kty":"OKP","crv":"Ed25519","kid":"audit-2026-10","x":"<base64url, no padding, of the 32-byte key>"}]}
```

For P-256 the key is `"kty":"EC","crv":"P-256"` with `x` and `y` the two
32-byte halves of the point after its `0x04` prefix, each base64url without
padding.

### Per-replica sharded streams and Merkle checkpoints

When several replicas share one PostgreSQL or SQLite audit store and append
heavily to the same tenant, single-chain serialization becomes a per-tenant
bottleneck. Calling `AuditLog::with_replica_id(id)` routes every append and
per-stream checkpoint from that process into `{base_chain}#replica/{id}`
(`REPLICA_CHAIN_SEPARATOR`, with `id` validated as 1–128 ASCII letters, digits,
`.`, `_`, or `-`), removing cross-replica head lock contention completely.

To bind all streams belonging to a logical tenant into one tamper-evident
commitment, call `AuditLog::merkle_checkpoint(base_chain)` periodically: it
computes a domain-separated SHA-256 `merkle_root` over the current heads of
every stream belonging to `base_chain` and signs a checkpoint of kind
`MERKLE_CHECKPOINT_KIND` (`"merkle"`). Use `logical_chains`, `export_logical`
(deterministically merged by `(time, chain, seq)`), and `verify_logical`—or
offline `a2a_protocol_extensions::audit::verify_logical_chains`—to inspect and
verify a logical tenant across both legacy single-chain records and all
`#replica/*` streams together. Existing legacy single-chain tenants remain
fully backwards compatible, and each individual stream export remains a
standard chain verifiable by `verify_chain` or `a2a audit verify`.

```rust,no_run
use std::sync::Arc;
use a2a_protocol_server::audit::{AuditLog, PostgresAuditStore};
use a2a_protocol_server::audit::record::{CheckpointSigner, SigningAlg};
# async fn run(database_url: &str, key: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
let store = PostgresAuditStore::new(database_url).await?;
let signer = CheckpointSigner::from_pkcs8(SigningAlg::EdDsa, "audit-2026-10", key)?;

// Route this replica's writes to `{tenant}#replica/pod-1`.
let log = Arc::new(
    AuditLog::new(Arc::new(store))
        .with_signer(signer, 1_000)
        .with_replica_id("pod-1")?,
);

// Periodically commit every stream head for tenant "acme" under one signed Merkle root.
log.merkle_checkpoint("acme").await?;

// Verify all streams (legacy + `#replica/*`) and Merkle checkpoints together.
let report = log.verify_logical("acme").await?;
assert!(report.is_intact(), "{:?}", report.failure);

// Or export the merged timeline ordered by `(time, chain, seq)`.
let records = log.export_logical("acme").await?;
println!("{} records across {} stream(s)", records.len(), report.streams.len());
# Ok(())
# }
```

## Following one task across agents

The `call`, `call.started`, `run.started`, `task.cancel_requested`, `task.steered` and
`approval` records carry the W3C trace id of the call that caused them, when
the call has one. A `task.event` names its `run.started` by `runSeq`, and that
record carries it; the records an operator writes (`halt`, `erasure`,
`hold.placed`, `hold.released`, `subject.erased`) and `task.deleted` carry
none. This SDK's client propagates `traceparent` when the `otel` feature and a
recording `tracing-opentelemetry` layer are present (unless it is built with
`with_trace_propagation(false)`), or when it carries
`TracePropagationInterceptor`—over HTTP and gRPC headers, and on WebSocket
in-band inside each JSON-RPC frame's `params._meta` (including JSON-RPC batch
items), which the server extracts onto the call context so audited WebSocket
calls carry the trace id too. The server
keeps the caller's trace id under the default `InboundTracePolicy::Continue`
(see [Trace context](./observability/trace-context.md)). With both agents
audited that way, the records for one user request are the records with one
`trace.traceId` across the two agents' chains — the interaction Article 72(2)
asks a provider to be able to analyse.

## Retention and legal holds

Nothing is deleted unless you call `purge`, and it never deletes:

- anything younger than the floor — `AuditRetention::six_months()` is 184
  days, the longest six consecutive calendar months; a shorter floor has to be
  asked for by name (`allowing_shorter_than_six_months`);
- a chain's newest record;
- anything in a chain under a legal hold (`log.place_hold(chain, reason, by)`
  until `log.release_hold(chain, by)`); each is a record in the chain,
  `hold.placed` or `hold.released`, naming `by`.

```rust,no_run
# use a2a_protocol_server::audit::{AuditLog, AuditRetention};
# async fn nightly(log: &AuditLog) -> Result<(), Box<dyn std::error::Error>> {
let now_ms = std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)?
    .as_millis() as i64;
let report = log.purge(AuditRetention::six_months(), now_ms).await?;
for (chain, deleted, anchor) in &report.purged {
    println!("{chain}: {deleted} records deleted, anchored at {anchor}");
}
# Ok(())
# }
```

Before deleting, purge signs an *anchor* — the hash of the last record it
deletes — so what remains still verifies. It therefore needs the checkpoint
signer, and refuses to run without one.

Six months is the AI Act's floor for high-risk systems. The GDPR asks that
personal data be kept no longer than necessary, and the caller's subject is
personal data in most deployments. Choose the floor for your system; the SDK
only refuses to choose a shorter one by accident.

## Protecting who and what, and erasing a person

The records above name each caller, and a digest of a short message can be
confirmed by anyone who reads the store and guesses. With the `encryption`
feature, `AuditLog::with_privacy` protects both before each record is
hashed into its chain:

- each person named (the caller, an approval's requester) is sealed under a
  key of their own, kept by the audit store, wrapped by your key-encryption
  key, and named in records only by a random handle;
- each digest becomes an HMAC under your key, bound to its record, so it
  confirms no guess without the key.

The chain still verifies with no key. Whoever holds the keys reveals a
record and checks content against it. Erasing a person destroys their key:
their name stops opening in every record, and the chain still verifies.

```rust,no_run
use std::sync::Arc;
use a2a_protocol_server::audit::{AuditLog, AuditPrivacy, HMAC_KEY_LEN, InMemoryAuditStore};
use a2a_protocol_server::store::encrypted::{AES_256_KEY_LEN, Aes256GcmCipher};

# fn kms_key(_: &str) -> [u8; 32] { [0; 32] }
# async fn run() -> Result<(), Box<dyn std::error::Error>> {
let kek = Arc::new(Aes256GcmCipher::new("kek-2026-10", kms_key("kek"))?);
let privacy = AuditPrivacy::new(kek, "hmac-2026-10", kms_key("hmac"))?;
let log = AuditLog::new(Arc::new(InMemoryAuditStore::new())).with_privacy(privacy)?;

// An auditor reads a record back, with the keys.
let records = log.export("acme").await?;
if let Some(first) = records.first() {
    let shown = log.reveal(first).await?;
    println!("{:?} by {:?}", shown.record.kind, shown.record.actor);
}

// A person asks to be erased (GDPR Art. 17), outside any legal hold.
let done = log.erase_subject("acme", "bearer:alice@example.test", "operator:dpo").await?;
if !done.in_clear.is_empty() {
    // Records from before protection was on still name them; report these.
    println!("still named in records {:?}", done.in_clear);
}
# let _ = (AES_256_KEY_LEN, HMAC_KEY_LEN);
# Ok(())
# }
```

What erasure does not do, stated in full in ADR 0015's amendment:

- **Unlink.** The person's records keep one common handle, so they stay
  linkable to each other; times and ids in them may identify the person
  together with other data. Pseudonymised, not anonymised.
- **Reach copies.** Backups, replicas, a database's write-ahead log, and
  PostgreSQL's dead tuples until `VACUUM a2a_audit_subject_keys` keep the
  key until they are overwritten; your key-encryption key unwraps such a
  copy.
- **Reach records from before protection.** `erase_subject` reports them in
  `in_clear`; they cannot be changed without breaking the chain.
- **Work with an HMAC key you dropped.** Keep each old HMAC key in the ring
  (`with_hmac_key`) for as long as people's keys made under it may exist.

Across replicas sharing a SQLite or PostgreSQL store, an erasure and a
hold, and a key's cleanup and an append, are ordered by the store: an
erasure deletes no key once a hold is placed, and a record is never stored
under a key another replica's cleanup has deleted. A store of your own gets
this only if it overrides `append_next_naming`,
`delete_subject_key_unless_named` and `delete_subject_keys_unless_held`
(ADR 0015, amendment 2026-11-13).

It also costs: an append took 17.6 µs plain and 47.2 µs protected on the
in-memory store, 296 µs and 521 µs on a SQLite file (ADR 0015 gives the
method). Retention drops the keys of people no remaining record names.

### Erasure of tasks is on record too

Removing a task is something a controller has to be able to show (GDPR Art.
5(2)), so the chain records it:

- a task deleted through the audited task store (`with_audit`) is a
  `task.deleted` record naming the task, its context and the tenant, and
  nothing it held; deleting a task that is not there records nothing;
- `purge_expired` and `erase_caller` are calls you make on a concrete store,
  outside any request, so nothing wraps them. Report what they returned:

  ```rust,no_run
  # use a2a_protocol_server::audit::{AuditLog, Erased};
  # use a2a_protocol_server::store::{RetentionPolicy, TenantAwareSqliteTaskStore};
  # async fn f(
  #     store: &TenantAwareSqliteTaskStore,
  #     policy: &RetentionPolicy,
  #     log: &AuditLog,
  # ) -> Result<(), Box<dyn std::error::Error>> {
  let swept = store.purge_expired(&policy).await?;
  log.record_erasure("acme", "operator:dpo", Erased::Expired { tasks: swept.tasks_deleted }).await?;

  let gone = store.erase_caller("bearer:alice@example.test").await?;
  log.record_erasure("acme", "operator:dpo", Erased::Caller {
      caller: "bearer:alice@example.test",
      partitions: gone.partitions,
      rows: gone.rows,
  }).await?;
  # Ok(())
  # }
  ```

  The SQL stores' `erase_caller` returns a `Result`, as the `?` shows; the
  in-memory stores return the `CallerErasure` directly. The `erasure` record
  names who, the scope and the counts. The erased caller is in a field
  `with_privacy` seals under that caller's own key, so erasing them from the
  chain later (`erase_subject`) takes their name out of the record of their
  own erasure. The record is written after the erasure, and nothing makes you
  write it;
- a legal hold is `hold.placed` or `hold.released`, naming who did it.

## Required mode

By default a record that cannot be written is logged, counted in
`log.failures()` and reported to your metrics as a persistence error on
`audit_append`, and the call is served anyway. If serving an unrecorded call
is worse than refusing it:

```rust,no_run
# use std::sync::Arc;
# use a2a_protocol_server::audit::{AuditLog, InMemoryAuditStore};
let log = AuditLog::new(Arc::new(InMemoryAuditStore::new())).require_record(true);
# let _ = log;
```

Each call then writes `call.started` before the handler runs, and is refused
if that write fails. That record is written before authentication, so it
names no caller; the `call` record after it does. Both carry the call's id
(`CallContext::call_id()`, made by the server, not the caller's `x-request-id`).

Required mode also keeps what the store refuses *after* the call is admitted.
A `call`, `task.event`, `run.started`, `approval`, `halt` or cancel record the
store cannot take is held and written when it answers, oldest first, by a task
the log starts itself, so a failover during a call costs a delay in the chain
and not a hole in it. Watch `log.pending_outcomes()` (records waiting) and
`log.outcomes_lost()` (records that did not fit the 1,024-record wait, or that
a store which still answered reads refused eight times); the second is zero in
a healthy deployment, and any other value is a record that does not exist.
A record written late sits after records that came later in time; each says
what it describes.

Without a disk WAL spool, the wait is memory-only (capped at 1,024 records): a
process that dies with records in it loses them. To survive restarts during a
primary store outage, attach a bounded disk WAL fallback spool with
`AuditLog::with_wal_spool(AuditWalSpool::open(path, AuditWalConfig::default())?)`
(defaults: `DEFAULT_WAL_MAX_RECORDS = 10_000`,
`DEFAULT_WAL_MAX_BYTES = 16 MiB`, `fsync = true`):

```rust,no_run
use std::sync::Arc;
use a2a_protocol_server::audit::{AuditLog, AuditWalConfig, AuditWalSpool, PostgresAuditStore};
# async fn run(database_url: &str) -> Result<(), Box<dyn std::error::Error>> {
let store = PostgresAuditStore::new(database_url).await?;
let spool = AuditWalSpool::open("/var/lib/a2a/audit-wal.ndjson", AuditWalConfig::default())?;
let recovered = spool.recovered_count();
let corrupt = spool.corrupt_lines_skipped();

let log = Arc::new(
    AuditLog::new(Arc::new(store))
        .require_record(true)
        .with_wal_spool(spool),
);
if recovered > 0 || corrupt > 0 {
    println!("recovered {recovered} spooled audit record(s) ({corrupt} corrupt line(s) skipped)");
    let remaining = log.flush_pending().await;
    println!("{remaining} record(s) still awaiting store recovery");
}
# Ok(())
# }
```

With a WAL spool attached, failed store writes are appended as
SHA-256-checksummed NDJSON lines to local disk—even when `require_record` is
`false`—so queued records survive process restarts. On startup,
`AuditWalSpool::open` recovers intact lines (`recovered_count()`), skips and
counts any torn or corrupted tail lines (`corrupt_lines_skipped()`), and
atomically compacts the file; `with_wal_spool` immediately queues recovered
records into `pending_outcomes()`, and `flush_pending()` (or the background
retry task) replays them oldest-first and atomically compacts the WAL once the
store answers again.

Even with a WAL spool, a full spool, local disk loss, or a crash before spooling
can still leave a `call.started` without a closing `call`, and a chain proves
only that the records it holds are intact, not that none is missing. Run
reconciliation at start-up and on a schedule:

```rust,no_run
# use std::time::Duration;
# use a2a_protocol_server::audit::AuditLog;
# async fn run(log: &AuditLog) -> Result<(), Box<dyn std::error::Error>> {
for chain in log.store().chains().await? {
    // 0: from the start of the chain. The age must exceed your longest
    // request, because another replica may be serving a call this one cannot see.
    log.reconcile_unresolved(&chain, 0, Duration::from_mins(10)).await?;
}
# Ok(())
# }
```

Every `call.started` with no `call` after it, and not running here, gets a
`call.unresolved` record saying its outcome is unknown. That is what an
auditor reads in place of nothing. It is safe to run twice and from several
replicas. Pass the position you last reconciled to as the second argument to
avoid rereading a long chain.

For an action that must not run unrecorded, install an `AuditedPolicy` on the
[tool loop](../building-agents/tool-loop/running.md): it writes a `tool.action` record *before*
each call and does not run a call it cannot record. That holds for a call a person approved too: its `approved` record is written
immediately before it runs, and an approved call whose record the store refuses is not run. The signed checkpoints that
make a rewritten chain detectable are only as good as where they are kept:
copy them off the machine that signs them.

## Limits

- Record times come from the application server's clock (or the database
  server's `clock_timestamp()` on PostgreSQL), not a trusted timestamping
  authority.
- A run's link from its events to its caller is kept in memory; a restart
  while a task runs leaves that task's later events without a `runSeq`, and so
  does a run forgotten because more than 65,536 runs were tracked at once. The
  link lasts for the turn: it is dropped when the task finishes or parks in
  `input-required` or `auth-required`, so a record this replica writes for the
  task between turns (a reaper's `failed`, a supersede record, the `canceled`
  event of a cancel on a parked task) carries no `runSeq`. It would otherwise
  name the caller of a turn that is over, and on a fleet, of a turn that is not
  the task's last. The event that ends a turn is still attributed to it.
- By default, appends to one tenant's chain are serialised, across replicas too
  on PostgreSQL, so a single unsharded chain's throughput is bounded by one
  transaction per append. ADR 0015 gives the measured single-chain cost: about
  9 µs per record in memory and 270 µs on a SQLite file on the machine measured.
  To scale across replicas on a shared store without per-tenant head lock
  contention, enable per-replica sharded streams (`AuditLog::with_replica_id`)
  and bind stream heads periodically with `AuditLog::merkle_checkpoint`.
