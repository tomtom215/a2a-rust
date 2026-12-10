<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Human Oversight

This chapter covers four ways a person stays in control of agents built on
this SDK:

- **Stop it:** halt one job, one tenant or the whole server — in-process or over
  the opt-in authenticated admin control plane.
- **Steer it:** redirect a running task mid-turn without killing its progress
  ([Steering a Running Task](../building-agents/steering.md)).
- **Ask first:** an agent waits for a named person (or a quorum) to approve an
  exact action.
- **Stop what it started:** cancelling, halting, or crashing a parent stops the
  tree of tasks it delegated to other agents.

The EU AI Act asks a high-risk AI system to let a person interrupt it
(Article 14(4)(e)) and to override or reverse its output (14(4)(d)). How
far these features go toward each provision, and what is left, is in the
[control map](https://github.com/tomtom215/a2a-rust/blob/main/docs/compliance/control-map.md).

## Halting

```rust,no_run
use a2a_protocol_server::{HaltScope, RequestHandler};
# async fn admin(handler: &RequestHandler) -> Result<(), a2a_protocol_server::ServerError> {
// One tenant: its new sends are refused, and every task of it that is
// running is stopped.
let report = handler
    .halt(HaltScope::Tenant("acme".into()), "oncall:alice", "runaway spend, INC-4411")
    .await;
println!("stopped {} tasks", report.stopped.len());

// Later:
handler.resume(HaltScope::Tenant("acme".into()), "oncall:alice").await?;

// Everything:
handler.halt(HaltScope::All, "oncall:alice", "model provider incident").await;
# Ok(())
# }
```

While a scope is halted:

- **New sends are refused,** including sends that would continue a waiting task.
  HTTP+JSON answers `503` with status `UNAVAILABLE`, gRPC and SLIMRPC
  `UNAVAILABLE`, and JSON-RPC an internal error. Each message reads `halted: <reason>`,
  and on every binding the error carries a `google.rpc.ErrorInfo` detail with
  `reason` `HALTED` and `domain` `a2a-rust.com`
  (`a2a_protocol_server::HALTED_REASON`), so a caller in any language can tell
  a halt from a fault.
- **Running tasks are stopped.** Each task's cancellation token fires. An
  executor that returns on it without a terminal state has its task ended
  `canceled` by its `cancel` hook. (A shutdown, by contrast, ends such a task
  `failed`, failure class `transient`: see
  [graceful shutdown](production/graceful-shutdown.md).) An executor that uses a
  [`Delegation`](../client/delegation.md) for its sub-tasks cancels them too.
- **Reads and cancels are still served,** so whoever halted it can see what
  stopped.

With the [audit trail](./audit.md), each halt is a `halt` record naming the
operator (`by`), the reason, and the ids of the tasks it stopped. A resume
that lifts a halt is a `halt` record with `action` `resume` and the operator.

### Halting one job

A job is a tree of tasks across agents. Each task carries its job's
**lineage** (ADR 0034): the job's `root`, its `depth` below the first task,
and optionally its parent task's id, in `Message.metadata` under
`a2a-rust.com/lineage`. A task sent without one starts a job of its own,
whose root is its `contextId`, so a job needs no setup. Halting the root
stops the job's running tasks on every replica sharing the halt store, and
refuses its new sends, without touching any other job of the tenant:

```rust,no_run
use a2a_protocol_server::{HaltScope, RequestHandler};
# async fn admin(handler: &RequestHandler) -> Result<(), a2a_protocol_server::ServerError> {
// What would stop here, with each task's depth and parent:
for (task, lineage) in handler.running_in_root("acme", "job-42").await {
    println!("{task} at depth {}", lineage.depth);
}
handler
    .halt(HaltScope::root("acme", "job-42"), "oncall:alice", "job loops, INC-4412")
    .await;
handler.resume(HaltScope::root("acme", "job-42"), "oncall:alice").await?;
# Ok(())
# }
```

For the halt to reach a child on another agent, the parent gives the child
its lineage. In an executor, `ctx.child_lineage()?` is the job's lineage one
level down with this task as the parent; pass it to
`DelegationOptions::with_lineage`, or attach it to the child's message with
`Lineage::attach`. A child server that shares the halt store stops the child
itself; one that does not still loses it to the parent's cascade, since the
halted parent's `Delegation` cancels its children.

- The scope is `(tenant, root)`: tenant B's halt of a root never stops
  tenant A's job of the same name.
- A lineage is the caller's claim. It scopes halts and labels spans
  (`a2a.lineage.root`, `a2a.lineage.depth`); it authorizes nothing.
- A task's lineage is fixed when it is created and recorded in its
  `Task.metadata`; a continuation that names another root is refused. A
  lineage deeper than 16, or malformed, is refused as invalid params before
  any work.
- `a2a_protocol_extensions::lineage::tree` arranges tasks gathered from every
  agent (from `ListTasks`, say) into the job's tree.
- **Upgrading:** a replica of 0.15 or older cannot read a root halt's row in
  a shared halt store and stops reading the store. Give root halts only once
  every replica sharing the store runs 0.16 or newer. A 0.16+ replica reads a
  scope it does not know as a halt of everything.

The wire contract, for an agent written in another language, is the
[swarm extensions reference](../reference/swarm-extensions.md).

### Admin control plane (HTTP, gRPC, and CLI)

Calling `handler.halt` and `handler.resume` from your own internal route, signal
handler, or feature-flag watcher always works. When you want a ready-made
network control plane, the SDK also ships an opt-in, fail-closed authenticated
control plane (`AdminControlPlane`), off by default:

- **Fail-closed authentication:** `AdminControlPlane::new(handler, auth)`
  refuses any interceptor whose `ServerInterceptor::authenticates()` returns
  `false` and authenticates every request before buffering its body or touching
  handler state. Call `.require_caller_identity(true)` to require a non-empty
  authenticated identity (`403` / `PERMISSION_DENIED` otherwise), and
  `.with_interceptor(...)` to add authorization or rate limiting.
- **Mounting:** serve it on a dedicated internal or loopback listener with
  `AdminDispatcher::new(control)`, or opt in on an existing dispatcher via
  `RestDispatcher::with_admin`, `CombinedDispatcher::with_admin`, or
  `GrpcDispatcher::with_admin` (behind the `grpc` feature).
- **Endpoints:**
  - HTTP: `GET /admin/v1/halts`, `POST /admin/v1/halts`,
    `DELETE /admin/v1/halts`, and `GET /admin/v1/leases` (optional `?tenant=`
    and `?limit=`).
  - gRPC (`grpc` feature): `a2a.admin.v1.AdminService`
    (`ListHalts`, `Halt`, `Resume`, `ListLeases`), plus HTTP `/admin/v1/*` on
    the gRPC listener.
- **Clients and CLI:** Rust fleet supervisors can call
  `a2a_protocol_client::admin::AdminClient` (HTTP) or `AdminGrpcClient`
  (`grpc` feature) without depending on `a2a-protocol-server`. Operators can
  drive the same endpoints from `a2a-cli`:

```rust,no_run
use std::sync::Arc;
use a2a_protocol_server::dispatch::{AdminControlPlane, AdminDispatcher};
use a2a_protocol_server::serve::{Server, shutdown_signal};
use a2a_protocol_server::{BearerTokenAuthInterceptor, RequestHandler};
# async fn serve_admin(handler: Arc<RequestHandler>) -> Result<(), Box<dyn std::error::Error>> {
let admin_auth = BearerTokenAuthInterceptor::with_labelled_tokens([
    ("admin-token-for-oncall", "oncall:alice"),
]);
let control = AdminControlPlane::new(Arc::clone(&handler), admin_auth)?
    .require_caller_identity(true)?;

// Serve on an isolated internal listener (or pass `control` to
// `RestDispatcher::with_admin` / `CombinedDispatcher::with_admin` / `GrpcDispatcher::with_admin`).
Server::bind("127.0.0.1:9090")
    .await?
    .serve_with_shutdown(AdminDispatcher::new(control), shutdown_signal())
    .await
    .into_result()?;
# Ok(())
# }
```

```sh
# Halt one tenant, list active halts, lift a root halt, and inspect active leases
a2a halt https://agent.internal:9090 --reason "runaway spend, INC-4411" --tenant acme \
  --header-env Authorization=ADMIN_AUTH
a2a halt https://agent.internal:9090 --list --header-env Authorization=ADMIN_AUTH
a2a resume https://agent.internal:9090 --tenant acme --root job-42 \
  --header-env Authorization=ADMIN_AUTH
a2a leases https://agent.internal:9090 --tenant acme --limit 50 \
  --header-env Authorization=ADMIN_AUTH
```

Pass `--binding grpc` to target `a2a.admin.v1.AdminService`, and `--by ACTOR`
to record an explicit operator label (by default the server attributes the
action to the authenticated caller identity).

### Limits

- **Without a halt store, a halt holds in one process.** It is then not
  persisted: halt every replica, and halt again after a restart. With one
  (`RequestHandlerBuilder::with_halt_store`, ADR 0019), a halt given to any
  replica stops every replica sharing the store, and a restarted process
  comes back halted. `PostgresHaltStore` and `InMemoryHaltStore` push the
  halt with the write (`LISTEN`/`NOTIFY` for PostgreSQL, ADR 0024), so it
  arrives about one notification round trip after it commits; a store that
  does not push, and a lost notification, fall back to the poll
  (`with_halt_poll_interval`, one second by default). A `CancelTask` on a
  replica that does not run the task is pushed the same way to the one that
  does, whose executor's token fires; streams open there end without the
  `Canceled` frame, and a `GetTask` reads `canceled`. Use `PostgresHaltStore` across replicas and
  `SqliteHaltStore` for one process. A halt the store cannot take still
  holds where it was given (`HaltReport::persisted` is `Some(false)`) and
  is written again on every poll; a resume it cannot take lifts nothing
  and returns an error. Until the store has been read once, a process
  refuses sends.
- **An executor that ignores its cancellation token keeps running.** Its task
  keeps whatever state it had. Executors should watch
  `ctx.cancellation_token`.
- **Tasks waiting at `input-required` or `auth-required` have no active turn,**
  so a halt fires no cancellation token on them, and any send that would
  continue them is refused immediately. On handlers with turn claims (the
  default for the bundled SQLite and PostgreSQL task stores), the claim
  reaper's halted-task pass (`TaskStore::parked_tasks`) actively cancels
  covered parked tasks as `canceled` (cause `halted`) through the executor's
  `cancel` hook. On handlers without turn claims (or custom stores that do not
  list parked tasks), parked tasks remain parked and refused until explicitly
  cancelled.

## Steering without stopping

Interrupting an agent does not always require killing it. With
`RequestHandlerBuilder::with_steering`, an authorised caller can send a
mid-turn message to a running task's bounded inbox (`RequestContext::inbox()`),
redirecting an in-flight run while preserving its work and recording each
accepted delivery as `task.steered` in the audit trail. See
[Steering a Running Task](../building-agents/steering.md) for configuration,
inbox backpressure, and cross-replica hand-off.

## Asking before acting

An agent about to take an action it should not take alone asks first. It
names the exact action by the SHA-256 digest of its canonical JSON.
`action_digest` is behind the `signing` feature of `a2a-protocol-extensions`
(enabling `signing` on `a2a-protocol-sdk`, `a2a-protocol-server`, or
`a2a-protocol-client` forwards it); the block below does not compile without it:

```rust,no_run
use a2a_protocol_server::{EventEmitter, RequestContext};
use a2a_protocol_server::streaming::EventQueueWriter;
use a2a_protocol_extensions::approval::{ApprovalRequest, action_digest};
use a2a_protocol_types::error::A2aResult;
use a2a_protocol_types::task::TaskState;
# async fn refund(_a: &serde_json::Value) -> A2aResult<()> { Ok(()) }

async fn execute(ctx: &RequestContext, queue: &dyn EventQueueWriter) -> A2aResult<()> {
    let emit = EventEmitter::new(ctx, queue);
    let action = serde_json::json!({ "tool": "refund", "order": 1182, "amount": "40.00" });

    match ctx.approval() {
        // First run: ask, and stop here. The task waits at input-required.
        None => {
            let request = ApprovalRequest::new(
                uuid::Uuid::new_v4().to_string(),
                "Refund EUR 40.00 to order 1182",
                action_digest(&action)?,
            );
            emit.request_approval(request, "May I issue this refund?").await?;
            Ok(())
        }
        // The next run carries the decision, already checked by the gate.
        Some(a) if a.is_approved() => {
            refund(&action).await?;
            emit.status(TaskState::Completed).await
        }
        Some(_) => emit.status(TaskState::Rejected).await,
    }
}
```

The approver's client answers by continuing the task with a decision that
echoes the request:

```rust,no_run
use a2a_protocol_extensions::approval::{ApprovalDecision, ApprovalRequest};
use a2a_protocol_types::{Message, MessageSendParams, Task};
# async fn answer(client: &a2a_protocol_client::A2aClient, task: Task)
#     -> Result<(), Box<dyn std::error::Error>> {
let status = task.status.message.as_ref().expect("the question");
let request = ApprovalRequest::read(status)?.expect("an approval request");
// Show request.summary to the person; on their "yes":
let mut reply = Message::user_text(uuid::Uuid::new_v4().to_string(), "approved");
reply.task_id = Some(task.id.clone());
reply.context_id = Some(task.context_id.clone());
ApprovalDecision::approve(&request)
    .with_comment("checked the order")
    .attach(&mut reply);
client.send_message(MessageSendParams::new(reply)).await?;
# Ok(())
# }
```

### The gate

On the server, `with_approval_gate` decides which decisions reach the executor:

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
use a2a_protocol_server::approval::ApprovalGate;
use a2a_protocol_server::auth::caller_id;
use a2a_protocol_server::{BearerTokenAuthInterceptor, RequestHandlerBuilder};
# struct MyAgent;
# a2a_protocol_server::agent_executor!(MyAgent, |_ctx, _q| async { Ok(()) });
let handler = RequestHandlerBuilder::new(MyAgent)
    .with_agent_card(card())
    .with_interceptor(BearerTokenAuthInterceptor::with_labelled_tokens([
        ("token-a", "alice"), ("token-b", "bob"), ("token-agent", "billing-agent"),
    ]))
    // Only these two may approve, and never the caller whose run asked. The
    // bearer interceptor names them `bearer:alice` and `bearer:bob`.
    .with_approval_gate(
        ApprovalGate::new().with_approvers([caller_id::bearer("alice"), caller_id::bearer("bob")]),
    )
    // The approver has to reach the requester's task.
    .share_tasks_across_callers()
    .build();
# let _ = handler;
```

`ApprovalGate::new()` on its own lets any authenticated caller approve,
except the one whose run asked; `with_approvers` narrows that to the
identities you list. Without it, anyone your interceptor authenticates can
approve.

An approver answers by continuing the requester's task, so the two must
reach it. With an authenticating interceptor, tasks are isolated by caller
unless the builder says otherwise, and `build()` refuses a gate that wants a
second caller until you choose how:

- **`ApprovalGate::with_review_grants()`**, the narrow way. Each caller named
  by `with_approvers` may read a task *that is waiting for a decision*, and
  answer it, in the requester's partition, and nothing else of the
  requester's. The approver sends `x-a2a-review-for: <the requester's
  identity>` (as the request's `requestedBy` names them, `bearer:alice`) on
  `GetTask` and on `SendMessage` or `SendStreamingMessage` (gRPC: the same name
  as metadata). The grant covers those three methods: any other message than
  a decision is refused, so a reviewer cannot create, steer or continue a
  task; a task not waiting for a decision is `TaskNotFound`; `ListTasks`,
  `CancelTask`, `SubscribeToTask` and push configuration stay in the
  reviewer's own records. It needs `with_approvers`, since a grant to every
  authenticated caller is not narrow, and the gate's other rules still apply
  (the requester cannot approve their own run; a quorum counts distinct
  approvers). The `approval` audit record names the reviewer and carries
  `reviewFor`. How an approver learns that a task is waiting, and for whom, is
  the application's: it knows whom it asked.
- `share_tasks_across_callers()`, as above: every authenticated caller reaches
  every task of the tenant, an approver's reach included.
- `ApprovalGate::allowing_self_approval()`, so requesters answer their own
  runs.

A continuation that carries a decision is refused before anything runs when:

| Check | Refused with |
|---|---|
| The task it names is not waiting on an approval request | invalid params |
| It answers a different request id | invalid params |
| Its digest is not the request's: the person was shown a different action | invalid params |
| The caller is not authenticated | permission denied |
| The caller is not among the identities given to `with_approvers` | permission denied |
| The caller is the one whose run asked (unless `allowing_self_approval`) | permission denied |

The executor sees an admitted decision in `ctx.approval()`, with the
approver's identity. Without a gate, `ctx.approval()` is always `None`. A
decision in a message's metadata is a claim, and nothing checked it.

With the [audit trail](./audit.md), each admitted decision is an `approval`
record. Its actor is the approver. It holds the action's digest, the
request id, the decision, and who asked. The approver's comment is not
recorded.

### More than one approver

The EU AI Act's Article 14(5) asks, for the remote biometric identification
systems in its Annex III point 1(a), that no action or decision is taken by
the deployer on the basis of an identification unless at least two natural
persons have separately verified and confirmed it. The paragraph does not
apply to systems used for law enforcement, migration, border control or
asylum where Union or national law considers it disproportionate. The
[control map](https://github.com/tomtom215/a2a-rust/blob/main/docs/compliance/control-map.md)
did not check whether Regulation (EU) 2026/1744 amends this paragraph, so
read the consolidated text. `with_quorum(n)` makes the gate wait for `n`
distinct approvers:

```rust
use a2a_protocol_server::approval::ApprovalGate;
use a2a_protocol_server::auth::caller_id;
// Any two of these three, never the caller whose run asked.
let gate = ApprovalGate::new()
    .with_approvers([
        caller_id::bearer("alice"),
        caller_id::bearer("bob"),
        caller_id::bearer("carol"),
    ])
    .with_quorum(2);
# let _ = gate;
```

Each approver sends the same decision they would send to a gate without a
quorum, for the same request id and digest. Until `n` of them have
approved, the executor does not run: each approver is answered with the task
still `input-required`, and its status message carries, under
`a2a-rust.com/approval-quorum`, who has approved so far and how many are
required. The `n`-th approval reaches the executor, and `ctx.approval()`
names every approver in `approvers`.

- Approvers are told apart by their authenticated identity. One approver
  approving twice counts once; the requester is refused, as without a quorum.
- A deny from any allowed approver reaches the executor at once, naming who
  had approved before it. The action needs all `n`, so one refusal settles it.
- A decision for another digest is refused and counts for nothing.
- Each decision is its own `approval` audit record, with `required`, the
  `approvedBy` list as it stood, and `reachedExecutor`.
- `build()` refuses a quorum of `0`, one larger than the `with_approvers`
  list, or one above `1` with tasks isolated by caller, unless the gate grants
  review (`with_review_grants()`).

The count is kept on the task, so replicas sharing a task store count
together. On a single handler, sends on one context are serialized locally;
across replicas sharing a bundled SQLite or PostgreSQL task store with turn
claims (enabled by default), the quorum count runs under the task's turn claim,
so concurrent approvals arriving at two replicas are counted sequentially and
the executor resumes once. Without turn claims (`without_turn_claims()`, or a
custom shared store that provides none), two approvals arriving at different
replicas at the same moment can overwrite each other's record—leaving the count
short (never adding an approval nobody sent, so the lost approver must confirm
again)—or both meet the quorum and resume the executor twice; in that
configuration, run one replica or route every turn of a task to one replica
([Running More Than One Replica](./horizontal-scaling.md)).

Whether a system falls under Annex III point 1(a), and whether the
approvers have the competence, training and authority the Article asks for,
are the deployer's to decide; the gate counts identities, so a person who
holds two allowed identities counts twice.

### Limits

- **The executor decides which actions to ask about.** The gate checks and
  records answers. It cannot make an executor ask, or stop one that acts
  without asking.
- **The digest binds the decision to the action the agent described.** It
  does not prove the agent then did that action and nothing else. The
  executor's own code is what keeps that promise.

## Stopping what an agent started

An agent that delegates work to other agents should drive its sub-tasks through
the client's [`delegation`](../client/delegation.md) primitives rather than raw
`send_message` calls so that a cancel, halt, or parent crash stops the whole
tree:

- **Single-child cancellation (`Delegation`):** pass
  `ctx.cancellation_token.cancelled()` to `Delegation::wait` so cancelling or
  halting the parent cancels the child on the worker agent. For a standalone
  child that must also stop if the parent crashes outright, start it with
  `Delegation::start_leased` (ADR 0020), granting a lease that lapses when the
  parent stops renewing it.
- **Bounded fan-out and tracked cancellation (`DelegationGroup` and
  `CancellationDrain`):** when one parent fans out to many workers, use
  `DelegationGroup` with bounded concurrency and a `GroupPolicy`
  (`CollectAll`, `FailFast`, `Quorum { required }`, or `FirstSuccess`). As soon
  as the policy settles, fails, or the parent is cancelled, remaining siblings
  are cancelled immediately, with drop-time cancellations routed through a
  bounded `CancellationDrain` so cancel fan-out is tracked rather than dropped
  on the floor.
- **Hierarchical lease groups (`LeaseGroup`, `RenewalWheel`, and `LeaseWatch`):**
  renewing thousands of children one by one does not scale. Pass a shared
  `Arc<LeaseGroup>` to `DelegationOptions::with_lease_group` (or set a lease TTL
  on `DelegationGroup`) using `LEASE_GROUP_EXTENSION_URI`: a jittered
  `RenewalWheel` sends O(1) periodic `GetTask` heartbeats per `(worker, tenant)`
  target, while the worker's deadline-wheel `LeaseWatch` cancels every member
  child within the lease TTL if the parent crashes or drops the group. Active
  and lapsed leases are inspectable through `GET /admin/v1/leases` or
  `a2a leases`.
- **Crash-safe supervisor recovery (`DelegationJournal` and
  `SupervisorRecovery`):** record open delegations in a fenced
  `DelegationJournal` (`DelegationOptions::with_fenced_journal`) and run
  `SupervisorRecovery` on standby replicas so a crashed supervisor's in-flight
  children are safely claimed, reattached, or settled without split-brain.
