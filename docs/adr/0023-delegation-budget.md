<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# ADR 0023: A budget travels down the delegation chain

**Date:** 2026-10-21
**Status:** Accepted
**Author:** Tom F.

---

## Context

The control map's ASI08 row (OWASP Agentic Security, "Cascading Failures")
stays `partial` for G5 in `docs/swarm-orchestration.md`: nothing carries a
deadline or a spending limit from a parent to the agents it delegates to. A
parent with ten minutes left can start a child that runs for an hour, and a
parent allowed 100,000 tokens can give each of ten children 100,000. A child
also cannot see how much it has left, so it cannot plan to fit.

A2A v1.0.1 has no deadline or budget field. Any budget is therefore an
extension, in the style of the lease (ADR 0020), idempotency, failure-class
and approval extensions. The maintainer chose a deadline plus named meters
on 2026-10-21 (`docs/handoff.md`).

## Options

1. **Deadline only.** The swarm document's "deadline first". It is
   mechanical, but leaves the fan-out overspend open, and that overspend is
   the cascade the row is about.
2. **Deadline plus named meters, with the units left to the caller.** A meter
   is a name and a whole number, such as `tokens` or `usd_micros`. The SDK
   enforces arithmetic, not meaning. Agents that agree on a name agree on
   its unit, and the specification is not asked to.
3. **A standard cost model** (tokens, money, tool calls). This needs the
   unit agreement that A2A does not supply, and it would be wrong for agents
   that bill in other units.

## Decision

Option 2.

- **Wire.** A message carries
  `{"remainingMs": n, "meters": {"tokens": 50000}}` in `Message.metadata`
  under `a2a-rust.com/budget`, and declares
  `https://a2a-rust.com/extensions/budget/v1` in `Message.extensions`
  (`a2a_protocol_types::budget::Budget`). Both parts are optional, and a
  budget with neither is malformed.
  - The time is *relative*, as gRPC's `grpc-timeout` is, so that clock skew
    between agents does not move it. The one-way transit time is the error,
    and the sender's reserve covers it (below).
  - A meter name is 1 to 64 characters of `[a-z0-9._-]`, with at most 16
    meters. Values are `u64`.
- **Receipt.** A server always honours a budget, and its card declares the
  extension, not as required. There is no switch, because a caller's
  deadline that is silently ignored is the gap itself.
  - Before any work, the handler refuses a malformed budget, and one with
    a `remainingMs` of 0, as `InvalidParams`. A failure class rides only on
    a failed task's status, and a request refused before work creates no
    task. A deadline that passes while the turn waits for admission fails
    the turn as `budget-exhausted` without running the executor. A zero
    timeout is not used for that, because tokio polls the future once
    before it checks the deadline.
  - The deadline is the receipt time plus `remainingMs`, receipt being when
    the handler built the call's context, before interceptors, the
    per-context lock and any wait for a parked turn. The turn's executor
    timeout becomes `min(handler or tenant timeout, time to the deadline)`.
  - A turn stopped by the inherited deadline ends `failed`, with failure
    class `budget-exhausted`. That separates it from a lease lapse
    (`canceled`) and from the server's own timeout.
- **Scope.** A budget bounds one turn, meaning the execution started by one
  `SendMessage`. A continuing message brings its own budget. Budgets are
  per process, need no store, and do not cross replicas: the turn runs on
  one replica.
- **The executor's view.** `RequestContext::budget()` returns the turn's
  `BudgetHandle`, or `None` when the message carried no budget.
  - `remaining_time()` and `remaining(meter)` are the "how much more can I
    spend" signal.
  - `charge(meter, amount)` records real spend. It saturates at zero and
    returns `Err(Exhausted::Meter)` once the meter is overdrawn, with the
    overdraft recorded. Spend that already happened is never refused,
    because refusing it would lose the record.
  - A meter the budget does not name is unlimited, and charging it is a
    no-op. A budget limits only what it names.
  - Charges are lock-free (an atomic compare-and-swap per meter), so
    concurrent tool calls in one turn cannot overspend by a race.
