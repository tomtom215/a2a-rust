<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Delegating to Another Agent

An agent that hands work to other agents creates tasks on them, and A2A does
not link those tasks to its own. Cancel the parent and its children keep
running unless the parent's code cancels each one. In `examples/swarm`,
every child kept running when its root was cancelled and the orchestrator
had not written that cascade.

`Delegation` is that cascade. It sends the child, learns the child's task id
from the first event that names it, and cancels the child when:

- the parent cancels: the `cancel` future passed to `wait` completes, or the
  parent calls `cancel()`;
- the child's stream is lost before the child settled and could not be
  [resumed](#a-cut-stream-and-a-restarted-parent); or
- the handle is dropped before the child settled. That happens when the
  parent's own future is aborted, or when its code returns early.

A child *settles* when it reaches a terminal state, or `input-required` or
`auth-required`. In those two it is waiting for the parent, so it is handed
back rather than cancelled.

The whole life of a child that was given a [budget](#a-parents-budget-deadlines-and-meters)
and a [lease](#a-crashed-parent-leases), the two sections below:

<figure class="diagram">
<a href="../images/diagrams/cl-delegation-start.light.svg"><img class="diagram-light" src="../images/diagrams/cl-delegation-start.light.svg" alt="Delegation startup and lease renewal: the parent reserves meters with budget.grant(), calls Delegation::start_budgeted with the budget and lease, learns the child task id from the first event, and sends renew_lease every third of the lease TTL while the child runs."></a>
<a href="../images/diagrams/cl-delegation-start.dark.svg"><img class="diagram-dark" src="../images/diagrams/cl-delegation-start.dark.svg" alt=""></a>
<figcaption>Part 1: starting a budgeted delegation (<code>start_budgeted</code> with <code>Some(ttl)</code>) and keeping its lease alive. <code>start</code> alone has no grant and no renewals.</figcaption>
</figure>

<figure class="diagram">
<a href="../images/diagrams/cl-delegation-settle.light.svg"><img class="diagram-light" src="../images/diagrams/cl-delegation-settle.light.svg" alt="Delegation settlement and failure paths: if the child settles, the parent is charged the reported spend; if the parent cancels, loses the stream, or drops the handle, CancelTask is sent and the reservation is kept; if the parent disappears, the lease lapses and the worker stops the child."></a>
<a href="../images/diagrams/cl-delegation-settle.dark.svg"><img class="diagram-dark" src="../images/diagrams/cl-delegation-settle.dark.svg" alt=""></a>
<figcaption>Part 2: settlement, explicit cancellation, and lease expiry when a parent vanishes.</figcaption>
</figure>

```rust,no_run
use std::sync::Arc;
use a2a_protocol_client::ClientBuilder;
use a2a_protocol_client::delegation::{Delegation, Outcome};
use a2a_protocol_types::{Message, MessageSendParams, Part};
use a2a_protocol_extensions::failure::FailureClass;
# async fn run(parent_cancelled: impl std::future::Future<Output = ()>)
#     -> Result<(), Box<dyn std::error::Error>> {

let worker = Arc::new(ClientBuilder::new("https://worker.example.com").build()?);
let params = MessageSendParams::new(Message::user("m-1", vec![Part::text("summarise")]));

// Inside an executor, pass `ctx.cancellation_token.cancelled()`.
let child = Delegation::start(worker, params).await?;
let done = child.wait(parent_cancelled).await;

match &done.outcome {
    Outcome::Completed(_) => {
        // `Delegated` captures the final `Task` and folded `Artifact`s directly
        // from the stream — no follow-up `GetTask` RPC is needed.
        let task = done.task();
        let artifacts = done.artifacts();
        println!(
            "child {:?} finished with {} artifact(s)",
            task.map(|t| &t.id),
            artifacts.len(),
        );
    }
    Outcome::Failed { class: FailureClass::Transient, .. } => { /* retry elsewhere */ }
    Outcome::Canceled(_) => {
        println!("child canceled: {:?}", done.outcome.cancel_cause());
    }
    Outcome::Interrupted(_) => { /* it needs input: continue it by done.task_id */ }
    other => eprintln!("child {:?}: {other:?}", done.task_id),
}
# Ok(())
# }
```

To see the child's events as they arrive, call `next_event()` in a loop
instead of `wait`. The handle still tracks the child's id and state.

## Outcomes

`wait` and `wait_or_hand_off` return a `Delegated` value containing `task_id`,
`outcome`, the captured final `Task` (`done.task()`), and all folded
`Artifact`s (`done.artifacts()`, with streamed `append: true` chunks already
merged) — eliminating a follow-up `GetTask` round trip in the common case.

| Outcome | Meaning |
|---|---|
| `Completed`, `Failed`, `Canceled` | The child reached that state. `Failed` covers `failed` and `rejected` and carries its [failure class](./failure-classes.md) (`Internal` if the child declared none). For `Canceled`, `outcome.cancel_cause()` returns `Option<CancelCause>` (`CancelRequested`, `Halted`, or `LeaseLapsed`) when the agent recorded one. |
| `Interrupted` | `input-required` or `auth-required`. The child was not cancelled. |
| `Message` | The agent answered with a message and created no task. |
| `HandedOff` | Returned by `wait_or_hand_off` when a supervisor hands a journaled child over during graceful shutdown, or when another replica takes over this handle's fenced journal lease. The child keeps running and is **not** cancelled. |
| `Lost` | The stream failed or closed before the child settled, and the [resume policy](#a-cut-stream-and-a-restarted-parent) was spent without getting it back. If the child's id was known, it was sent `CancelTask`. |
| `CancelRequested` | `CancelTask` was accepted. The task it returned was not yet terminal. |
| `CancelFailed` | `CancelTask` was refused or failed. |
| `Unreachable` | A cancel was asked for before any event named the child, and none did within the id wait (`with_id_wait`, 5 s by default). No `CancelTask` could be sent. |

A child is cancelled in the tenant it was sent to (`MessageSendParams::tenant`),
not the client's default.

## Keeping a child

`detach()` stops following the child without cancelling it, and returns its
id. Use it to hand the child over, for instance to a supervisor that records
the id and `last_event_id()` durably and later calls `Delegation::reattach`.

## Fan-out groups: `DelegationGroup`

When an orchestrator fans work out to several children at once,
`DelegationGroup` supervises the whole set with bounded concurrency (default
`DEFAULT_GROUP_CONCURRENCY = 32`), deterministic outcome ordering, shared
hierarchical leases, automatic sibling cancellation, and tracked drain on exit.

Choose a `GroupPolicy` for when the group finishes:

| Policy | Behaviour |
|---|---|
| `GroupPolicy::CollectAll` | Wait for every member to settle and return all outcomes. |
| `GroupPolicy::FailFast` | Stop and cancel all remaining siblings on the first failure or start error. |
| `GroupPolicy::Quorum { required }` | Succeed as soon as `required` members succeed (`Completed` or direct `Message`), cancelling remaining siblings immediately; also stops early if quorum becomes mathematically impossible. |
| `GroupPolicy::FirstSuccess` | Stop and cancel remaining siblings as soon as any single member succeeds (equivalent to `Quorum { required: 1 }`). |

```rust,no_run
use std::sync::Arc;
use std::time::Duration;
use a2a_protocol_client::A2aClient;
use a2a_protocol_client::delegation::{
    DelegationGroup, DelegationSpec, GroupPolicy,
};
use a2a_protocol_types::{Message, MessageSendParams, Part};
# async fn fan_out(
#     workers: Vec<(String, Arc<A2aClient>)>,
#     cancel: impl std::future::Future<Output = ()>,
# ) {
let specs = workers.into_iter().map(|(label, client)| {
    let params = MessageSendParams::new(Message::user(
        uuid::Uuid::new_v4().to_string(),
        vec![Part::text("analyze shard")],
    ));
    DelegationSpec::new(label, client, params)
});

let outcome = DelegationGroup::new(GroupPolicy::Quorum { required: 2 })
    .with_max_concurrency(16)
    .with_lease_ttl(Duration::from_secs(30)) // shared hierarchical LeaseGroup
    .add_all(specs)
    .run(cancel)
    .await;

if outcome.is_ok() {
    for (label, artifact) in outcome.artifacts() {
        println!("{label}: artifact {}", artifact.id);
    }
}
# }
```

`GroupOutcome` exposes `is_ok()`, `succeeded()`, `succeeded_count()`, `tasks()`,
`artifacts()`, per-member `members` (each carrying `MemberResult::{Settled,
StartFailed, Skipped}` in insertion order), and `drain_report`. Use
`run_or_hand_off(cancel, hand_off)` when a supervisor should hand journaled
members over cleanly on shutdown instead of cancelling them.

For already-opened handles, build a group with
`DelegationGroup::from_delegations(policy, members)`.

## A cut stream and a restarted parent

A connection that ends before the child settled (a reset, a proxy rollout,
the idle timeout) used to cancel the child, and in a tree of delegations
the cancel went on down. Now `wait` first reopens the stream from the last
event id, under a `ResumePolicy`: by default five attempts, 200 ms apart and
doubling to 5 s, inside 30 s of one loss. If the subscription is refused it
reads the task, because a task that settled while the stream was down cannot
be subscribed to and is reported as what it became, not as `Lost`. Only a
child still running after the policy is spent is cancelled.

- An attempt that gets a stream and loses it again without the position
  moving counts as spent, so a server that accepts and drops a subscription
  is not asked for ever. A stream that worked starts the count again.
- A stream has worked when its position advanced, or when it delivered an
  event and stayed open for `healthy_after` (five seconds by default). The
  second rule is for gRPC and WebSocket streams, which carry no event ids: a
  long, quiet child that an idle timeout cuts every minute is followed for as
  long as it lives, while a server that sends its snapshot and drops the
  stream at once still exhausts the policy.
- The waits are shortened by up to half, at random, so that a fleet whose
  streams a rollout cut in the same instant does not come back in the same
  instant. `ResumePolicy::with_jitter(false)` pins them.
- `with_resume(ResumePolicy::none())` restores the old behaviour: the first
  loss cancels the child.

A supervisor that restarts can follow its child again:

```rust,no_run
use std::sync::Arc;
use a2a_protocol_client::{A2aClient, delegation::Delegation};
# async fn run(
#     client: Arc<A2aClient>,
#     child: Delegation,
#     parent_cancelled: tokio::sync::oneshot::Receiver<()>,
# ) -> Result<(), Box<dyn std::error::Error>> {
// Before it stops: record these two.
let id = child.task_id().map(str::to_owned);
let position = child.last_event_id().map(str::to_owned);
child.detach();
// After it restarts:
if let Some(id) = id {
    let child = Delegation::reattach(client, None, id, position).await?;
    let done = child.wait(async { let _ = parent_cancelled.await; }).await;
    println!("{:?}", done.outcome);
}
# Ok(())
# }
```

A child that settled in the meantime comes back already settled. By default a
budget grant is not restored (`persist_budget` is `false`), because the
parent's in-memory meter died with the process and the reservation stays spent;
see [opt-in encrypted payload and budget persistence](#multi-replica-recovery-fenced-journals-and-supervisorrecovery)
below to restore remaining child budget across restarts. A lease is renewed
again if `reattach_with` is given one (below).

## Remembering children across restarts: the journal

`reattach` needs the id and the position, and a supervisor that dies between
sending the message and recording them has neither. A `DelegationJournal`
([ADR 0030](../reference/adrs.md)) is the record that outlives the process.
`Delegation::start_journaled` writes it before the message is sent, and sends
nothing if the journal cannot store it; the child's id and position follow as
events arrive, and the record is settled with the outcome however the
delegation ends.

```rust,no_run
use std::sync::Arc;
use a2a_protocol_client::{A2aClient, delegation::{Delegation, DelegationOptions}};
use a2a_protocol_extensions::delegation_journal::{DelegationJournal, InMemoryDelegationJournal};
use a2a_protocol_types::{Message, MessageSendParams, Part};
# async fn run(client: Arc<A2aClient>) -> Result<(), Box<dyn std::error::Error>> {
let journal: Arc<dyn DelegationJournal> = Arc::new(InMemoryDelegationJournal::new());

// Start: the record is written before the message goes out.
let params = MessageSendParams::new(Message::user("m-1", vec![Part::text("summarise")]));
let child = Delegation::start_journaled(
    Arc::clone(&client), params, Arc::clone(&journal), "orchestrator-1", "https://worker.example.com",
).await?;
# drop(child);

// After a restart: pick up what is still open. Reattach every record first
// and wait on the children afterwards (see below).
let mut children = Vec::new();
for record in journal.open("orchestrator-1").await? {
    if let Some(task_id) = record.task_id.clone() {
        match Delegation::reattach_with(
            Arc::clone(&client), record.tenant.clone(), task_id, record.last_event_id.clone(),
            DelegationOptions::new().with_journal_record(Arc::clone(&journal), &record.id),
        )
        .await
        {
            Ok(child) => children.push(child),
            // Not `?`: returning here would drop the children already
            // reattached, and a dropped handle cancels its child.
            Err(e) => eprintln!("record {} stays open: {e}", record.id),
        }
    }
    // A record with no task id died before the child was named. Unless
    // `with_persist_params(true)` was enabled for `SupervisorRecovery`, resend
    // the original message under the record's idempotency key so the agent
    // replays the existing task rather than starting another:
    //   Delegation::start_with(Arc::clone(&client), the_first_message,
    //       DelegationOptions::new().resending(Arc::clone(&journal), record))
}
let mut waiting = tokio::task::JoinSet::new();
for child in children {
    waiting.spawn(child.wait(std::future::pending()));
}
while let Some(done) = waiting.join_next().await {
    println!("{:?}", done?.outcome);
}
# Ok(())
# }
```

**When reattaching manually, reattach every open record before waiting on any,
and never use `?` while holding live handles.** A child's handle is what drives
its lease renewal (`DelegationOptions::with_lease`), so awaiting one child to
completion before reattaching the rest lets the remaining children's leases
lapse. Likewise, dropping an unsettled handle cancels its child, so an early
return via `?` on one failed reattach cancels every child already reattached in
the loop — log the error and continue so the record stays open for a later pass.
Size your lease TTL comfortably above your supervisor's restart and failover
window so reattached renewals reach workers before leases lapse.

For multi-replica deployments and large open sets, prefer
[`SupervisorRecovery`](#multi-replica-recovery-fenced-journals-and-supervisorrecovery)
and [`DelegationGroup::run_or_hand_off`](#fan-out-groups-delegationgroup),
which claim open records in bounded pages, drive them concurrently without
accidental drops, and fence ownership across replicas.

**By default**, a journal record stores only ids, keys, positions, and an
outcome label — **no message text, no budget payload, and no credentials**
(`persist_params = false`, `persist_budget = false`). Opt in to
`with_persist_params(true)` and `with_persist_budget(true)` (ideally with an
AEAD `JournalCipher`) when you want automated recovery to resend unnamed
children and restore remaining budget across restarts.

A journal write that fails after the start is logged and does not stop the
delegation, and neither does one that stalls: each write is given five seconds,
then dropped, and none is tried again for two, so a slow journal database
bounds its impact per delegation. (The initial record written before sending
shares that five-second timeout; past it, nothing is sent and the call returns
a timeout.) The stored position can lag the stream by up to two seconds, so a
reattach may replay a few events. Settled records stay until `purge_settled`
removes them.

`InMemoryDelegationJournal` serves one process. For durable recovery across
restarts use `PostgresDelegationJournal` (the server crate's `postgres`
feature) across multiple replicas, `SqliteDelegationJournal` (the `sqlite`
feature) on a single host, or implement `DelegationJournal` over your own
store. Both SQL stores use the `a2a_delegations` table with the same schema,
including the fencing and optional persistence columns (`group_id`,
`holder_id`, `lease_until_ms`, `fence_epoch`, `params_blob`, `budget_blob`).

### Multi-replica recovery: fenced journals and `SupervisorRecovery`

When several supervisor replicas share a `PostgresDelegationJournal` (or any
fenced journal), unfenced `open()` risks two replicas adopting the same child
at once. Fenced ownership eliminates split-brain:

- **Fenced leases and epochs:** Start delegations with
  `DelegationOptions::with_fenced_journal(journal, owner, agent, holder_id,
  lease_ttl)` (or reattach/resend with `with_fenced_journal_record` /
  `resending_fenced`). Each record carries `(holder_id, lease_until_ms,
  fence_epoch)`, and the active handle renews its journal lease automatically
  every third of `lease_ttl`. If a replica pauses past its lease and a newer
  replica claims the record via paginated `DelegationJournal::claim_open`
  (bumping `fence_epoch`), the stale handle detects fencing and exits
  `wait_or_hand_off` with `Outcome::HandedOff` without cancelling the child.
- **Encrypted payload & budget snapshots:** Enable
  `DelegationOptions::with_persist_params(true)` and
  `DelegationOptions::with_persist_budget(true)` alongside
  `with_journal_cipher(Aes256GcmJournalCipher::new("v1", key)?.into_arc())`
  (AES-256-GCM bound to `(record_id, owner, tenant, field)`, with key rotation
  via `.with_key(old_id, old_key)?`, available whenever `ring` is compiled in
  via default features `tls-rustls` or `webhook`).
- **Automated recovery driver (`SupervisorRecovery`):** Claims unclaimed or
  expired open records in bounded pages (`claim_open`), resends unnamed
  records from `params_blob` (or a fallback `ParamsProvider`), reattaches
  running records with restored budget snapshots, fetches terminal tasks to
  settle records that finished during downtime, and hands off cleanly when the
  recovering replica shuts down:

```rust,no_run
use std::sync::Arc;
use std::time::Duration;
use a2a_protocol_client::ClientBuilder;
use a2a_protocol_client::delegation::{
    Aes256GcmJournalCipher, ClientResolver, FnClientResolver,
    SupervisorRecovery, SupervisorRecoveryConfig,
};
use a2a_protocol_extensions::delegation_journal::DelegationJournal;
use a2a_protocol_types::cipher::AeadCipher;
# async fn recover(
#     journal: Arc<dyn DelegationJournal>,
#     key: [u8; 32],
#     shutdown: impl std::future::Future<Output = ()> + Send,
# ) -> Result<(), Box<dyn std::error::Error>> {
let cipher: Arc<dyn AeadCipher> = Aes256GcmJournalCipher::new("v1", key)?.into_arc();
let resolver: Arc<dyn ClientResolver> = Arc::new(FnClientResolver::new(|agent, _tenant| {
    Ok(Arc::new(ClientBuilder::new(agent).build()?))
}));

let config = SupervisorRecoveryConfig::new()
    .with_claim_lease_ttl(Duration::from_secs(30)) // default: 30s
    .with_child_lease_ttl(Duration::from_secs(60)) // shared LeaseGroup by default
    .with_batch_size(32)                           // default: 32 per claim_open page
    .with_max_concurrency(32)                      // default: 32 concurrent children
    .with_cipher(cipher);

let recovery = SupervisorRecovery::new(journal, "orchestrator-1", "replica-b", resolver)
    .with_config(config);

// Run continuously until graceful shutdown (or call `recover_once(shutdown)` for one pass):
recovery
    .run(shutdown, |recovered| {
        println!("record {}: {:?}", recovered.record.id, recovered.result);
    })
    .await?;
# Ok(())
# }
```

### When the child's server hands its turn back

A worker whose executor opts in (`AgentExecutor::resumes_after_hand_off`, on
a store with turn claims) does not fail a long turn when it is redeployed: it
leaves the task `working`, marked `a2a-rust.com/hand-off`, and the turn runs
again when its caller sends it again ([ADR 0054](../reference/adrs.md)). A
`Delegation` does that automatically: it resends the original message with a
new message id to the same task and follows the new stream, at most three times
per child by default, after 1, 2 and 4 seconds. Set the bound with
`DelegationOptions::with_hand_off(HandOffPolicy::new(..))`, or opt out with
`HandOffPolicy::never()`. A handle that reattached after a restart without
persisted params (`persist_params = false`, the default) has no message to
resend and treats the hand-off mark as a lost stream; enabling
`with_persist_params(true)` lets `SupervisorRecovery` restore the message for
continuation.

### Shutting down on purpose: hand the children over

A parent that is stopped for a redeploy fires its cancellation token, and a
`wait` that is given that token as its cancel signal cancels the child. For a
child with a journal record that throws away what the record exists for.
`wait_or_hand_off` takes a second future, the supervisor's own shutdown signal:

```rust,no_run
use std::sync::Arc;
use a2a_protocol_client::delegation::{Delegation, Outcome};
# async fn run(
#     child: Delegation,
#     cancelled: impl std::future::Future<Output = ()>,
#     shutting_down: impl std::future::Future<Output = ()>,
# ) {
let done = child.wait_or_hand_off(cancelled, shutting_down).await;
if matches!(done.outcome, Outcome::HandedOff) {
    // The child still runs and its record is still open: the next supervisor
    // finds it with `journal.open(owner)` / `SupervisorRecovery` and reattaches.
}
# }
```

When the hand-off future fires first and the delegation has a journal record,
the child is left running, progress is persisted, any fenced claim is released,
and the outcome is `Outcome::HandedOff`. Without a record nothing could find
the child again, so the hand-off cancels it as `wait` would. A cancel that is
not a hand-off still cancels and settles the record. `wait` is
`wait_or_hand_off` with a future that never fires.

### One value for what a delegation is given

`DelegationOptions` composes every per-child capability in one value:
standalone or hierarchical leases (`with_lease`, `with_lease_group`,
`with_renewal_wheel`), budgets (`with_budget`), plain or fenced journals
(`with_journal`, `with_fenced_journal`, `with_journal_record`,
`with_fenced_journal_record`, `resending`, `resending_fenced`,
`with_journal_group_id`), optional encrypted snapshots (`with_persist_params`,
`with_persist_budget`, `with_journal_cipher`), job ancestry (`with_lineage`,
[ADR 0034](../reference/adrs.md)), bounded drop cancellation
(`with_cancellation_drain`), and stream resume / hand-off policies
(`with_resume`, `with_id_wait`, `with_hand_off`):

```rust,no_run
use std::sync::Arc;
use std::time::Duration;
use a2a_protocol_client::{A2aClient, delegation::{Delegation, DelegationOptions}};
use a2a_protocol_extensions::delegation_journal::DelegationJournal;
use a2a_protocol_types::MessageSendParams;
# async fn run(
#     client: Arc<A2aClient>,
#     params: MessageSendParams,
#     journal: Arc<dyn DelegationJournal>,
# ) -> Result<(), Box<dyn std::error::Error>> {
let child = Delegation::start_with(
    client,
    params,
    DelegationOptions::new()
        .with_journal(journal, "orchestrator-1", "https://worker.example.com")
        .with_lease(Duration::from_secs(60)),
)
.await?;
# let _ = child;
# Ok(())
# }
```

`start_with` and `reattach_with` take the same value; `start_leased`,
`start_budgeted` and `start_journaled` call it. A manual `reattach_with` cannot
write a new record or restore a live in-memory `ChildGrant` (use
`SupervisorRecovery` with `with_persist_budget(true)` to restore persisted
budget snapshots across restarts), and returns `ClientError::Config` before
sending anything if given start-only options. A supervisor that restarts must
give `reattach_with` the lease (`.with_lease(ttl)` or `.with_lease_group(..)`)
of a child it started with one: renewal restarts from the moment the handle
exists, and the lease lapses after its TTL without it.

## A crashed parent: leases

The handle dies with its process, so on its own it cannot cancel the child
of a parent that crashed, hung or was partitioned away. A lease can
([ADR 0020](../reference/adrs.md)): `Delegation::start_leased` grants the child
a time to live and renews it on a jittered `RenewalWheel` every third of its
TTL (`±15%` jitter, with immediate/reattached renewals staggered across
`0..=min(ttl / 10, 500 ms)` to prevent post-restart thundering herds). Renewals
stop immediately on permanent errors (`401`, `403`, `404`, `410`,
`AuthRequired`, `HALTED`, `TaskNotFound`, `UnsupportedOperation`) instead of
retrying indefinitely. An agent built with
`RequestHandlerBuilder::with_lease_store` stops a child whose lease lapses, so
a parent that goes quiet leaves a child that stops within about one TTL.

```rust,no_run
use std::sync::Arc;
use std::time::Duration;
use a2a_protocol_client::{ClientBuilder, delegation::Delegation};
use a2a_protocol_types::{Message, MessageSendParams, Part};
# async fn run() -> Result<(), Box<dyn std::error::Error>> {
let worker = Arc::new(ClientBuilder::new("https://worker.example.com").build()?);
let params = MessageSendParams::new(Message::user("m-1", vec![Part::text("summarise")]));
let child = Delegation::start_leased(worker, params, Duration::from_secs(30)).await?;
# let _ = child;
# Ok(())
# }
```

### Scaling leases: `LeaseGroup`, `RenewalWheel`, and server `LeaseWatch`

Independent per-child heartbeats scale poorly when a supervisor fans out to
thousands of children. Three mechanisms keep renewal overhead flat on both
sides:

- **Hierarchical `LeaseGroup` (client + server):** Create one shared
  `LeaseGroup::new(ttl).into_arc()` and pass it to
  `DelegationOptions::with_lease_group` (or set `.with_lease_ttl(ttl)` on a
  `DelegationGroup`). Every child carries a `LeaseGroupGrant` referencing the
  group id (`LEASE_GROUP_EXTENSION_URI`), while the client sends **one**
  periodic `A2aClient::renew_lease_group` heartbeat per `(worker, tenant)`
  target — O(1) heartbeats whether the group holds 10 or 10,000 children.
  Dropping the last `Arc<LeaseGroup>` stops group heartbeats so every member
  expires within `ttl`.
- **Shared `RenewalWheel` (client):** Pass a shared `Arc<RenewalWheel>` via
  `DelegationOptions::with_renewal_wheel` or `LeaseGroup::with_wheel` to
  multiplex all renewals onto a single background deadline-wheel task with
  bounded in-flight RPC concurrency (`DEFAULT_WHEEL_CONCURRENCY = 64`), `±15%`
  jitter, and restart stagger.
- **Deadline-wheel `LeaseWatch` (server):** On the agent side, `LeaseWatch`
  schedules each watched task and lease group in a min-heap ordered by its own
  `check_interval(ttl)`, polling only due entries via `LeaseStore::lapsed_many`
  and `LeaseStore::group_lapsed_many` (avoiding full-set scans when short and
  long leases coexist) and batching turn-end cleanup through
  `LeaseStore::release_fenced_many`.

```rust,no_run
use std::sync::Arc;
use std::time::Duration;
use a2a_protocol_client::{
    A2aClient,
    delegation::{Delegation, DelegationOptions, LeaseGroup, RenewalWheel},
};
use a2a_protocol_types::MessageSendParams;
# async fn start_many(worker: Arc<A2aClient>, batch: Vec<MessageSendParams>) -> Result<(), Box<dyn std::error::Error>> {
let wheel = Arc::new(RenewalWheel::new());
let lease_group = LeaseGroup::new(Duration::from_secs(30))
    .with_wheel(Arc::clone(&wheel))
    .into_arc();

for params in batch {
    let _child = Delegation::start_with(
        Arc::clone(&worker),
        params,
        DelegationOptions::new().with_lease_group(Arc::clone(&lease_group)),
    )
    .await?;
}
// All children on `worker` share a single periodic `renew_lease_group` heartbeat.
# Ok(())
# }
```

The agent side, sharing one store across replicas. Open the lease store on
the task store's database (here its pool), after the task store: a grant made
during a turn then checks, in the statement that grants it, that the turn
still holds its claim on the task, so a send that lost its task to another
replica cannot replace that replica's lease. Each database that keeps turn
claims has an identity, written once when a task store first opens it;
`Profile::Production` and `Profile::DurableProduction` refuse a shared lease
store unless it names the same identity as the handler's claims
(`LeaseStore::claim_authority`, `TurnClaimStore::authority`). A claims table in
the lease store's own database is not enough: two databases set up apart each
have one.

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
# struct MyAgent;
# agent_executor!(MyAgent, |_ctx, _queue| async { Ok(()) });
# async fn agent(pool: sqlx::PgPool) -> Result<(), Box<dyn std::error::Error>> {
use a2a_swarm::PostgresLeaseStore;

let handler = RequestHandlerBuilder::new(MyAgent)
    .with_lease_store(PostgresLeaseStore::from_pool(pool).await?)
    .build()?;
# let _ = handler;
# Ok(())
# }
```

On the wire, standalone delegations renew via `A2aClient::renew_lease_status`,
which sends `GetTask` activating `LEASE_EXTENSION_URI` and
`LEASE_RENEWAL_ONLY_URI` ([ADR 0044](../reference/adrs.md)) so the server
returns only the task's id, context, and status without history, artifacts, or
metadata. Hierarchical `LeaseGroup` heartbeats call
`A2aClient::renew_lease_group` (adding `LEASE_GROUP_EXTENSION_URI`). Callers
who want the full task snapshot during manual renewal can still use
`A2aClient::renew_lease`; a plain `get_task` renews nothing. Over WebSocket
the extension header is sent only with the upgrade, so ask for the lease
extensions when connecting (`WebSocketTransportConfig::with_extensions`). An
agent that grants no leases ignores the grant. One that does refuses a TTL
under 1 second, or over its `with_max_lease_ttl` (an hour by default), with
`InvalidParams`, and starts no child. `detach()` stops standalone renewals too:
a detached leased child stops once its lease lapses.

A child parked at `input-required` or `auth-required` has no running turn
to stop. On an agent with turn claims (the SQL task stores' own, or
`with_turn_claims`), the claim reaper cancels it once its lease has lapsed,
at its next look (one claim time to live, 15 seconds by default), with the
cause `lease-lapsed`, through the executor's `cancel` hook. A renewal that
reaches the agent before the reaper commits to the cancel keeps the child; one
that arrives after is refused, so renewal does not report a lease the
child no longer has. The SDK does not promise the hook runs once: if the
replica ending the child dies, or loses the task's claim, while the hook runs,
another replica runs it again, so make it idempotent, as a repeated
`CancelTask` already requires. Without turn claims a parked child waits for
its parent, a `CancelTask`, or a retention policy's `parked_max_age`
([ADR 0020](../reference/adrs.md)).

Whose clock decides: `PostgresLeaseStore` takes a lease's deadline from the
database's `now()` for the grant and for every renewal, and asks the database
whether it has passed, so replicas whose wall clocks differ cannot shorten or
stretch a lease. `InMemoryLeaseStore` serves one process and uses that process's
clock. A `LeaseStore` of your own that keeps time itself overrides
`LeaseStore::lapsed` and may ignore the `deadline_ms` and `now_ms` it is passed;
one that does not is judged on the owning replica's clock, as before.

## A parent's budget: deadlines and meters

A child can also outlive its parent's *deadline*, or spend more than the
parent had. A budget prevents both ([ADR 0023](../reference/adrs.md)). Every agent built on this SDK
holds a turn to the deadline its caller sent, and a turn the deadline stops
ends `failed`, classed `budget-exhausted`. Inside an executor,
`ctx.budget()` is `Some` when the caller's message carried a budget and `None`
when it did not. When it is `Some`, it is the turn's account: what is left,
`charge` for what was spent, and `grant` to carve a child's budget out of it.

```rust,no_run
use std::sync::Arc;
use a2a_protocol_client::{A2aClient, delegation::Delegation};
use a2a_protocol_extensions::budget::{Budget, BudgetHandle};
use a2a_protocol_types::{Message, MessageSendParams, Part};
# async fn run(budget: &BudgetHandle, worker: Arc<A2aClient>)
#     -> Result<(), Box<dyn std::error::Error>> {
// Up to 20,000 of this turn's tokens, and all the time it has left less a
// reserve for transit and wrap-up.
let grant = budget.grant(&Budget::new().with_meter("tokens", 20_000)?)?;
let params = MessageSendParams::new(Message::user("m-1", vec![Part::text("summarise")]));
let child = Delegation::start_budgeted(worker, params, grant, None).await?;
let done = child.wait(std::future::pending()).await;
// The parent has been charged what the child reported spending.
# let _ = done;
# Ok(())
# }
```

A grant reserves each meter from the parent at once, so ten children
cannot each be given the whole. A meter the request does not name goes to
the child as 0, so a child cannot spend outside the parent's budget by
leaving it out. Each status update the child's agent writes carries what is
left and spent, under `a2a-rust.com/budget` in its `metadata`. When the
update that settles the child reports its spend, the parent is charged that
in place of the reservation. Any other ending (a lost stream, a cancel, a
detached or dropped handle) refunds nothing. If `start_budgeted` itself fails,
the reservation goes back to the parent only when the error proves the send
was not accepted (`ClientError::proves_not_accepted`): the client refused it
before sending (an unusable endpoint, an open circuit, a message with no
parts), or the answer says on the wire that it was refused before any work
(this SDK's `NOT_ACCEPTED` mark, its typed halt or keys refusal). A retry
hint alone (`429`, a `503` naming a delay, a `RetryInfo` delay) is not
proof. Those wire refusals are the peer's word; a client built with
`ClientBuilder::with_refusal_trust(RefusalTrust::LocalOnly)` trusts only its
own, and keeps the reservation after any refusal from a peer. After any
other error a child may be running, and the reservation
is kept as spent: a gateway can answer `400` or `403` after forwarding the
send, and a peer can answer with any A2A error code after it stored the task
(the official Python `a2a-sdk` returns whatever its executor raised, under
its code). A journal record is settled `not_started` on the same proof only. Pass `Some(ttl)` as
the last argument to grant a lease as well.

The SDK's tool loop charges each model reply's reported token usage to the
`tokens` meter and stops the run once it is spent.

## Steering a child while it works

A child that is running can be told something without being cancelled: the
agent must take steering ([Steering a Running Task](../building-agents/steering.md),
[ADR 0036](../reference/adrs.md); its card declares
`https://a2a-rust.com/extensions/steering/v1`). `Delegation::steer(message)`
sends the message to the child's task, once an event has named it;
`Delegation::steer_handle()` gives an owned handle for steering from another
task while the delegation is awaited; and `steer_all(&children, || message)`
sends one to each of several children at once and returns what became of each,
in order, none stopping another. The reply is `Steering::Delivered` (and where:
`Inbox`, `HandedOff` or `Replayed`), or `Steering::NotSteered` when the child
was not running and the message was handled as any other. It never says the
child acted on it.

## Graceful shutdown and drop cancellation: `CancellationDrain`

Dropping an unsettled `Delegation` handle (for example when a request future is
aborted or returns early) does **not** fire an untracked, unbounded burst of
detached tasks. Instead, drop-triggered `CancelTask` RPCs route through a
bounded, awaitable `CancellationDrain` (the process-wide
`CancellationDrain::default_shared()` by default, or an explicit drain passed
via `DelegationOptions::with_cancellation_drain` /
`DelegationGroup::with_cancellation_drain`):

- **Bounded concurrency:** at most `DEFAULT_DRAIN_CONCURRENCY` (**64**)
  concurrent `CancelTask` RPCs per drain (`CancellationDrain::new(max)`).
- **Bounded queue:** at most `DEFAULT_DRAIN_QUEUE_CAP` (**4,096**) queued
  cancellations before shedding overflow (`CancellationDrain::with_limits`).
- **Awaitable shutdown flush:** call `drain.drain(timeout).await` during
  graceful shutdown to wait for in-flight cancels and inspect `DrainReport`
  (`completed`, `remaining`, `overflowed`, `dropped_without_runtime`, and
  `is_drained()`):

```rust,no_run
use std::time::Duration;
use a2a_protocol_client::delegation::{CancellationDrain, DelegationOptions};
# async fn shutdown_example() {
let drain = CancellationDrain::new(64);
let _opts = DelegationOptions::new().with_cancellation_drain(drain.clone());

// During shutdown, wait up to 10 s for any drop-triggered cancels to land:
let report = drain.drain(Duration::from_secs(10)).await;
if !report.is_drained() || report.overflowed > 0 || report.dropped_without_runtime > 0 {
    eprintln!("incomplete cancellation drain: {report:?}");
}
# }
```

`DelegationGroup::run` automatically awaits its drain (up to
`with_drain_timeout`, 10 s by default) before returning `GroupOutcome`.

## What it does not cover

- **An agent that does not implement the budget.** It ignores the budget
  and reports no spend, so its child is bounded only by its own limits,
  and the parent is charged the whole reservation.
- **A drop outside a Tokio runtime.** `CancellationDrain` schedules drop-time
  cancels on the active Tokio runtime. If a handle is dropped outside a
  runtime, no `CancelTask` is sent; the drop increments
  `DrainReport::dropped_without_runtime` and logs a warning when the `tracing`
  feature is on.
- **A child that stays silent.** A child the agent created but never
  announced cannot be cancelled by id. The handle waits up to the id wait
  for its first event, then reports `Unreachable`.