- **Delegating.** `BudgetHandle::grant(request)` carves a child's budget out
  of the parent's.
  - The child's time is the parent's remaining time minus a reserve. The
    reserve defaults to 5% of the remaining time, at least 100 ms and at
    most 5 s, and covers transit and the parent's own wrap-up.
  - Each meter is the smaller of the amount requested and the amount left,
    and it is *reserved*, which means deducted from the parent at grant
    time. Ten children cannot each be given the whole.
  - A parent's meter that the request does not name goes to the child as
    0, so a child cannot spend outside the parent's budget by omission. A
    meter only the request names passes through, because the parent does
    not limit it.
  - `BudgetHandle` lives in `a2a_protocol_types::budget`, so the server's
    `RequestContext` and the client's `Delegation` share one account
    without the server depending on the client. Its atomics use a
    compare-exchange loop: `fetch_update` is deprecated on current
    toolchains, and its replacement is newer than the MSRV.
  - A grant with less than a millisecond left, or naming a meter with a
    non-zero amount that is exhausted, is `Err(Exhausted)`, and no child is
    started. A request naming no meter succeeds on an exhausted budget and
    grants its meters as 0. A child is never granted more than 16 meters:
    the request's pass-through meters beyond that are left out.
  - `Delegation::start_budgeted` attaches the grant. When the status update
    that settles the child (terminal or interrupted) reports its spend, the
    parent is charged that in place of the reservation. Every other ending
    keeps the whole reservation as spent, the conservative direction: a
    lost stream, a cancel answered by `CancelTask` (whose `Canceled` update
    carries no report), an unreachable child, a detached or dropped handle.
    A failed start returns the reservation only when the error proves the
    send was not accepted; after a transport error a child may run.
    *Revised 2026-11-28 (decision D-1, register X2-19):* "the agent's
    answer shows it refused" had included every A2A error and every `4xx`,
    which a gateway or a peer may answer after the child exists; the proof
    is now `ClientError::proves_not_accepted`.
- **Reporting spend.** On every status update of the turn, the server
  writes `{"remainingMs", "meters", "spent"}` under `a2a-rust.com/budget`
  in the update's `metadata`. A streaming caller, a push receiver or a
  parent therefore sees the remaining budget while the task runs, and the
  delegation reads `spent` from the terminal update to refund. The stored
  task's `metadata` does not carry it: status-update metadata is not merged
  into the task, and changing that would change the store contract. A
  `GetTask` poller does not see the figure.
- **Tool loop.** When the context has a budget, `ToolLoop` charges the
  `tokens` meter with each model reply's reported usage, starts no turn
  once the meter is at zero, and stops with `budget-exhausted` when it is
  spent or overdrawn. It also stops at the deadline. A
  model that reports no usage charges nothing, and the docs say so.

## Consequences

- A child of a parent with a deadline cannot outlive that deadline by more
  than the transit time. A parent cannot grant more of a meter than it has
  left, across any number of children. These are the two cascades ASI08
  names that a lease does not cover.
- What stays open on ASI08:
  - A peer that does not implement the extension ignores the budget, as
    with the lease.
  - Units mean only what the agents agree on.
  - The server stamps each status update with its own turn's figures, so
    an agent that forwards a child's status updates through its own writer
    reports its own budget, not the child's. A parent that forwards its
    inbound message to a child with plain `Delegation::start` passes the
    original `remainingMs` on unchanged; `start_budgeted` with a grant is
    the way to delegate within a budget.
  - A child that under-reports its spend gets a larger refund. Accounting
    is only as honest as the child, so a parent that cannot trust its child
    should not rely on refunds.
- Upstream: deadline propagation is a candidate A2A proposal, drafted in
  `docs/upstream/` and not filed, as the maintainer's rule requires.
- Tests that must fail without the change:
  - the types round-trip and the validation bounds;
  - the deadline capping the executor timeout, and the failure class;
  - refusal before work;
  - lock-free charging under concurrent charges;
  - reservation across ten children;
  - the refund on settle;
  - the remaining figure on each status update;
  - settling only from the settling update's report (a cancelled child keeps
    the reservation);
  - the tool loop stopping on tokens;
  - a two-hop end-to-end run in which the grandchild's deadline is inside
    the parent's.

## Amendment, 2026-11-26: a continuation carries what is left (COR-03)

*Scope* says a continuing message brings its own budget. For a hand-off
continuation (ADR 0054) that budget was the first message's, computed at grant
time, so each continuation gave the child its whole grant again. The client now
computes a continuation's budget from the live grant
(`a2a-protocol-client` `delegation::child_budget`): the grant's time less the
time since it was made, and each granted meter less what the handed-back turns
reported spending. A meter a turn did not report cannot be known; the turn may
have spent all of it, so it is carried as exhausted (0), and the settlement keeps
its whole reservation. (Until 2026-12-02 it was carried as granted, so a child
that spent its grant and lost its report was granted it again; R-007,
`an_unreported_turn_is_not_granted_its_meter_again`.) Every turn ends by
the grant's one deadline, and no continuation is sent once that deadline has
passed. Each turn reports its own spend, so the settlement charges the sum over
the turns.

Tests that must fail without the change:
`a_continuation_carries_what_is_left_and_every_turn_is_charged` and
`no_continuation_reaches_past_the_grant` (`delegation/continuation_tests.rs`),
and the unit tests in `delegation/child_budget_tests.rs`.
